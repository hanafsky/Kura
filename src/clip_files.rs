//! `C`: put the marked entries (or the one under the cursor) on the
//! system clipboard *as files*, so that ⌘V / Ctrl-V in Finder, Explorer,
//! a file manager, Slack or a mail pastes the files themselves (#189).
//! `Y` puts `@path` text there instead ([`crate::clipboard`]).
//!
//! The terminals kura runs in cannot drag files out to other apps yet;
//! this is the way out until they can.
//!
//! - macOS: `osascript` runs a fixed JXA script that writes file URLs to
//!   `NSPasteboard`. The paths are its arguments (`argv`), never text
//!   inside the script.
//! - Wayland: `wl-copy --type text/uri-list`; X11: `xclip -selection
//!   clipboard -t text/uri-list`. The URIs (percent-encoded) go to stdin.
//! - WSL: Windows PowerShell's `Set-Clipboard -LiteralPath` with the paths
//!   made Windows paths by `wslpath -w`. The script is fixed
//!   (`-EncodedCommand`); the paths go to its stdin, UTF-8 and separated by
//!   NUL.
//!
//! No shell is involved anywhere. The command runs on a thread of its own
//! (PowerShell takes seconds to start), with a time limit after which its
//! process group is killed. Only local files: a pane on an ssh host or
//! inside an archive is refused before this (see `App::apply`), and so is
//! kura itself running over ssh (the tool would fill that host's
//! clipboard), unless `KURA_CLIPBOARD=native` says otherwise.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::app::App;
use crate::clipboard::ClipEnv;
use crate::i18n::{tt, Text, Tr};
use crate::mode::{Mode, PaneType};

/// How the files are put on the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// macOS: `osascript` writing `NSPasteboard`.
    Pasteboard,
    /// Wayland: `wl-copy`.
    WlCopy,
    /// X11: `xclip`.
    Xclip,
    /// WSL: `powershell.exe` (Windows PowerShell) `Set-Clipboard`.
    PowerShell,
}

impl Way {
    /// The program run.
    pub fn program(self) -> &'static str {
        match self {
            Way::Pasteboard => "osascript",
            Way::WlCopy => "wl-copy",
            Way::Xclip => "xclip",
            Way::PowerShell => "powershell.exe",
        }
    }

    /// How long the program may take.
    fn timeout(self) -> Duration {
        match self {
            // Windows PowerShell can take seconds to start.
            Way::PowerShell => Duration::from_secs(30),
            _ => Duration::from_secs(10),
        }
    }

    /// Whether the program leaves a process behind that keeps serving the
    /// clipboard (wl-copy and xclip fork one, and exit).
    fn forks_a_server(self) -> bool {
        matches!(self, Way::WlCopy | Way::Xclip)
    }
}

/// kura runs over ssh: a tool there would fill that host's clipboard.
pub const OVER_SSH: Tr = Tr::new(
    "kura runs over ssh: files can be copied as files on this computer only",
    "kura が ssh の先で動いている: ファイルとしてのコピーは手元のコンピュータでだけ使える",
);

/// No display server to hold a clipboard.
pub const NO_CLIPBOARD: Tr = Tr::new(
    "No clipboard to copy files to (no Wayland or X11 display)",
    "ファイルを載せるクリップボードがない（Wayland も X11 の画面もない）",
);

/// `C` while the last one still runs.
pub const STILL_COPYING: Tr = Tr::new(
    "Still copying the files to the clipboard",
    "まだファイルをクリップボードにコピーしている",
);

/// More names than the clipboard tools are given at once.
pub const TOO_MANY: Tr = Tr::new(
    "Too many files to copy to the clipboard at once",
    "一度にクリップボードへコピーするにはファイルが多すぎる",
);

/// At most this many bytes of paths are handed to a tool (the command
/// line of osascript has a limit, and so does the memory kept for them).
pub const MAX_PATH_BYTES: usize = 256 * 1024;

/// Choose the way for this environment. `KURA_CLIPBOARD=native` uses the
/// local tool even over ssh (an X11 forwarded display, say); `osc52`
/// does not matter here (OSC 52 carries text only).
pub fn choose_way(env: &ClipEnv) -> Result<Way, Tr> {
    let native = env
        .mode
        .as_deref()
        .is_some_and(|m| m.trim().eq_ignore_ascii_case("native"));
    if env.ssh && !native {
        return Err(OVER_SSH);
    }
    if env.macos {
        Ok(Way::Pasteboard)
    } else if env.wsl {
        Ok(Way::PowerShell)
    } else if env.wayland {
        Ok(Way::WlCopy)
    } else if env.x11 {
        Ok(Way::Xclip)
    } else {
        Err(NO_CLIPBOARD)
    }
}

/// The JXA script for `osascript`: file URLs of its arguments onto the
/// pasteboard `pasteboard` (a JXA expression).
fn jxa_script(pasteboard: &str) -> String {
    format!(
        "ObjC.import('AppKit');\n\
         function run(argv) {{\n\
         \x20 if (argv.length === 0) throw new Error('no files');\n\
         \x20 const urls = $.NSMutableArray.array;\n\
         \x20 for (const p of argv) urls.addObject($.NSURL.fileURLWithPath(p));\n\
         \x20 const pb = {pasteboard};\n\
         \x20 pb.clearContents;\n\
         \x20 if (!pb.writeObjects(urls)) throw new Error('the pasteboard refused the files');\n\
         \x20 return String(argv.length);\n\
         }}\n"
    )
}

/// The general pasteboard (the one ⌘V reads).
const GENERAL_PASTEBOARD: &str = "$.NSPasteboard.generalPasteboard";

/// The script for Windows PowerShell: the paths from stdin (UTF-8 bytes,
/// read raw so that the console code page does not garble them, NUL
/// between them) onto the clipboard as a file drop list. `-LiteralPath`:
/// `[` and `*` in a name are no wildcards.
const POWERSHELL_SCRIPT: &str = "$ErrorActionPreference = 'Stop'\n\
$ms = New-Object System.IO.MemoryStream\n\
[Console]::OpenStandardInput().CopyTo($ms)\n\
$text = [System.Text.Encoding]::UTF8.GetString($ms.ToArray())\n\
$paths = @($text.Split([char]0) | Where-Object { $_ -ne '' })\n\
if ($paths.Count -eq 0) { throw 'no files' }\n\
Set-Clipboard -LiteralPath $paths\n";

/// `-EncodedCommand`'s argument: base64 of the UTF-16LE script.
fn encoded_command(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    crate::clipboard::base64_encode(&bytes)
}

/// The bytes of a path (as the file system has them on Unix).
#[cfg(unix)]
fn path_bytes(path: &Path) -> std::borrow::Cow<'_, [u8]> {
    use std::os::unix::ffi::OsStrExt;
    std::borrow::Cow::Borrowed(path.as_os_str().as_bytes())
}

#[cfg(not(unix))]
fn path_bytes(path: &Path) -> std::borrow::Cow<'_, [u8]> {
    std::borrow::Cow::Owned(path.to_string_lossy().into_owned().into_bytes())
}

/// `file://` URI of an absolute path: every byte but the unreserved ones
/// and `/` percent-encoded, so that a space, `%`, a newline or a name
/// that is not UTF-8 stays inside its one line.
pub fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &b in path_bytes(path).iter() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            uri.push(char::from(b));
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// `text/uri-list` (RFC 2483): one URI per line, CRLF after each.
pub fn uri_list(paths: &[PathBuf]) -> String {
    let mut list = String::new();
    for p in paths {
        list.push_str(&file_uri(p));
        list.push_str("\r\n");
    }
    list
}

/// A command to run: the program's name, its arguments and its stdin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invocation {
    pub program: &'static str,
    pub args: Vec<OsString>,
    pub stdin: Vec<u8>,
}

/// The command that puts `paths` on the clipboard by `way`. For
/// [`Way::PowerShell`], `paths` are the Windows paths.
pub fn invocation(way: Way, paths: &[PathBuf]) -> Invocation {
    invocation_with(way, paths, GENERAL_PASTEBOARD)
}

fn invocation_with(way: Way, paths: &[PathBuf], pasteboard: &str) -> Invocation {
    let os = |s: &str| OsString::from(s);
    match way {
        Way::Pasteboard => {
            let mut args = vec![
                os("-l"),
                os("JavaScript"),
                os("-e"),
                OsString::from(jxa_script(pasteboard)),
                os("--"),
            ];
            args.extend(paths.iter().map(|p| p.as_os_str().to_owned()));
            Invocation {
                program: way.program(),
                args,
                stdin: Vec::new(),
            }
        }
        Way::WlCopy => Invocation {
            program: way.program(),
            args: vec![os("--type"), os("text/uri-list")],
            stdin: uri_list(paths).into_bytes(),
        },
        Way::Xclip => Invocation {
            program: way.program(),
            args: ["-selection", "clipboard", "-t", "text/uri-list", "-i"]
                .into_iter()
                .map(os)
                .collect(),
            stdin: uri_list(paths).into_bytes(),
        },
        Way::PowerShell => {
            let mut stdin = Vec::new();
            for p in paths {
                stdin.extend_from_slice(&path_bytes(p));
                stdin.push(0);
            }
            Invocation {
                program: way.program(),
                args: vec![
                    os("-NoProfile"),
                    os("-NonInteractive"),
                    os("-STA"),
                    os("-EncodedCommand"),
                    OsString::from(encoded_command(POWERSHELL_SCRIPT)),
                ],
                stdin,
            }
        }
    }
}

/// The status line text when `program` is not installed.
pub fn not_found_message(program: &str) -> Text {
    match program {
        "wl-copy" => Text::from(Tr::new(
            "wl-copy not found: install wl-clipboard (e.g. sudo apt install wl-clipboard)",
            "wl-copy が見つからない: wl-clipboard を入れる（sudo apt install wl-clipboard など）",
        )),
        "xclip" => Text::from(Tr::new(
            "xclip not found: install xclip (e.g. sudo apt install xclip)",
            "xclip が見つからない: xclip を入れる（sudo apt install xclip など）",
        )),
        "powershell.exe" | "wslpath" => tt!(
            "{program} not found: WSL's Windows interop must be on (see /etc/wsl.conf)",
            "{program} が見つからない: WSL から Windows のコマンドを使えるようにする（/etc/wsl.conf）"
        ),
        // osascript, which comes with macOS.
        _ => Text::from(format!("{program}: command not found")),
    }
}

/// How a command ended.
enum Ended {
    Ok,
    Failed(String),
}

/// Where the tools are looked up, and what is set in their environment.
#[derive(Debug, Clone, Default)]
pub struct Tools {
    /// `PATH` to look the tools up in.
    pub path_var: Option<OsString>,
    /// Set for the tools (the tests point `HOME`, `XDG_*` and `TMPDIR` to
    /// a temporary folder).
    pub envs: Vec<(OsString, OsString)>,
}

impl Tools {
    fn find(&self, name: &str) -> Option<PathBuf> {
        crate::document::find_program(name, self.path_var.as_deref(), &[])
    }

    fn command(&self, program: &Path) -> Command {
        let mut cmd = Command::new(program);
        cmd.envs(self.envs.iter().map(|(k, v)| (k, v)));
        cmd
    }
}

/// Run `inv` (the program found by `tools`) with its stdin written,
/// giving up after `timeout`. A program that forks a clipboard server
/// (`forks_server`) has its stdout and stderr on null: the server would
/// hold the pipes open (and must outlive this call: its process group
/// is killed only when the program did not end in time).
fn run(inv: &Invocation, tools: &Tools, timeout: Duration, forks_server: bool) -> Result<(), Text> {
    let Some(program) = tools.find(inv.program) else {
        return Err(not_found_message(inv.program));
    };
    let mut cmd = tools.command(&program);
    cmd.args(&inv.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(if forks_server {
            Stdio::null()
        } else {
            Stdio::piped()
        });
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0)
    };
    let name = inv.program;
    let mut child = cmd
        .spawn()
        .map_err(|e| crate::app::fs_error_message(&e, &program))?;
    let pgid = i32::try_from(child.id()).unwrap_or(0);
    // Written on a thread: a program that does not read would otherwise
    // block this one past the time limit.
    let writer = child.stdin.take().map(|mut stdin| {
        let data = inv.stdin.clone();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        })
    });
    let stderr = child.stderr.take().map(|mut pipe| {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            // Enough for the first line of an error.
            let _ = (&mut pipe).take(64 * 1024).read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
        rx
    });
    let deadline = Instant::now() + timeout;
    let ended = loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break Ended::Ok,
            Ok(Some(status)) => {
                let err = stderr
                    .as_ref()
                    .and_then(|rx| rx.recv_timeout(Duration::from_secs(1)).ok())
                    .unwrap_or_default();
                let err = String::from_utf8_lossy(&err);
                break Ended::Failed(match err.lines().find(|l| !l.trim().is_empty()) {
                    Some(line) => format!("{name}: {}", crate::archive::shown(line.trim())),
                    None => format!("{name} failed ({status})"),
                });
            }
            Ok(None) if Instant::now() >= deadline => {
                crate::cleanup::kill_group(pgid);
                let _ = child.kill();
                let _ = child.wait();
                break Ended::Failed(format!("{name} did not finish in {}s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => break Ended::Failed(format!("{name}: {e}")),
        }
    };
    if let Some(w) = writer {
        // The program ended (or was killed): the pipe is closed, so the
        // writer is done or failing.
        let _ = w.join();
    }
    match ended {
        Ended::Ok => Ok(()),
        Ended::Failed(text) => Err(Text::from(text)),
    }
}

/// `wslpath -w` of each path, each within the time limit. A result with
/// a NUL or a line break (which the PowerShell script would split at) is
/// refused.
fn windows_paths(paths: &[PathBuf], tools: &Tools) -> Result<Vec<PathBuf>, Text> {
    let Some(wslpath) = tools.find("wslpath") else {
        return Err(not_found_message("wslpath"));
    };
    let mut out = Vec::with_capacity(paths.len());
    for path in paths {
        let mut cmd = tools.command(&wslpath);
        // An absolute path starts with `/`: it cannot be taken for an
        // option (wslpath knows no `--`).
        cmd.arg("-w").arg(path);
        let bytes =
            crate::document::run_with(cmd, Duration::from_secs(5), "wslpath", &|| false, None)
                .map_err(|e| Text::from(e.to_string()))?;
        let text = String::from_utf8_lossy(&bytes);
        let win = text.trim_end_matches(['\r', '\n']);
        if win.is_empty() || win.contains(['\0', '\r', '\n']) {
            return Err(tt!(
                "wslpath gave no usable Windows path for {}",
                "wslpath が {} の Windows のパスを返さなかった",
                crate::archive::shown(&path.to_string_lossy())
            ));
        }
        out.push(PathBuf::from(win));
    }
    Ok(out)
}

/// Put `paths` on the clipboard by `way`. Returns how many.
pub fn copy_files(way: Way, paths: &[PathBuf], tools: &Tools) -> Result<usize, Text> {
    let converted;
    let paths = if way == Way::PowerShell {
        converted = windows_paths(paths, tools)?;
        &converted
    } else {
        paths
    };
    run(
        &invocation(way, paths),
        tools,
        way.timeout(),
        way.forks_a_server(),
    )?;
    Ok(paths.len())
}

/// A finished copy.
struct Done {
    result: Result<usize, Text>,
    pane: PaneType,
    paths: Vec<PathBuf>,
}

/// The copy running in the background, if any, and where it reports.
pub struct ClipFiles {
    tx: mpsc::Sender<Done>,
    rx: mpsc::Receiver<Done>,
    /// A copy runs (one at a time).
    pub running: bool,
    /// Where the tools are looked up: the environment's `PATH`, but none
    /// in the tests (so that no test writes the real clipboard by
    /// accident; they set their own).
    pub tools: Tools,
    /// The environment that decides the [`Way`] (`None`: this one).
    pub env: Option<ClipEnv>,
}

impl Default for ClipFiles {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        ClipFiles {
            tx,
            rx,
            running: false,
            tools: Tools {
                path_var: if cfg!(test) {
                    None
                } else {
                    std::env::var_os("PATH")
                },
                envs: Vec::new(),
            },
            env: None,
        }
    }
}

impl App {
    /// `C`: copy the marked entries (or the one under the cursor) to the
    /// clipboard as files, in the background. Local files only: the
    /// caller refuses ssh hosts and archives.
    pub fn copy_files_to_clipboard(&mut self) {
        if self.background.clip_files.running {
            self.notify_info(STILL_COPYING);
            return;
        }
        let paths = crate::actions::target_paths(self);
        if paths.is_empty() {
            return;
        }
        let total = paths.iter().fold(0usize, |n, p| {
            n.saturating_add(p.as_os_str().len()).saturating_add(1)
        });
        if total > MAX_PATH_BYTES {
            self.notify_error(TOO_MANY);
            return;
        }
        let env = self
            .background
            .clip_files
            .env
            .clone()
            .unwrap_or_else(ClipEnv::current);
        let way = match choose_way(&env) {
            Ok(way) => way,
            Err(why) => {
                self.notify_error(why);
                return;
            }
        };
        let tools = self.background.clip_files.tools.clone();
        let tx = self.background.clip_files.tx.clone();
        let pane = self.active;
        self.background.clip_files.running = true;
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                copy_files(way, &paths, &tools)
            }))
            .unwrap_or_else(|_| {
                Err(Text::from(Tr::new(
                    "Copying the files failed unexpectedly",
                    "ファイルのコピー中に予期しないエラー",
                )))
            });
            let _ = tx.send(Done {
                result,
                pane,
                paths,
            });
        });
    }

    /// Report a finished copy; the marks of the files copied are taken
    /// off (like `Y`). Called in the event loop; whether anything changed.
    pub fn poll_clip_files(&mut self) -> bool {
        let Ok(done) = self.background.clip_files.rx.try_recv() else {
            return false;
        };
        self.background.clip_files.running = false;
        match done.result {
            Ok(n) => {
                let pane = match done.pane {
                    PaneType::Left => &mut self.left,
                    PaneType::Right => &mut self.right,
                };
                if !matches!(self.mode, Mode::Changes { .. }) {
                    for p in &done.paths {
                        pane.marked.remove(p);
                    }
                }
                self.notify_info(tt!(
                    "Copied {n} file(s) to the clipboard as files",
                    "{n} 件をファイルとしてクリップボードにコピー"
                ));
            }
            Err(text) => self.notify_error(Text {
                en: format!("Could not copy the files: {}", text.en),
                ja: format!("ファイルをコピーできなかった: {}", text.ja),
            }),
        }
        true
    }

    /// Wait for the copy running (tests).
    #[cfg(test)]
    pub fn wait_clip_files(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while self.background.clip_files.running && Instant::now() < deadline {
            if !self.poll_clip_files() {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::MessageLevel;
    use crate::command::Command;
    use std::fs;

    fn env() -> ClipEnv {
        ClipEnv::default()
    }

    /// Tools looked up in `path_var`, with `HOME`, `XDG_*` and `TMPDIR`
    /// in `home`.
    fn isolated(path_var: Option<OsString>, home: &Path) -> Tools {
        let var = |k: &str, v: PathBuf| (OsString::from(k), v.into_os_string());
        Tools {
            path_var,
            envs: vec![
                var("HOME", home.to_path_buf()),
                var("XDG_CONFIG_HOME", home.join("config")),
                var("XDG_CACHE_HOME", home.join("cache")),
                var("XDG_DATA_HOME", home.join("data")),
                var("XDG_STATE_HOME", home.join("state")),
                var("TMPDIR", home.to_path_buf()),
            ],
        }
    }

    /// The tools of `bin` only (fakes), isolated in `bin/home`.
    fn tools_in(bin: &Path) -> Tools {
        let home = bin.join("home");
        let _ = fs::create_dir_all(&home);
        isolated(Some(bin.as_os_str().to_owned()), &home)
    }

    #[test]
    fn the_way_follows_the_environment() {
        let mac = ClipEnv {
            macos: true,
            ..env()
        };
        assert_eq!(choose_way(&mac), Ok(Way::Pasteboard));
        // WSL has a DISPLAY (WSLg) but Windows' clipboard is the one wanted.
        let wsl = ClipEnv {
            wsl: true,
            wayland: true,
            x11: true,
            ..env()
        };
        assert_eq!(choose_way(&wsl), Ok(Way::PowerShell));
        let both = ClipEnv {
            wayland: true,
            x11: true,
            ..env()
        };
        assert_eq!(choose_way(&both), Ok(Way::WlCopy));
        let x11 = ClipEnv { x11: true, ..env() };
        assert_eq!(choose_way(&x11), Ok(Way::Xclip));
        assert_eq!(choose_way(&env()), Err(NO_CLIPBOARD));
    }

    #[test]
    fn over_ssh_it_refuses_unless_told_native() {
        let remote = ClipEnv {
            ssh: true,
            x11: true,
            ..env()
        };
        assert_eq!(choose_way(&remote), Err(OVER_SSH));
        let osc = ClipEnv {
            mode: Some("osc52".into()),
            ..remote.clone()
        };
        assert_eq!(choose_way(&osc), Err(OVER_SSH));
        let native = ClipEnv {
            mode: Some(" Native ".into()),
            ..remote
        };
        assert_eq!(choose_way(&native), Ok(Way::Xclip));
    }

    #[test]
    fn uris_are_percent_encoded_one_per_line() {
        assert_eq!(
            file_uri(Path::new("/home/u/a b%c.txt")),
            "file:///home/u/a%20b%25c.txt"
        );
        assert_eq!(
            file_uri(Path::new("/tmp/日本.md")),
            "file:///tmp/%E6%97%A5%E6%9C%AC.md"
        );
        // A newline or a quote in a name cannot start another line or
        // end the URI.
        let odd = PathBuf::from("/tmp/a\r\nfile:///etc/passwd\"'");
        let list = uri_list(&[odd, PathBuf::from("/tmp/x")]);
        assert_eq!(
            list,
            "file:///tmp/a%0D%0Afile%3A///etc/passwd%22%27\r\nfile:///tmp/x\r\n"
        );
        assert_eq!(list.lines().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_utf8_keeps_its_bytes() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let p = PathBuf::from(OsStr::from_bytes(b"/tmp/\xff\xfe"));
        assert_eq!(file_uri(&p), "file:///tmp/%FF%FE");
    }

    #[test]
    fn the_paths_are_arguments_or_stdin_never_code() {
        let evil = PathBuf::from("/tmp/x'); $.NSTask.launch(); ('\n$(touch pwned)`id`");
        let paths = vec![PathBuf::from("/tmp/a b"), evil.clone()];

        let mac = invocation(Way::Pasteboard, &paths);
        assert_eq!(mac.program, "osascript");
        let n = mac.args.len();
        // The script is the same whatever the names; they follow `--`.
        assert_eq!(mac.args[3], OsString::from(jxa_script(GENERAL_PASTEBOARD)));
        assert_eq!(mac.args[n - 3], OsString::from("--"));
        assert_eq!(mac.args[n - 2], OsString::from("/tmp/a b"));
        assert_eq!(mac.args[n - 1], evil.as_os_str());
        assert!(mac.stdin.is_empty());
        assert_eq!(invocation(Way::Pasteboard, &[]).args[3], mac.args[3]);

        let wl = invocation(Way::WlCopy, &paths);
        assert_eq!(wl.args, [OsString::from("--type"), "text/uri-list".into()]);
        assert_eq!(wl.stdin, uri_list(&paths).into_bytes());

        let x = invocation(Way::Xclip, &paths);
        let args: Vec<_> = x.args.iter().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(
            args,
            ["-selection", "clipboard", "-t", "text/uri-list", "-i"]
        );
        assert_eq!(x.stdin, uri_list(&paths).into_bytes());

        let win = vec![
            PathBuf::from(r"C:\a b\日本.txt"),
            PathBuf::from(r"\\wsl.localhost\U\x"),
        ];
        let ps = invocation(Way::PowerShell, &win);
        assert_eq!(ps.program, "powershell.exe");
        // The script is fixed; the names are its stdin, NUL after each.
        assert_eq!(
            ps.args.last().unwrap(),
            &OsString::from(encoded_command(POWERSHELL_SCRIPT))
        );
        assert_eq!(
            ps.stdin,
            "C:\\a b\\日本.txt\0\\\\wsl.localhost\\U\\x\0".as_bytes()
        );
    }

    #[test]
    fn the_powershell_script_is_utf16le_base64() {
        // "A" in UTF-16LE is 41 00.
        assert_eq!(encoded_command("A"), "QQA=");
    }

    /// A fake `name` in `bin` that records its arguments (one per line)
    /// and stdin in `log`, then runs `then`.
    #[cfg(unix)]
    fn fake(bin: &Path, name: &str, log: &Path, then: &str) {
        use std::os::unix::fs::PermissionsExt;
        let script = format!(
            "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\" >> '{log}.args'; done\ncat > '{log}.stdin'\nprintf '%s' \"$HOME\" > '{log}.home'\n{then}\n",
            log = log.display()
        );
        let p = bin.join(name);
        fs::write(&p, script).unwrap();
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_tool_gets_the_names_as_they_are_and_no_shell_runs_them() {
        let bin = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let log = work.path().join("log");
        fake(bin.path(), "osascript", &log, "exit 0");
        let pwned = work.path().join("pwned");
        let evil = work.path().join(format!(
            "a\"; touch {} ;'$(touch {})",
            pwned.display(),
            pwned.display()
        ));
        let paths = vec![work.path().join("日本 語.txt"), evil.clone()];
        let tools = tools_in(bin.path());
        assert_eq!(copy_files(Way::Pasteboard, &paths, &tools), Ok(2));
        let args = fs::read_to_string(work.path().join("log.args")).unwrap();
        let args: Vec<&str> = args.lines().collect();
        let n = args.len();
        assert_eq!(args[n - 3], "--");
        assert_eq!(args[n - 2], paths[0].to_str().unwrap());
        assert_eq!(args[n - 1], evil.to_str().unwrap());
        assert!(!pwned.exists());
        // Run with a home of their own, not the user's.
        let home = fs::read_to_string(work.path().join("log.home")).unwrap();
        assert_eq!(Path::new(&home), bin.path().join("home"));

        fake(bin.path(), "xclip", &log, "exit 0");
        assert_eq!(copy_files(Way::Xclip, &paths, &tools), Ok(2));
        let stdin = fs::read(work.path().join("log.stdin")).unwrap();
        assert_eq!(stdin, uri_list(&paths).into_bytes());
        assert!(!pwned.exists());
    }

    #[cfg(unix)]
    #[test]
    fn wsl_converts_the_paths_and_hands_them_on_stdin() {
        use std::os::unix::fs::PermissionsExt;
        let bin = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let log = work.path().join("log");
        fake(bin.path(), "powershell.exe", &log, "exit 0");
        // A fake wslpath: `\\wsl.localhost\U` and the path with `\`.
        let wslpath = bin.path().join("wslpath");
        fs::write(
            &wslpath,
            "#!/bin/sh\n[ \"$1\" = -w ] || exit 2\nprintf '\\\\\\\\wsl.localhost\\\\U%s\\n' \"$2\" | tr / '\\\\'\n",
        )
        .unwrap();
        fs::set_permissions(&wslpath, fs::Permissions::from_mode(0o755)).unwrap();
        let paths = vec![PathBuf::from("/home/u/a b.txt"), PathBuf::from("/tmp/日本")];
        assert_eq!(
            copy_files(Way::PowerShell, &paths, &tools_in(bin.path())),
            Ok(2)
        );
        let stdin = fs::read(work.path().join("log.stdin")).unwrap();
        assert_eq!(
            String::from_utf8(stdin).unwrap(),
            "\\\\wsl.localhost\\U\\home\\u\\a b.txt\0\\\\wsl.localhost\\U\\tmp\\日本\0"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_missing_tool_says_how_to_get_it() {
        let empty = tempfile::tempdir().unwrap();
        let p = [PathBuf::from("/tmp/a")];
        let none = &tools_in(empty.path());
        let err = copy_files(Way::WlCopy, &p, none).unwrap_err();
        assert!(err.en.contains("apt install wl-clipboard"), "{}", err.en);
        let err = copy_files(Way::Xclip, &p, none).unwrap_err();
        assert!(err.en.contains("apt install xclip"), "{}", err.en);
        let err = copy_files(Way::PowerShell, &p, none).unwrap_err();
        assert!(err.en.contains("wslpath not found"), "{}", err.en);
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_tool_reports_its_error() {
        let bin = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        fake(
            bin.path(),
            "osascript",
            &work.path().join("log"),
            "echo 'execution error: \x1b[31mnope' >&2; exit 1",
        );
        let err = copy_files(
            Way::Pasteboard,
            &[PathBuf::from("/tmp/a")],
            &tools_in(bin.path()),
        )
        .unwrap_err();
        assert!(
            err.en.starts_with("osascript: execution error"),
            "{}",
            err.en
        );
        assert!(!err.en.contains('\x1b'), "{:?}", err.en);
    }

    #[cfg(unix)]
    #[test]
    fn a_stuck_tool_is_stopped_with_its_group() {
        let bin = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let pid_file = work.path().join("helper-pid");
        // The tool starts a helper of its own and hangs.
        fake(
            bin.path(),
            "osascript",
            &work.path().join("log"),
            &format!("sleep 30 & echo $! > '{}'; sleep 30", pid_file.display()),
        );
        let inv = invocation(Way::Pasteboard, &[PathBuf::from("/tmp/a")]);
        // A tool stopped before it started its helper (slow to start on a
        // loaded machine) leaves nothing to look at: run it again, until
        // one has started it.
        let mut pid = None;
        for _ in 0..10 {
            let _ = std::fs::remove_file(&pid_file);
            let started = Instant::now();
            let err = run(&inv, &tools_in(bin.path()), Duration::from_secs(1), false).unwrap_err();
            assert!(err.en.contains("did not finish"), "{}", err.en);
            assert!(started.elapsed() < Duration::from_secs(10));
            pid = std::fs::read_to_string(&pid_file)
                .ok()
                .and_then(|s| s.trim().parse::<i32>().ok());
            if pid.is_some() {
                break;
            }
        }
        let pid = pid.expect("the tool never got to start its helper");
        // SAFETY: signal 0 only checks that the process exists.
        let alive = || unsafe { libc::kill(pid, 0) == 0 };
        // The helper sleeps 30 seconds: gone well before that only if it
        // was stopped with the tool's group.
        let deadline = Instant::now() + Duration::from_secs(10);
        while alive() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!alive(), "the helper outlived the time limit");
    }

    #[cfg(unix)]
    #[test]
    fn a_clipboard_server_the_tool_leaves_is_not_killed() {
        let bin = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let marker = work.path().join("served");
        // Like wl-copy: fork a server that keeps the clipboard, and exit.
        fake(
            bin.path(),
            "wl-copy",
            &work.path().join("log"),
            &format!(
                "(sleep 1; touch '{}') >/dev/null 2>&1 &\nexit 0",
                marker.display()
            ),
        );
        let started = Instant::now();
        assert_eq!(
            copy_files(
                Way::WlCopy,
                &[PathBuf::from("/tmp/a")],
                &tools_in(bin.path())
            ),
            Ok(1)
        );
        // Not waited for.
        assert!(started.elapsed() < Duration::from_secs(1));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !marker.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(marker.exists(), "the server was killed");
    }

    /// The real osascript, on a pasteboard of its own (the user's
    /// clipboard is left alone): the files read back as file URLs.
    #[cfg(target_os = "macos")]
    #[test]
    fn osascript_puts_file_urls_on_a_pasteboard() {
        let dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let a = dir.path().join("a b 日本.txt");
        let d = dir.path().join("dir \"q\"");
        fs::write(&a, "x").unwrap();
        fs::create_dir(&d).unwrap();
        let name = format!("org.kura.test.{}", std::process::id());
        let board = format!("$.NSPasteboard.pasteboardWithName('{name}')");
        let paths = vec![a.clone(), d.clone()];
        let inv = invocation_with(Way::Pasteboard, &paths, &board);
        run(
            &inv,
            &isolated(std::env::var_os("PATH"), home.path()),
            Duration::from_secs(20),
            false,
        )
        .unwrap();
        let read = format!(
            "ObjC.import('AppKit');\n\
             const pb = {board};\n\
             const urls = pb.readObjectsForClassesOptions($([$.NSURL]), $());\n\
             const out = [];\n\
             for (let i = 0; i < urls.count; i++) out.push(urls.objectAtIndex(i).path.js);\n\
             pb.releaseGlobally;\n\
             out.join('\\n');"
        );
        let got = std::process::Command::new("osascript")
            .args(["-l", "JavaScript", "-e", &read])
            .output()
            .unwrap();
        assert!(got.status.success(), "{got:?}");
        let canon = |p: &Path| p.canonicalize().unwrap();
        let back: Vec<PathBuf> = String::from_utf8(got.stdout)
            .unwrap()
            .lines()
            .map(|l| canon(Path::new(l)))
            .collect();
        assert_eq!(back, [canon(&a), canon(&d)]);
    }

    /// The general pasteboard, by hand: `cargo test -- --ignored
    /// osascript_general`. It replaces what the clipboard holds.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "writes the user's clipboard"]
    fn osascript_general_pasteboard() {
        let dir = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let a = dir.path().join("a b.txt");
        fs::write(&a, "x").unwrap();
        assert_eq!(
            copy_files(
                Way::Pasteboard,
                std::slice::from_ref(&a),
                &isolated(std::env::var_os("PATH"), home.path())
            ),
            Ok(1)
        );
        let got = std::process::Command::new("osascript")
            .args(["-e", "POSIX path of (the clipboard as «class furl»)"])
            .output()
            .unwrap();
        let back = String::from_utf8(got.stdout).unwrap();
        assert_eq!(
            Path::new(back.trim()).canonicalize().unwrap(),
            a.canonicalize().unwrap()
        );
    }

    fn app_in(dir: &Path) -> App {
        App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            dir.to_path_buf(),
        )
        .unwrap()
    }

    #[test]
    fn the_tests_never_find_the_real_tools() {
        assert_eq!(ClipFiles::default().tools.path_var, None);
    }

    #[cfg(unix)]
    #[test]
    fn c_copies_the_marked_files_and_unmarks_them() {
        let dir = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let log = work.path().join("log");
        fake(bin.path(), "xclip", &log, "exit 0");
        for name in ["a.txt", "b c.txt", "d.txt"] {
            fs::write(dir.path().join(name), "x").unwrap();
        }
        let mut app = app_in(dir.path());
        app.background.clip_files.tools = tools_in(bin.path());
        app.background.clip_files.env = Some(ClipEnv { x11: true, ..env() });
        let a = dir.path().join("a.txt");
        let bc = dir.path().join("b c.txt");
        app.current_pane_mut().marked.insert(a.clone());
        app.current_pane_mut().marked.insert(bc.clone());
        let _ = app.apply(Command::CopyFiles);
        assert!(app.background.clip_files.running);
        app.wait_clip_files();
        let msg = app.message.take().unwrap();
        assert_eq!(msg.level, MessageLevel::Info);
        assert_eq!(msg.en, "Copied 2 file(s) to the clipboard as files");
        assert!(app.current_pane().marked.is_empty());
        let stdin = fs::read_to_string(work.path().join("log.stdin")).unwrap();
        assert_eq!(stdin, uri_list(&[a, bc]));
    }

    #[cfg(unix)]
    #[test]
    fn c_without_marks_copies_the_cursor_entry() {
        let dir = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let log = work.path().join("log");
        fake(bin.path(), "wl-copy", &log, "exit 0");
        fs::write(dir.path().join("only.txt"), "x").unwrap();
        let mut app = app_in(dir.path());
        app.background.clip_files.tools = tools_in(bin.path());
        app.background.clip_files.env = Some(ClipEnv {
            wayland: true,
            ..env()
        });
        let _ = app.apply(Command::CopyFiles);
        app.wait_clip_files();
        assert_eq!(
            app.message.take().unwrap().en,
            "Copied 1 file(s) to the clipboard as files"
        );
        let stdin = fs::read_to_string(work.path().join("log.stdin")).unwrap();
        assert_eq!(stdin, uri_list(&[dir.path().join("only.txt")]));
    }

    #[test]
    fn c_without_the_tool_keeps_the_marks_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let empty = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "x").unwrap();
        let mut app = app_in(dir.path());
        app.background.clip_files.tools = tools_in(empty.path());
        app.background.clip_files.env = Some(ClipEnv { x11: true, ..env() });
        let a = dir.path().join("a.txt");
        app.current_pane_mut().marked.insert(a.clone());
        let _ = app.apply(Command::CopyFiles);
        app.wait_clip_files();
        let msg = app.message.take().unwrap();
        assert_eq!(msg.level, MessageLevel::Error);
        assert!(msg.en.contains("apt install xclip"), "{}", msg.en);
        assert!(app.current_pane().marked.contains(&a));
    }

    #[test]
    fn c_refuses_while_one_runs_and_over_ssh() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "x").unwrap();
        let mut app = app_in(dir.path());
        app.background.clip_files.env = Some(ClipEnv {
            ssh: true,
            macos: true,
            ..env()
        });
        let _ = app.apply(Command::CopyFiles);
        assert!(!app.background.clip_files.running);
        assert_eq!(app.message.take().unwrap().en, OVER_SSH.en);

        app.background.clip_files.running = true;
        let _ = app.apply(Command::CopyFiles);
        assert_eq!(app.message.take().unwrap().en, STILL_COPYING.en);
    }

    #[test]
    fn c_refuses_too_many_names() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path());
        app.background.clip_files.env = Some(ClipEnv {
            macos: true,
            ..env()
        });
        let long = "n".repeat(200);
        for i in 0..=(MAX_PATH_BYTES / 200) {
            let p = dir.path().join(format!("{long}{i}"));
            app.current_pane_mut().marked.insert(p.clone());
            app.current_pane_mut()
                .items
                .push(crate::vfs::Entry::new(p, None, false));
        }
        let _ = app.apply(Command::CopyFiles);
        assert!(!app.background.clip_files.running);
        assert_eq!(app.message.take().unwrap().en, TOO_MANY.en);
    }
}
