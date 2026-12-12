//! External commands of the config file (`[[commands]]`): run with a key
//! or from the command menu (`:`), with the entries of the panes put into
//! their arguments ([`Template`]) and environment ([`Context::env`]).
//!
//! The command is never handed to a shell: `run` is split into words
//! ([`split_words`]) when it is read, and each word is filled in on its
//! own, so a file name with spaces or quotes stays one argument. Whoever
//! wants a shell writes `run = ["sh", "-c", "..."]` and reads the paths
//! from the environment (`"$KURA_FILE"`).
//!
//! Every run goes through [`App::run_external`], which takes who asked
//! ([`Origin`]); a request from an AI has every path checked by the AI
//! guard first ([`crate::guard`]). Keys and the menu run commands, and an
//! AI may run those with `ai = true` (`kura msg run`).

use std::ffi::OsString;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::mpsc;

use ratatui::{backend::Backend, Terminal};

use crate::app::{fs_error_message, App};
use crate::guard::Origin;
use crate::i18n::{tf, tt, Text, Tr};
use crate::keymap::Key;
use crate::mode::Mode;
use crate::vfs::Location;

/// How a command runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunMode {
    /// kura leaves the screen to the command and comes back after Enter.
    Terminal,
    /// The command runs in the background (no input, output kept); the
    /// status line says how it ended.
    Background,
}

impl RunMode {
    pub const NAMES: &'static [&'static str] = &["terminal", "background"];

    pub fn from_name(name: &str) -> Option<RunMode> {
        match name {
            "terminal" => Some(RunMode::Terminal),
            "background" => Some(RunMode::Background),
            _ => None,
        }
    }
}

/// When a [`RunMode::Terminal`] command waits for Enter before kura
/// comes back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    /// Only when it failed (exit status not 0, a signal, or it could not
    /// be started), so that its output can be read.
    OnError,
    /// Always.
    Always,
    /// Never: a failure is only shown in the status line.
    Never,
}

impl Wait {
    pub const NAMES: &'static [&'static str] = &["on_error", "always", "never"];

    pub fn from_name(name: &str) -> Option<Wait> {
        match name {
            "on_error" => Some(Wait::OnError),
            "always" => Some(Wait::Always),
            "never" => Some(Wait::Never),
            _ => None,
        }
    }

    /// Whether to wait after a run that failed or not.
    pub fn waits(self, failed: bool) -> bool {
        match self {
            Wait::OnError => failed,
            Wait::Always => true,
            Wait::Never => false,
        }
    }
}

/// How much of a background command's output is kept: the last 64 KB.
pub const OUTPUT_LIMIT: usize = 64 * 1024;

/// Read `r` to the end, keeping only its last `limit` bytes.
pub fn read_tail(mut r: impl io::Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut kept = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        kept.extend_from_slice(&buf[..n]);
        // Drop the front now and then, not on every read.
        if kept.len() > limit.saturating_mul(2) {
            kept.drain(..kept.len() - limit);
        }
    }
    if kept.len() > limit {
        kept.drain(..kept.len() - limit);
    }
    Ok(kept)
}

/// What a command does in a pane on an ssh host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remote {
    /// It is not run there.
    Refuse,
}

impl Remote {
    pub const NAMES: &'static [&'static str] = &["refuse"];

    pub fn from_name(name: &str) -> Option<Remote> {
        match name {
            "refuse" => Some(Remote::Refuse),
            _ => None,
        }
    }
}

/// A placeholder of `run`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Var {
    /// `{file}`: the entry under the cursor.
    File,
    /// `{files}`: the marked entries, or the one under the cursor; one
    /// argument each.
    Files,
    /// `{dir}`: the folder of the active pane.
    Dir,
    /// `{other_dir}`: the folder of the other pane.
    OtherDir,
    /// `{other_file}`: the entry under the other pane's cursor.
    OtherFile,
    /// `{name}`: the name of the entry under the cursor.
    Name,
    /// `{stem}`: that name without its extension.
    Stem,
    /// `{ext}`: its extension, without the dot (empty if none).
    Ext,
}

impl Var {
    /// What it stands for (for the agent guide and the schema).
    pub fn description(self) -> &'static str {
        match self {
            Var::File => "The entry under the cursor (absolute path)",
            Var::Files => {
                "The marked entries, or the one under the cursor: one argument each (must be a word of its own)"
            }
            Var::Dir => "The active pane's folder",
            Var::OtherDir => "The other pane's folder",
            Var::OtherFile => "The entry under the other pane's cursor",
            Var::Name => "The name of the entry under the cursor (photo.jpg)",
            Var::Stem => "That name without its extension (photo)",
            Var::Ext => "Its extension without the dot (jpg; empty if none)",
        }
    }
}

/// Every placeholder, as written in `run` (without the braces).
pub const VARS: &[(&str, Var)] = &[
    ("file", Var::File),
    ("files", Var::Files),
    ("dir", Var::Dir),
    ("other_dir", Var::OtherDir),
    ("other_file", Var::OtherFile),
    ("name", Var::Name),
    ("stem", Var::Stem),
    ("ext", Var::Ext),
];

/// A piece of an argument: text or a placeholder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    Var(Var),
}

/// One argument of `run`, read into pieces.
pub type Arg = Vec<Piece>;

/// `run` read into arguments; the first one is the program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Template {
    pub args: Vec<Arg>,
}

/// A command of the config file (`[[commands]]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct External {
    /// Shown in the menu and the key help.
    pub name: String,
    pub run: Template,
    /// `run` as written, for the menu.
    pub run_text: String,
    /// The key in the file list, if any.
    pub key: Option<Key>,
    pub mode: RunMode,
    /// For [`RunMode::Terminal`]: when to wait for Enter.
    pub wait: Wait,
    pub remote: Remote,
    /// `ai = true`: an AI may run it (`kura msg run <name>`).
    pub ai: bool,
}

/// Split `run` given as one string into words: blanks separate them,
/// `'...'` keeps everything as written, `"..."` keeps blanks (and `\"` /
/// `\\` are a quote / backslash) and `\` outside quotes keeps the next
/// character. Nothing else of a shell (no `$`, `*`, `|`, `;` ...).
pub fn split_words(s: &str) -> Result<Vec<String>, Text> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            c if c.is_whitespace() => {
                if let Some(w) = word.take() {
                    words.push(w);
                }
            }
            '\'' => {
                let w = word.get_or_insert_with(String::new);
                loop {
                    match chars.next() {
                        Some('\'') => break,
                        Some(c) => w.push(c),
                        None => {
                            return Err(
                                Tr::new("unclosed ' (quote)", "' (引用符) が閉じていない").into()
                            )
                        }
                    }
                }
            }
            '"' => {
                let w = word.get_or_insert_with(String::new);
                loop {
                    match chars.next() {
                        Some('"') => break,
                        Some('\\') => match chars.next() {
                            Some(c @ ('"' | '\\')) => w.push(c),
                            Some(c) => {
                                w.push('\\');
                                w.push(c);
                            }
                            None => return Err(UNCLOSED_DOUBLE.into()),
                        },
                        Some(c) => w.push(c),
                        None => return Err(UNCLOSED_DOUBLE.into()),
                    }
                }
            }
            '\\' => match chars.next() {
                Some(c) => word.get_or_insert_with(String::new).push(c),
                None => return Err(Tr::new("\\ at the end", "最後に \\ がある").into()),
            },
            c => word.get_or_insert_with(String::new).push(c),
        }
    }
    words.extend(word);
    Ok(words)
}

const UNCLOSED_DOUBLE: Tr = Tr::new("unclosed \" (quote)", "\" (引用符) が閉じていない");

/// `run` given as a list, written as one string that [`split_words`]
/// reads back: words with blanks, quotes or backslashes (and empty ones)
/// in `"..."`.
pub fn join_words(words: &[String]) -> String {
    let quote = |w: &String| {
        if !w.is_empty() && !w.chars().any(|c| c.is_whitespace() || "'\"\\".contains(c)) {
            return w.clone();
        }
        format!("\"{}\"", w.replace('\\', "\\\\").replace('"', "\\\""))
    };
    words.iter().map(quote).collect::<Vec<_>>().join(" ")
}

/// Read the placeholders of one argument. `{{` and `}}` are braces.
pub fn parse_arg(s: &str) -> Result<Arg, Text> {
    let mut pieces = Vec::new();
    let mut text = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                text.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                text.push('}');
            }
            '{' => {
                let mut name = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some(c) => name.push(c),
                        None => {
                            return Err(tt!(
                                "unclosed {{ in \"{s}\" ({{{{ for a brace)",
                                "\"{s}\" の {{ が閉じていない (波括弧そのものは {{{{)"
                            ))
                        }
                    }
                }
                let Some((_, var)) = VARS.iter().find(|(n, _)| *n == name) else {
                    let known: Vec<String> = VARS.iter().map(|(n, _)| format!("{{{n}}}")).collect();
                    let known = known.join(" ");
                    return Err(tt!(
                        "unknown placeholder {{{name}}} (known: {known})",
                        "知らないプレースホルダ {{{name}}} (使えるもの: {known})"
                    ));
                };
                if !text.is_empty() {
                    pieces.push(Piece::Text(std::mem::take(&mut text)));
                }
                pieces.push(Piece::Var(*var));
            }
            '}' => {
                return Err(tt!(
                    "lone }} in \"{s}\" (}}}} for a brace)",
                    "\"{s}\" に対のない }} がある (波括弧そのものは }}}})"
                ))
            }
            c => text.push(c),
        }
    }
    if !text.is_empty() || pieces.is_empty() {
        pieces.push(Piece::Text(text));
    }
    if pieces.len() > 1 && pieces.contains(&Piece::Var(Var::Files)) {
        return Err(tt!(
            "{{files}} must be an argument of its own, not part of \"{s}\"",
            "{{files}} は \"{s}\" の一部ではなく、ひとつの引数として書く"
        ));
    }
    Ok(pieces)
}

impl Template {
    /// Read `run` given as words (an array, or a string split by
    /// [`split_words`]).
    pub fn parse(words: &[String]) -> Result<Template, Text> {
        if words.first().is_none_or(|w| w.trim().is_empty()) {
            return Err(Tr::new("must name a program", "プログラムを指定する").into());
        }
        let args = words
            .iter()
            .map(|w| parse_arg(w))
            .collect::<Result<Vec<_>, _>>()?;
        if args[0].contains(&Piece::Var(Var::Files)) {
            return Err(Tr::new(
                "{files} cannot be the program",
                "{files} はプログラムにできない",
            )
            .into());
        }
        Ok(Template { args })
    }

    /// Whether `run` uses `var`.
    pub fn uses(&self, var: Var) -> bool {
        self.args.iter().flatten().any(|p| *p == Piece::Var(var))
    }
}

/// What the placeholders stand for: the panes at the time of the run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Context {
    /// The entry under the cursor (none in an empty folder).
    pub file: Option<PathBuf>,
    /// The marked entries, or the one under the cursor.
    pub files: Vec<PathBuf>,
    /// The folder of the active pane; the command runs there.
    pub dir: PathBuf,
    /// The folder of the other pane (none on an ssh host).
    pub other_dir: Option<PathBuf>,
    /// The entry under the other pane's cursor (none on an ssh host or in
    /// an empty folder).
    pub other_file: Option<PathBuf>,
}

impl Context {
    /// Every path the command is given (arguments or environment).
    pub fn paths(&self) -> Vec<&Path> {
        let mut out: Vec<&Path> = vec![&self.dir];
        out.extend(self.file.as_deref());
        out.extend(self.files.iter().map(PathBuf::as_path));
        out.extend(self.other_dir.as_deref());
        out.extend(self.other_file.as_deref());
        out
    }

    /// The environment variables: `KURA_FILE`, `KURA_FILES` (one path per
    /// line), `KURA_DIR`, `KURA_OTHER_DIR`, `KURA_OTHER_FILE`; those
    /// without a value are left out.
    /// The same with only the paths `run` uses (and the folder it runs
    /// in): `{name}`, `{stem}` and `{ext}` use the entry under the cursor.
    /// For a command an AI runs, whose paths are all checked.
    pub fn only_used(&self, run: &Template) -> Context {
        let file = [Var::File, Var::Name, Var::Stem, Var::Ext]
            .into_iter()
            .any(|v| run.uses(v));
        Context {
            file: self.file.clone().filter(|_| file),
            files: if run.uses(Var::Files) {
                self.files.clone()
            } else {
                Vec::new()
            },
            dir: self.dir.clone(),
            other_dir: self.other_dir.clone().filter(|_| run.uses(Var::OtherDir)),
            other_file: self.other_file.clone().filter(|_| run.uses(Var::OtherFile)),
        }
    }

    /// [`Context::env`] with only the variables of the placeholders `run`
    /// uses (`KURA_FILE` for `{file}`, `KURA_DIR` for `{dir}`, ...).
    pub fn env_used(&self, run: &Template) -> Vec<(&'static str, OsString)> {
        self.env()
            .into_iter()
            .filter(|(k, _)| {
                let var = match *k {
                    "KURA_FILE" => Var::File,
                    "KURA_FILES" => Var::Files,
                    "KURA_DIR" => Var::Dir,
                    "KURA_OTHER_DIR" => Var::OtherDir,
                    _ => Var::OtherFile,
                };
                run.uses(var)
            })
            .collect()
    }

    pub fn env(&self) -> Vec<(&'static str, OsString)> {
        let mut env = Vec::new();
        if let Some(f) = &self.file {
            env.push(("KURA_FILE", f.clone().into_os_string()));
        }
        if !self.files.is_empty() {
            let mut all = OsString::new();
            for (i, f) in self.files.iter().enumerate() {
                if i > 0 {
                    all.push("\n");
                }
                all.push(f);
            }
            env.push(("KURA_FILES", all));
        }
        env.push(("KURA_DIR", self.dir.clone().into_os_string()));
        if let Some(d) = &self.other_dir {
            env.push(("KURA_OTHER_DIR", d.clone().into_os_string()));
        }
        if let Some(f) = &self.other_file {
            env.push(("KURA_OTHER_FILE", f.clone().into_os_string()));
        }
        env
    }
}

/// The environment variables a command may get (see [`Context::env`]).
pub const ENV_VARS: &[&str] = &[
    "KURA_FILE",
    "KURA_FILES",
    "KURA_DIR",
    "KURA_OTHER_DIR",
    "KURA_OTHER_FILE",
];

/// Fill in the placeholders: the program and its arguments. Fails when a
/// placeholder has nothing to stand for (no entry under the cursor, the
/// other pane on an ssh host).
pub fn expand(template: &Template, ctx: &Context) -> Result<Vec<OsString>, String> {
    let file = || {
        ctx.file
            .as_deref()
            .ok_or(Tr::new("No entry under the cursor", "カーソルの下にエントリがない").get())
    };
    let name =
        || -> Result<&std::ffi::OsStr, String> { Ok(file()?.file_name().unwrap_or_default()) };
    let mut out = Vec::new();
    for arg in &template.args {
        if arg == &[Piece::Var(Var::Files)] {
            if ctx.files.is_empty() {
                return Err(
                    Tr::new("No entry under the cursor", "カーソルの下にエントリがない")
                        .get()
                        .into(),
                );
            }
            out.extend(ctx.files.iter().map(|f| f.clone().into_os_string()));
            continue;
        }
        let mut s = OsString::new();
        for piece in arg {
            match piece {
                Piece::Text(t) => s.push(t),
                Piece::Var(Var::File) => s.push(file()?),
                // Only as an argument of its own (see `parse_arg`).
                Piece::Var(Var::Files) => {}
                Piece::Var(Var::Dir) => s.push(&ctx.dir),
                Piece::Var(Var::OtherDir) => s.push(
                    ctx.other_dir.as_deref().ok_or(
                        Tr::new(
                            "The other pane is not on the local disk",
                            "反対のペインがローカルのディスクにない",
                        )
                        .get(),
                    )?,
                ),
                Piece::Var(Var::OtherFile) => s.push(
                    ctx.other_file.as_deref().ok_or(
                        Tr::new(
                            "No entry under the other pane's cursor",
                            "反対のペインのカーソルの下にエントリがない",
                        )
                        .get(),
                    )?,
                ),
                Piece::Var(Var::Name) => s.push(name()?),
                Piece::Var(Var::Stem) => s.push(Path::new(name()?).file_stem().unwrap_or_default()),
                Piece::Var(Var::Ext) => s.push(Path::new(name()?).extension().unwrap_or_default()),
            }
        }
        out.push(s);
    }
    Ok(out)
}

/// Rows of the key help (`?` in the file list) for the commands: the key
/// (none: only in the menu, `:`) and the name.
pub fn help_rows(externals: &[External]) -> Vec<crate::keymap::HelpRow> {
    externals
        .iter()
        .map(|e| crate::keymap::HelpRow {
            keys: e.key.map(|k| k.label()).unwrap_or_default(),
            action: HELP_ACTION,
            description: e.name.clone(),
        })
        .collect()
}

/// What the key help shows as the action of a command.
pub const HELP_ACTION: &str = "[[commands]]";

/// A command ready to run: program, arguments, environment and folder.
#[derive(Clone, Debug, PartialEq)]
pub struct Prepared {
    pub name: String,
    pub argv: Vec<OsString>,
    pub env: Vec<(&'static str, OsString)>,
    pub dir: PathBuf,
    pub mode: RunMode,
    pub wait: Wait,
}

impl Prepared {
    fn command(&self) -> std::process::Command {
        let mut cmd = std::process::Command::new(&self.argv[0]);
        cmd.args(&self.argv[1..]).current_dir(&self.dir);
        // Values of an earlier kura (a command that starts kura) must not
        // leak into this one.
        for var in ENV_VARS {
            cmd.env_remove(var);
        }
        cmd.envs(self.env.iter().map(|(k, v)| (k, v)));
        cmd
    }

    fn program(&self) -> String {
        Path::new(&self.argv[0]).display().to_string()
    }
}

/// What a background command left: how it ended and the last
/// [`OUTPUT_LIMIT`] bytes of its output and errors.
#[derive(Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// How a background command ended.
#[derive(Debug)]
pub struct Finished {
    pub name: String,
    pub result: Result<Output, String>,
}

/// Wait for a background command, keeping the end of its output.
#[expect(
    clippy::map_err_ignore,
    reason = "a panic of the reader thread carries nothing to show"
)]
fn wait_tail(mut child: std::process::Child) -> Result<Output, String> {
    let tail = |r: Option<Box<dyn io::Read + Send>>| {
        std::thread::spawn(move || match r {
            Some(r) => read_tail(r, OUTPUT_LIMIT),
            None => Ok(Vec::new()),
        })
    };
    let out = tail(child.stdout.take().map(|r| Box::new(r) as _));
    let err = tail(child.stderr.take().map(|r| Box::new(r) as _));
    let status = child.wait().map_err(|e| e.to_string())?;
    let join = |h: std::thread::JoinHandle<io::Result<Vec<u8>>>| {
        h.join()
            .map_err(|_| "output reader failed".to_string())?
            .map_err(|e| e.to_string())
    };
    Ok(Output {
        status,
        stdout: join(out)?,
        stderr: join(err)?,
    })
}

/// The status line text for a finished command: `Err` for an error.
pub fn finished_message(
    name: &str,
    status: ExitStatus,
    stdout: &[u8],
    stderr: &[u8],
) -> Result<String, String> {
    let last_line = |bytes: &[u8]| {
        String::from_utf8_lossy(bytes)
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_string)
    };
    if status.success() {
        return Ok(match last_line(stdout) {
            Some(line) => format!("{name}: {line}"),
            None => tf!("{name}: done", "{name}: 完了"),
        });
    }
    let how = match status.code() {
        Some(code) => tf!(
            "{name} exited with status {code}",
            "{name} が終了コード {code} で終わった"
        ),
        None => tf!(
            "{name} was terminated by a signal",
            "{name} がシグナルで止まった"
        ),
    };
    Err(match last_line(stderr) {
        Some(line) => format!("{how}: {line}"),
        None => how,
    })
}

/// The background commands' results; the event loop collects them
/// ([`App::collect_external`]).
pub struct Jobs {
    tx: mpsc::Sender<Finished>,
    rx: mpsc::Receiver<Finished>,
    /// How many are still running.
    pub running: usize,
}

impl Default for Jobs {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Jobs { tx, rx, running: 0 }
    }
}

impl App {
    /// Run the external command `index` of the config file for `origin`.
    /// The only way a command is run: from a key, the menu, or an AI
    /// (`kura msg run`), whose request has every path checked by the AI
    /// guard first.
    pub fn run_external(&mut self, origin: Origin, index: usize) {
        let Some(ext) = self.externals.get(index).cloned() else {
            return;
        };
        match self.prepare_external(origin, &ext) {
            Ok(p) if p.mode == RunMode::Terminal => self.pending.run = Some(p),
            Ok(p) => self.spawn_background(p),
            Err((text, error)) => {
                if error {
                    self.notify_error(text);
                } else {
                    self.notify_info(text);
                }
            }
        }
    }

    /// The command with the panes filled in, or why it is not run (and
    /// whether that is an error).
    #[expect(
        clippy::map_err_ignore,
        reason = "the message is built again, in both languages"
    )]
    fn prepare_external(
        &mut self,
        origin: Origin,
        ext: &External,
    ) -> Result<Prepared, (Text, bool)> {
        let name = &ext.name;
        let uses_other = ext.run.uses(Var::OtherDir) || ext.run.uses(Var::OtherFile);
        // The preview hides the other pane (like `D` and `c` / `m`).
        if self.text.preview.is_some() && uses_other {
            return Err((
                Tr::new("Close the preview first", "先にプレビューを閉じる").into(),
                false,
            ));
        }
        let pane = self.current_pane();
        if pane.location.archive().is_some() {
            let (en, ja) = (
                crate::archive_fs::NOT_INSIDE.en,
                crate::archive_fs::NOT_INSIDE.ja,
            );
            return Err((tt!("{name}: {en}", "{name}: {ja}"), false));
        }
        let Some(dir) = pane.local_dir().map(Path::to_path_buf) else {
            // Remote::Refuse is the only choice so far.
            let Remote::Refuse = ext.remote;
            return Err((
                tt!(
                    "{name}: not run on an ssh host",
                    "{name}: ssh の接続先では実行しない"
                ),
                false,
            ));
        };
        let other = match self.active {
            crate::mode::PaneType::Left => &self.right,
            crate::mode::PaneType::Right => &self.left,
        };
        let other_dir = other.local_dir().map(Path::to_path_buf);
        if other.location.archive().is_some() && uses_other {
            return Err((
                tt!(
                    "{name}: the other pane is inside an archive",
                    "{name}: 反対のペインが圧縮ファイルの中"
                ),
                false,
            ));
        }
        if other_dir.is_none() && uses_other {
            return Err((
                tt!(
                    "{name}: the other pane is on an ssh host",
                    "{name}: 反対のペインが ssh の接続先"
                ),
                false,
            ));
        }
        let ctx = Context {
            file: pane.selected_path(),
            files: crate::actions::target_paths(self),
            dir,
            other_file: other_dir.as_ref().and_then(|_| other.selected_path()),
            other_dir,
        };
        // For an AI, only the paths `run` uses are checked and handed over.
        let (ctx, env) = if origin == Origin::Agent {
            let ctx = ctx.only_used(&ext.run);
            self.authorize_external(&ctx).map_err(|e| (e, true))?;
            let env = ctx.env_used(&ext.run);
            (ctx, env)
        } else {
            let env = ctx.env();
            (ctx, env)
        };
        // Not where a copy writes: what the command makes there could be
        // removed with that copy, or go half into it.
        let inside = ctx
            .paths()
            .into_iter()
            .find(|p| {
                self.background
                    .tasks
                    .inside_writes(&Location::Local(p.to_path_buf()))
            })
            .map(Path::to_path_buf);
        if let Some(p) = inside {
            let what = p.file_name().unwrap_or(p.as_os_str()).to_string_lossy();
            return Err((
                tt!(
                    "Busy: {what} is being copied, moved or deleted",
                    "使用中: {what} はコピー・移動・削除の途中"
                ),
                true,
            ));
        }
        let argv = expand(&ext.run, &ctx).map_err(|_| {
            let why = crate::i18n::both(|| expand(&ext.run, &ctx).err().unwrap_or_default());
            let (en, ja) = (why.en, why.ja);
            (tt!("{name}: {en}", "{name}: {ja}"), false)
        })?;
        Ok(Prepared {
            name: name.clone(),
            argv,
            env,
            dir: ctx.dir,
            mode: ext.mode,
            wait: ext.wait,
        })
    }

    /// For a command an AI asked for: every path it would be given must be
    /// allowed to AI ([`crate::guard::Policy::check_local`]). Logged.
    fn authorize_external(&mut self, ctx: &Context) -> Result<(), crate::i18n::Text> {
        let refused = ctx.paths().into_iter().find_map(|p| {
            self.guard
                .policy
                .check_local(p)
                .err()
                .map(|r| (p.to_path_buf(), r))
        });
        let (path, result) = match refused {
            Some((p, r)) => (p, Err(r)),
            None => (ctx.dir.clone(), Ok(())),
        };
        let logged = self.guard.record("run", &path, &result);
        match result {
            Err(r) => Err(r.message("run")),
            Ok(()) => logged.map_err(|e| {
                tt!(
                    "AI guard refused run: cannot write the AI log ({e})",
                    "AI ガードが run を拒否: AI のログを書けない ({e})"
                )
            }),
        }
    }

    /// Start a background command; [`App::collect_external`] reports it.
    fn spawn_background(&mut self, p: Prepared) {
        let mut cmd = p.command();
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let msg = fs_error_message(&e, Path::new(&p.program()));
                // The OS's reason: the same in both languages.
                let text = format!("{}: {msg}", p.name);
                self.notify_error(text);
                return;
            }
        };
        self.background.external_jobs.running += 1;
        let name = &p.name;
        self.notify_info(tt!("{name}: running", "{name}: 実行中"));
        let tx = self.background.external_jobs.tx.clone();
        let name = p.name;
        std::thread::spawn(move || {
            let result = wait_tail(child);
            let _ = tx.send(Finished { name, result });
        });
    }

    /// Report the background commands that ended and re-read both panes.
    /// Whether any did.
    pub fn collect_external(&mut self) -> bool {
        let mut any = false;
        while let Ok(done) = self.background.external_jobs.rx.try_recv() {
            any = true;
            self.background.external_jobs.running =
                self.background.external_jobs.running.saturating_sub(1);
            let message = match done.result {
                Ok(out) => finished_message(&done.name, out.status, &out.stdout, &out.stderr),
                Err(e) => Err(format!("{}: {e}", done.name)),
            };
            let reread = self.refresh_panes(true, true);
            match message {
                Ok(text) if reread => self.notify_info(text),
                Ok(_) => {}
                Err(text) => self.notify_error(text),
            }
        }
        any
    }

    /// `:`: list the commands of the config file, and kura's own
    /// ([`MENU_BUILTINS`]) after them.
    pub fn open_externals(&mut self) {
        self.mode = Mode::Commands { selected: 0 };
    }

    /// Rows of the command menu: the commands of the config file, then
    /// [`MENU_BUILTINS`].
    pub fn command_menu_len(&self) -> usize {
        self.externals.len() + MENU_BUILTINS.len()
    }

    /// Move the cursor of the command menu.
    pub fn move_external_cursor(&mut self, n: usize, down: bool) {
        let last = self.command_menu_len().saturating_sub(1);
        if let Mode::Commands { selected } = &mut self.mode {
            *selected = if down {
                selected.saturating_add(n).min(last)
            } else {
                selected.saturating_sub(n)
            };
        }
    }

    /// Enter in the command menu: run the highlighted command (one of
    /// kura's own as its key would in the file list).
    pub fn run_selected_external(&mut self) {
        if let Mode::Commands { selected } = std::mem::replace(&mut self.mode, Mode::Filer) {
            match selected.checked_sub(self.externals.len()) {
                None => self.run_external(Origin::User, selected),
                Some(i) => {
                    if let Some(builtin) = MENU_BUILTINS.get(i) {
                        let _ = self.apply(builtin.command.clone());
                    }
                }
            }
        }
    }
}

/// One of kura's own commands listed in the command menu (`:`), after
/// those of the config file.
pub struct MenuBuiltin {
    /// The action name ([`crate::keymap::ACTIONS`]): its key in the file
    /// list is shown.
    pub action: &'static str,
    pub command: crate::command::Command,
    pub name: Tr,
    /// What it does, in place of what a command runs.
    pub about: Tr,
}

/// kura's own commands in the command menu.
pub const MENU_BUILTINS: &[MenuBuiltin] = &[MenuBuiltin {
    action: "copy_names",
    command: crate::command::Command::CopyNames,
    name: Tr::new("Copy names / paths", "名前・パスをコピー"),
    about: Tr::new(
        "name, relative or full path, as text",
        "名前・相対パス・フルパスを文字で",
    ),
}];

/// Hand the terminal to a [`RunMode::Terminal`] command, wait for Enter
/// once it ended, then restore the TUI, redraw from scratch and re-read
/// both panes. Failures go to the status line.
pub fn run_in_terminal<B: Backend<Error = io::Error>>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    p: &Prepared,
) -> io::Result<()> {
    crate::terminal::restore();
    let result = p.command().status();
    let (failed, how) = match &result {
        Ok(status) if status.success() => (false, Tr::new("done", "完了").get().to_string()),
        Ok(status) => (
            true,
            match status.code() {
                Some(code) => tf!("exited with status {code}", "終了コード {code} で終わった"),
                None => Tr::new("terminated by a signal", "シグナルで止まった")
                    .get()
                    .to_string(),
            },
        ),
        Err(e) => (true, fs_error_message(e, Path::new(&p.program()))),
    };
    if p.wait.waits(failed) {
        let mut out = io::stdout();
        let name = &p.name;
        let _ = write!(
            out,
            "{}",
            tf!(
                "\r\n[kura] {name}: {how}. Press Enter to return to kura ",
                "\r\n[kura] {name}: {how}。Enter で kura に戻る "
            )
        );
        let _ = out.flush();
        let mut line = String::new();
        let _ = io::stdin().lock().read_line(&mut line);
    }
    crate::terminal::enter()?;
    terminal.clear()?;
    app.refresh_panes(true, true);
    match result {
        Ok(status) => {
            if let Err(text) = finished_message(&p.name, status, &[], &[]) {
                app.notify_error(text);
            }
        }
        Err(e) => {
            let msg = fs_error_message(&e, Path::new(&p.program()));
            let text = format!("{}: {msg}", p.name);
            app.notify_error(text);
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::app::{MessageLevel, Pane};
    use crate::command::Command;
    use ratatui_image::picker::Picker;
    use std::fs;

    fn words(s: &str) -> Vec<String> {
        split_words(s).unwrap()
    }

    fn template(s: &str) -> Template {
        Template::parse(&words(s)).unwrap()
    }

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    #[test]
    fn words_are_split_on_blanks_with_quotes_and_backslashes() {
        assert_eq!(
            words("  zip -r  out.zip {files} "),
            ["zip", "-r", "out.zip", "{files}"]
        );
        assert_eq!(words("a 'b c' \"d e\" f\\ g"), ["a", "b c", "d e", "f g"]);
        assert_eq!(words(r#""say \"hi\" \\ \n""#), [r#"say "hi" \ \n"#]);
        assert_eq!(words("x'y'\"z\""), ["xyz"]);
        assert_eq!(words("'' a"), ["", "a"]);
        // No shell: `$`, `*`, `|` and `;` are just characters.
        assert_eq!(
            words("echo $HOME *.txt | wc;"),
            ["echo", "$HOME", "*.txt", "|", "wc;"]
        );
        assert_eq!(words(""), Vec::<String>::new());
        for bad in ["a 'b", "a \"b", "a \\"] {
            assert!(split_words(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_list_is_shown_as_a_string_that_reads_back() {
        let list: Vec<String> = ["sh", "-c", "echo \"$1\" >&2; exit 4", "", "a\\b", "{file}"]
            .iter()
            .map(std::string::ToString::to_string)
            .collect();
        let shown = join_words(&list);
        assert_eq!(shown, r#"sh -c "echo \"$1\" >&2; exit 4" "" "a\\b" {file}"#);
        assert_eq!(split_words(&shown).unwrap(), list);
    }

    #[test]
    fn only_the_end_of_the_output_is_kept() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i % 251) as u8).collect();
        assert_eq!(read_tail(&*data, 10).unwrap(), &data[data.len() - 10..]);
        assert_eq!(read_tail(&*data, 1 << 20).unwrap(), data);
        assert_eq!(read_tail(&b""[..], 10).unwrap(), b"");
    }

    #[test]
    fn terminal_commands_wait_as_told() {
        assert!(Wait::OnError.waits(true));
        assert!(!Wait::OnError.waits(false));
        assert!(Wait::Always.waits(false) && Wait::Always.waits(true));
        assert!(!Wait::Never.waits(true) && !Wait::Never.waits(false));
        for name in Wait::NAMES {
            assert!(Wait::from_name(name).is_some(), "{name}");
        }
    }

    #[test]
    fn quitting_asks_while_background_commands_run() {
        let (_tmp, mut app) = setup(Vec::new());
        app.background.external_jobs.running = 2;
        assert!(app.apply(Command::Quit).is_continue());
        assert!(matches!(app.mode, Mode::ConfirmQuit { running: 2, .. }));
        // Any other key cancels, back to where it was.
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
        let _ = app.apply(Command::VisualStart);
        let _ = app.apply(Command::Quit);
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Visual { .. }));
        let _ = app.apply(Command::Back);
        // `y` quits.
        let _ = app.apply(Command::Quit);
        assert!(app.apply(Command::ConfirmQuit).is_break());
        // `y` outside the dialog does nothing.
        app.mode = Mode::Filer;
        assert!(app.apply(Command::ConfirmQuit).is_continue());
        // Nothing running: quit at once.
        app.background.external_jobs.running = 0;
        assert!(app.apply(Command::Quit).is_break());
    }

    #[test]
    fn placeholders_are_read_per_argument() {
        assert_eq!(
            parse_arg("--out={stem}.zip").unwrap(),
            [
                Piece::Text("--out=".into()),
                Piece::Var(Var::Stem),
                Piece::Text(".zip".into())
            ]
        );
        assert_eq!(parse_arg("{file}").unwrap(), [Piece::Var(Var::File)]);
        assert_eq!(parse_arg("{{x}}").unwrap(), [Piece::Text("{x}".into())]);
        assert_eq!(parse_arg("").unwrap(), [Piece::Text(String::new())]);
        let err = parse_arg("{flie}").unwrap_err().en;
        assert!(
            err.starts_with("unknown placeholder {flie} (known: {file} {files}"),
            "{err}"
        );
        assert!(parse_arg("{file").unwrap_err().en.starts_with("unclosed {"));
        assert!(parse_arg("a}b").unwrap_err().en.starts_with("lone }"));
        assert_eq!(
            parse_arg("--in={files}").unwrap_err().en,
            "{files} must be an argument of its own, not part of \"--in={files}\""
        );
    }

    #[test]
    fn a_template_needs_a_program() {
        assert!(Template::parse(&[]).is_err());
        assert!(Template::parse(&[String::new()]).is_err());
        assert!(Template::parse(&["{files}".into()]).is_err());
        assert!(template("cp {file} {other_dir}").uses(Var::OtherDir));
        assert!(!template("cp {file} {other_dir}").uses(Var::Files));
    }

    fn ctx() -> Context {
        Context {
            file: Some("/w/my photo (1).JPG".into()),
            files: vec!["/w/写真 a.png".into(), "/w/it's \"b\";$(rm).txt".into()],
            dir: "/w".into(),
            other_dir: Some("/o d".into()),
            other_file: Some("/o d/x".into()),
        }
    }

    #[test]
    fn placeholders_become_whole_arguments() {
        let ctx = ctx();
        assert_eq!(
            expand(&template("cp {file} {other_dir}"), &ctx).unwrap(),
            os(&["cp", "/w/my photo (1).JPG", "/o d"])
        );
        assert_eq!(
            expand(&template("zip -r {stem}.zip {files}"), &ctx).unwrap(),
            os(&[
                "zip",
                "-r",
                "my photo (1).zip",
                "/w/写真 a.png",
                "/w/it's \"b\";$(rm).txt"
            ])
        );
        assert_eq!(
            expand(&template("echo {name} {ext} {dir} {other_file} {{}}"), &ctx).unwrap(),
            os(&["echo", "my photo (1).JPG", "JPG", "/w", "/o d/x", "{}"])
        );
        // An array is taken as the arguments, word by word.
        let t = Template::parse(&[
            "sh".into(),
            "-c".into(),
            "convert \"$KURA_FILE\" {x}".into(),
        ]);
        assert!(t.is_err(), "placeholders are read in every argument");
        let t = Template::parse(&[
            "sh".into(),
            "-c".into(),
            "echo \"$1\"".into(),
            "sh".into(),
            "{file}".into(),
        ])
        .unwrap();
        assert_eq!(
            expand(&t, &ctx).unwrap(),
            os(&["sh", "-c", "echo \"$1\"", "sh", "/w/my photo (1).JPG"])
        );
    }

    #[test]
    fn missing_values_are_reported() {
        let empty = Context {
            dir: "/w".into(),
            ..Context::default()
        };
        assert_eq!(
            expand(&template("ls {file}"), &empty).unwrap_err(),
            "No entry under the cursor"
        );
        assert_eq!(
            expand(&template("ls {files}"), &empty).unwrap_err(),
            "No entry under the cursor"
        );
        assert_eq!(
            expand(&template("ls {other_dir}"), &empty).unwrap_err(),
            "The other pane is not on the local disk"
        );
        assert_eq!(
            expand(&template("ls {dir}"), &empty).unwrap(),
            os(&["ls", "/w"])
        );
        let no_ext = Context {
            file: Some("/w/Makefile".into()),
            ..empty
        };
        assert_eq!(
            expand(&template("echo {stem} [{ext}]"), &no_ext).unwrap(),
            os(&["echo", "Makefile", "[]"])
        );
    }

    #[test]
    fn the_environment_has_the_same_paths() {
        let env = ctx().env();
        let get = |k: &str| env.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
        assert_eq!(get("KURA_FILE"), Some("/w/my photo (1).JPG".into()));
        assert_eq!(
            get("KURA_FILES"),
            Some("/w/写真 a.png\n/w/it's \"b\";$(rm).txt".into())
        );
        assert_eq!(get("KURA_DIR"), Some("/w".into()));
        assert_eq!(get("KURA_OTHER_DIR"), Some("/o d".into()));
        assert_eq!(get("KURA_OTHER_FILE"), Some("/o d/x".into()));
        assert!(env.iter().all(|(n, _)| ENV_VARS.contains(n)));
        let bare = Context {
            dir: "/w".into(),
            ..Context::default()
        };
        assert_eq!(bare.env(), vec![("KURA_DIR", OsString::from("/w"))]);
    }

    #[cfg(unix)]
    #[test]
    fn finished_messages_show_the_last_line() {
        use std::os::unix::process::ExitStatusExt;
        let ok = ExitStatus::from_raw(0);
        let failed = ExitStatus::from_raw(2 << 8);
        assert_eq!(
            finished_message("zip", ok, b"", b""),
            Ok("zip: done".into())
        );
        assert_eq!(
            finished_message("zip", ok, b"adding a\n  adding b  \n\n", b""),
            Ok("zip: adding b".into())
        );
        assert_eq!(
            finished_message("zip", failed, b"", b"warn\nno such file\n"),
            Err("zip exited with status 2: no such file".into())
        );
        assert_eq!(
            finished_message("zip", failed, b"", b""),
            Err("zip exited with status 2".into())
        );
        assert_eq!(
            finished_message("zip", ExitStatus::from_raw(9), b"", b""),
            Err("zip was terminated by a signal".into())
        );
    }

    pub(crate) fn external(name: &str, run: &str, mode: RunMode) -> External {
        External {
            name: name.into(),
            run: template(run),
            run_text: run.into(),
            key: None,
            mode,
            wait: Wait::OnError,
            remote: Remote::Refuse,
            ai: false,
        }
    }

    /// Left pane in `left/` (files `a b.txt`, `c`), right pane in `right/`.
    fn setup(externals: Vec<External>) -> (tempfile::TempDir, App) {
        let tmp = tempfile::tempdir().unwrap();
        let (left, right) = (tmp.path().join("left"), tmp.path().join("right"));
        fs::create_dir_all(&left).unwrap();
        fs::create_dir_all(&right).unwrap();
        fs::write(left.join("a b.txt"), "A").unwrap();
        fs::write(left.join("c"), "C").unwrap();
        let mut app =
            App::with_panes(Picker::halfblocks(), left, right, tmp.path().into()).unwrap();
        app.externals = externals;
        (tmp, app)
    }

    fn message(app: &App) -> (MessageLevel, &str) {
        let m = app.message.as_ref().expect("a message");
        (m.level, m.text.as_str())
    }

    #[test]
    fn a_terminal_command_is_queued_for_the_event_loop() {
        let ext = external("Copy", "cp {file} {other_dir}", RunMode::Terminal);
        let (tmp, mut app) = setup(vec![ext]);
        let _ = app.apply(Command::RunExternal(0));
        let run = app.pending.run.take().expect("queued");
        let left = tmp.path().join("left");
        assert_eq!(run.name, "Copy");
        assert_eq!(
            run.argv,
            vec![
                OsString::from("cp"),
                left.join("a b.txt").into(),
                tmp.path().join("right").into()
            ]
        );
        assert_eq!(run.dir, left);
        assert_eq!(run.mode, RunMode::Terminal);
        // An index without a command does nothing.
        let _ = app.apply(Command::RunExternal(7));
        assert!(app.pending.run.is_none());
        assert!(app.message.is_none());
    }

    #[test]
    fn marked_entries_are_the_files() {
        let ext = external("Echo", "echo {files}", RunMode::Terminal);
        let (tmp, mut app) = setup(vec![ext]);
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::MoveDown(1));
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::RunExternal(0));
        let run = app.pending.run.take().unwrap();
        let left = tmp.path().join("left");
        assert_eq!(
            run.argv,
            vec![
                OsString::from("echo"),
                left.join("a b.txt").into(),
                left.join("c").into()
            ]
        );
        let files = run.env.iter().find(|(k, _)| *k == "KURA_FILES").unwrap();
        assert_eq!(
            files.1,
            OsString::from(format!(
                "{}\n{}",
                left.join("a b.txt").display(),
                left.join("c").display()
            ))
        );
    }

    #[test]
    fn a_command_is_not_run_inside_an_archive() {
        let exts = vec![
            external("Copy", "cp {file} {other_dir}", RunMode::Terminal),
            external("List", "ls {file}", RunMode::Terminal),
        ];
        let (tmp, mut app) = setup(exts);
        let zip = crate::archive::fixtures::zip_bytes(&[(b"f", 0, b"")]);
        fs::write(tmp.path().join("right/a.zip"), zip).unwrap();
        app.right.refresh().unwrap();
        app.switch_pane();
        let _ = app.apply(Command::Open);
        assert!(app.right.location.archive().is_some());
        // Not even by its own command from inside.
        app.run_external(Origin::User, 1);
        assert!(app.pending.run.is_none());
        assert_eq!(
            message(&app),
            (
                MessageLevel::Info,
                "List: Not available inside an archive; copy the file out first"
            )
        );
        // The other pane inside one: a command that uses it is refused.
        app.switch_pane();
        let _ = app.apply(Command::RunExternal(0));
        assert!(app.pending.run.is_none());
        assert_eq!(
            message(&app),
            (
                MessageLevel::Info,
                "Copy: the other pane is inside an archive"
            )
        );
        let _ = app.apply(Command::RunExternal(1));
        assert!(app.pending.run.is_some());
    }

    #[test]
    fn a_command_is_not_run_in_a_pane_on_an_ssh_host() {
        use crate::vfs::{mem::MemFs, Location};
        let remote = |p: &str| Location::Remote {
            host: "web".into(),
            path: p.into(),
        };
        let fs = MemFs::with(&["/r"], &[("/r/a.txt", "x")]);
        let exts = vec![
            external("Copy", "cp {file} {other_dir}", RunMode::Terminal),
            external("List", "ls {file}", RunMode::Terminal),
        ];
        let (_tmp, mut app) = setup(exts);
        app.left = Pane::with_fs(
            std::sync::Arc::<crate::vfs::mem::MemFs>::clone(&fs),
            remote("/r"),
        )
        .unwrap();
        let _ = app.apply(Command::RunExternal(0));
        assert!(app.pending.run.is_none());
        assert_eq!(
            message(&app),
            (MessageLevel::Info, "Copy: not run on an ssh host")
        );

        // The other pane on a host: only a command that uses it is refused.
        app.switch_pane();
        let _ = app.apply(Command::RunExternal(0));
        assert!(app.pending.run.is_none());
        assert_eq!(
            message(&app),
            (MessageLevel::Info, "Copy: the other pane is on an ssh host")
        );
        let _ = app.apply(Command::RunExternal(1));
        // Not refused for the host: there is just no file here.
        assert_eq!(message(&app).1, "List: No entry under the cursor");
    }

    #[test]
    fn the_preview_refuses_only_commands_that_use_the_other_pane() {
        let exts = vec![
            external("Copy", "cp {file} {other_dir}", RunMode::Terminal),
            external("Zip", "zip x.zip {files}", RunMode::Terminal),
        ];
        let (_tmp, mut app) = setup(exts);
        let _ = app.apply(Command::ToggleTextPreview);
        assert!(app.text.preview.is_some());
        let _ = app.apply(Command::RunExternal(0));
        assert!(app.pending.run.is_none());
        assert_eq!(
            message(&app),
            (MessageLevel::Info, "Close the preview first")
        );
        let _ = app.apply(Command::RunExternal(1));
        assert!(app.pending.run.is_some());
    }

    #[test]
    fn an_empty_folder_has_no_file() {
        let ext = external("List", "ls {file}", RunMode::Terminal);
        let (_tmp, mut app) = setup(vec![ext]);
        app.switch_pane();
        let _ = app.apply(Command::RunExternal(0));
        assert!(app.pending.run.is_none());
        assert_eq!(
            message(&app),
            (MessageLevel::Info, "List: No entry under the cursor")
        );
    }

    #[test]
    fn the_menu_lists_and_runs_the_commands() {
        let (_tmp, mut app) = setup(Vec::new());
        // Without commands of the config file: kura's own only, and the
        // first row is one of them.
        let _ = app.apply(Command::CommandMenu);
        assert!(matches!(app.mode, Mode::Commands { selected: 0 }));
        let _ = app.apply(Command::Open);
        assert!(app.pending.run.is_none());
        assert!(matches!(app.mode, Mode::CopyNames { .. }));
        let _ = app.apply(Command::Back);

        app.externals = vec![
            external("One", "echo 1", RunMode::Terminal),
            external("Two", "echo {name}", RunMode::Terminal),
        ];
        let _ = app.apply(Command::CommandMenu);
        assert!(matches!(app.mode, Mode::Commands { selected: 0 }));
        let _ = app.apply(Command::MoveDown(5));
        // Two commands, then kura's own.
        let last = 1 + MENU_BUILTINS.len();
        assert!(matches!(app.mode, Mode::Commands { selected } if selected == last));
        let _ = app.apply(Command::GoTop);
        assert!(matches!(app.mode, Mode::Commands { selected: 0 }));
        let _ = app.apply(Command::MoveDown(1));
        // A command's key does nothing in the menu.
        let _ = app.apply(Command::RunExternal(0));
        assert!(app.pending.run.is_none());
        let _ = app.apply(Command::Open);
        assert!(matches!(app.mode, Mode::Filer));
        let run = app.pending.run.take().unwrap();
        assert_eq!(run.argv, os(&["echo", "a b.txt"]));

        for close in [Command::Back, Command::CommandMenu] {
            let _ = app.apply(Command::CommandMenu);
            let _ = app.apply(close);
            assert!(matches!(app.mode, Mode::Filer));
            assert!(app.pending.run.is_none());
        }
    }

    #[test]
    fn the_menu_runs_kuras_own_commands_after_the_config_files() {
        let (_tmp, mut app) = setup(vec![external("One", "echo 1", RunMode::Terminal)]);
        assert_eq!(app.command_menu_len(), 1 + MENU_BUILTINS.len());
        let _ = app.apply(Command::CommandMenu);
        let _ = app.apply(Command::MoveDown(1));
        let _ = app.apply(Command::Open);
        assert!(app.pending.run.is_none());
        // Copy names / paths: its menu opens, as `t` would.
        assert!(matches!(app.mode, Mode::CopyNames { .. }));
        // Every one of kura's own is an action with a key in the file list.
        for b in MENU_BUILTINS {
            let (_, cmd, _) = crate::keymap::ACTIONS
                .iter()
                .find(|(name, _, _)| *name == b.action)
                .expect(b.action);
            assert_eq!(*cmd, b.command);
            let keymap = crate::keymap::Keymap::default();
            let keys = crate::keymap::keys_for(crate::keymap::KeyMode::Filer, &keymap, b.action);
            assert!(!keys.is_empty(), "{}", b.action);
        }
    }

    #[test]
    fn the_key_help_lists_the_commands() {
        let mut ext = external("Zip", "zip {files}", RunMode::Background);
        ext.key = Some(Key::parse("ctrl-z").unwrap());
        let (_tmp, mut app) = setup(vec![ext, external("Two", "true", RunMode::Terminal)]);
        let _ = app.apply(Command::Help);
        let Mode::Help { rows, .. } = &app.mode else {
            panic!("no help");
        };
        let last: Vec<(&str, &str, &str)> = rows[rows.len() - 2..]
            .iter()
            .map(|r| (r.keys.as_str(), r.action, r.description.as_str()))
            .collect();
        assert_eq!(
            last,
            [("ctrl-z", HELP_ACTION, "Zip"), ("", HELP_ACTION, "Two")]
        );
        assert!(rows
            .iter()
            .any(|r| r.action == "command_menu" && r.keys == ":"));
    }

    fn deny_policy(dir: &Path, deny: &[&str]) -> crate::guard::Policy {
        let src = crate::guard::Sources {
            launch_dir: dir.to_path_buf(),
            deny: deny.iter().map(std::string::ToString::to_string).collect(),
            ..Default::default()
        };
        crate::guard::Policy::build(&src).0
    }

    #[test]
    fn a_request_from_an_ai_has_every_path_checked() {
        let ext = external("Copy", "cp {file} {other_dir}", RunMode::Terminal);
        let (tmp, mut app) = setup(vec![ext]);
        let log = tmp.path().join("ai.log");
        app.guard.log = Some(log.clone());
        app.guard.policy = deny_policy(tmp.path(), &["*.txt"]);

        // The entry under the cursor is denied.
        app.run_external(Origin::Agent, 0);
        assert!(app.pending.run.is_none());
        let (level, text) = message(&app);
        assert_eq!(level, MessageLevel::Error);
        assert!(text.starts_with("AI guard refused run"), "{text}");
        assert!(!text.contains("a b.txt"), "never names the place: {text}");
        let logged = fs::read_to_string(&log).unwrap();
        assert!(
            logged.contains("run") && logged.contains("a b.txt"),
            "{logged}"
        );

        // The same request from the user's key runs.
        app.message = None;
        app.run_external(Origin::User, 0);
        assert!(app.pending.run.take().is_some());

        // Allowed paths run, and are logged.
        let _ = app.apply(Command::MoveDown(1));
        app.run_external(Origin::Agent, 0);
        assert!(app.pending.run.take().is_some());
        assert_eq!(fs::read_to_string(&log).unwrap().lines().count(), 2);

        // The other pane outside the allowed folders: a command from an AI
        // that does not use it gets neither the path nor its variable.
        let outside = tempfile::tempdir().unwrap();
        app.right = Pane::new(outside.path().to_path_buf()).unwrap();
        app.externals = vec![external("Cat", "cat {file}", RunMode::Terminal)];
        app.run_external(Origin::Agent, 0);
        let p = app.pending.run.take().expect("runs");
        let keys: Vec<&str> = p.env.iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, ["KURA_FILE"]);
        // From the user's key, every variable is there.
        app.run_external(Origin::User, 0);
        let p = app.pending.run.take().unwrap();
        assert!(p.env.iter().any(|(k, _)| *k == "KURA_OTHER_DIR"));
        // One that uses it is refused.
        app.externals = vec![external("Ls", "ls {other_dir}", RunMode::Terminal)];
        app.run_external(Origin::Agent, 0);
        assert!(app.pending.run.is_none());
        assert_eq!(message(&app).0, MessageLevel::Error);
    }

    #[test]
    fn a_command_is_not_run_where_a_copy_writes() {
        let (tmp, mut app) = setup(vec![external("Cat", "cat {file}", RunMode::Terminal)]);
        let left = tmp.path().join("left");
        app.background
            .tasks
            .hold_for_tests(vec![Location::Local(left.join("c"))]);
        app.current_pane_mut().selected = 0;
        let selected = app.selected_path().unwrap();
        assert!(selected.ends_with("a b.txt"), "{}", selected.display());
        app.run_external(Origin::User, 0);
        assert!(app.pending.run.take().is_some(), "elsewhere it runs");
        // A folder being copied into (or moved away) is in use, and so is
        // everything in it.
        app.background.tasks = crate::task::Tasks::default();
        app.background
            .tasks
            .hold_for_tests(vec![Location::Local(left)]);
        app.run_external(Origin::User, 0);
        assert!(app.pending.run.is_none());
        assert_eq!(
            message(&app),
            (
                MessageLevel::Error,
                "Busy: left is being copied, moved or deleted"
            )
        );
    }

    #[test]
    fn an_ai_gets_only_the_paths_run_uses() {
        let c = ctx();
        let used = c.only_used(&template("echo {stem}"));
        assert_eq!(used.file, c.file);
        assert!(used.files.is_empty() && used.other_dir.is_none() && used.other_file.is_none());
        assert_eq!(used.dir, c.dir);
        assert!(used.env_used(&template("echo {stem}")).is_empty());
        let t = template("cp {files} {other_dir}");
        let used = c.only_used(&t);
        assert_eq!(used.file, None);
        assert_eq!(used.files, c.files);
        let keys: Vec<&str> = used.env_used(&t).iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, ["KURA_FILES", "KURA_OTHER_DIR"]);
        let t = template("x {file} {dir} {other_file}");
        let keys: Vec<&str> = c
            .only_used(&t)
            .env_used(&t)
            .iter()
            .map(|(k, _)| *k)
            .collect();
        assert_eq!(keys, ["KURA_FILE", "KURA_DIR", "KURA_OTHER_FILE"]);
    }

    /// Wait for the background commands and report them.
    fn wait(app: &mut App) {
        let start = std::time::Instant::now();
        while app.background.external_jobs.running > 0 {
            app.collect_external();
            assert!(start.elapsed().as_secs() < 10, "command did not end");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_background_command_runs_in_the_folder_and_rereads_the_panes() {
        let exts = vec![
            external("Copy", "cp {file} {other_dir}", RunMode::Background),
            external(
                "Env",
                "sh -c 'printf %s \"$KURA_FILE|$KURA_OTHER_DIR\" > \"out $(basename \"$PWD\")\"; echo written'",
                RunMode::Background,
            ),
            external("Fail", "sh -c 'echo oops >&2; exit 3'", RunMode::Background),
            external("Missing", "kura-no-such-program-x", RunMode::Background),
            external(
                "Loud",
                "sh -c 'head -c 300000 /dev/zero | tr \"\\000\" a; echo; echo last'",
                RunMode::Background,
            ),
        ];
        let (tmp, mut app) = setup(exts);
        let (left, right) = (tmp.path().join("left"), tmp.path().join("right"));

        let _ = app.apply(Command::RunExternal(0));
        assert_eq!(message(&app), (MessageLevel::Info, "Copy: running"));
        wait(&mut app);
        assert_eq!(fs::read_to_string(right.join("a b.txt")).unwrap(), "A");
        assert_eq!(message(&app), (MessageLevel::Info, "Copy: done"));
        // The other pane shows the copy without a file watcher.
        assert!(app.right.items.iter().any(|e| e.file_name() == "a b.txt"));

        let _ = app.apply(Command::RunExternal(1));
        wait(&mut app);
        assert_eq!(message(&app), (MessageLevel::Info, "Env: written"));
        assert_eq!(
            fs::read_to_string(left.join("out left")).unwrap(),
            format!("{}|{}", left.join("a b.txt").display(), right.display())
        );
        assert!(app.left.items.iter().any(|e| e.file_name() == "out left"));

        let _ = app.apply(Command::RunExternal(2));
        wait(&mut app);
        assert_eq!(
            message(&app),
            (MessageLevel::Error, "Fail exited with status 3: oops")
        );

        let _ = app.apply(Command::RunExternal(3));
        assert_eq!(app.background.external_jobs.running, 0);
        let (level, text) = message(&app);
        assert_eq!(level, MessageLevel::Error);
        assert!(text.starts_with("Missing: "), "{text}");

        // A lot of output: only its end is kept.
        let _ = app.apply(Command::RunExternal(4));
        wait(&mut app);
        assert_eq!(message(&app), (MessageLevel::Info, "Loud: last"));

        // A command still running: quitting asks first.
        app.externals
            .push(external("Slow", "sleep 5", RunMode::Background));
        let _ = app.apply(Command::RunExternal(5));
        let _ = app.apply(Command::Quit);
        assert!(matches!(app.mode, Mode::ConfirmQuit { running: 1, .. }));
    }
}
