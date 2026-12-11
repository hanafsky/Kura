//! The edits Claude Code asks about, shown as diffs in kura (#25, with
//! `[agent] claude_ide`).
//!
//! While an IDE is connected, Claude Code prints "Opened changes in kura"
//! instead of the diff it would print, and calls `openDiff` with the file
//! and its proposed contents. kura shows the change in the diff viewer and
//! **does not answer**: the user answers Yes / No in Claude Code, as
//! without an IDE. Measured by yazi-claude-ide (`dev/docs/baseline.md`,
//! "What an answer buys", Claude Code 2.1.235; `dev/docs/contract.md` J6,
//! J7): an `openDiff` left unanswered keeps Claude Code's prompt and the
//! edit happens on Yes only, and Claude Code waits as long as it takes;
//! `DIFF_ACCEPTED` / `DIFF_REJECTED` would be kura deciding for the user.
//! When kura cannot show the change (too large, not a file), it answers
//! "method not found" (-32601), which keeps the prompt too, and says so
//! loudly: Claude Code shows no diff either then (baseline.md), so the user
//! would answer without seeing the change.
//!
//! Paths denied to AI are shown too: the diff goes to the user's screen
//! only, and nothing goes back to the AI. So no AI guard is asked here, and
//! nothing on the event loop resolves the paths (a hung NFS mount would
//! hold it up); the file is read on a thread of its own.
//!
//! The diff goes when Claude Code closes it (`close_tab` after the user
//! answered, `closeAllDiffTabs`, or the connection ends). It opens by
//! itself only over the file list, so that it never takes over a dialog
//! or a viewer the user is in; one that came meanwhile opens when the user
//! is back in the file list. The proposed contents stay in memory: nothing
//! is written to the disk.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::app::App;
use crate::i18n::{tf, tt};
use crate::mode::Mode;

/// The largest file (as it is now) compared.
pub const MAX_DIFF_BYTES: u64 = 1 << 20;
/// The most lines either side may have.
pub const MAX_DIFF_LINES: usize = 20_000;
/// The most lines of the diff shown; the rest is cut.
pub const MAX_SHOWN_LINES: usize = 5_000;
/// Diffs kept at once; a new one past this drops the oldest (whose
/// `close_tab` never came), never the one about to be answered.
pub const MAX_DIFFS: usize = 8;
/// Diffs being made at once. A file on a hung NFS, FUSE or autofs mount
/// can hold its thread in `open` or `read` for good (`O_NONBLOCK` does not
/// help there); past this, new ones are not started.
pub const MAX_RUNNING: usize = 4;
/// How long the diff may take before it is approximated.
const DIFF_TIMEOUT: Duration = Duration::from_secs(2);

/// An `openDiff` call from the connection `conn`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub conn: u64,
    /// The JSON-RPC id, to answer if kura cannot show it.
    pub id: Value,
    /// The file as it is (`old_file_path`; it may not exist yet).
    pub old_path: String,
    /// Where the contents go (`new_file_path`, the same file as a rule).
    pub new_path: String,
    /// The proposed contents (`new_file_contents`).
    pub contents: String,
    /// What Claude Code calls the diff (`tab_name`), named again by
    /// `close_tab`.
    pub tab: String,
}

impl Request {
    /// The `openDiff` call in `msg` from `conn`; None for anything else or
    /// a call without the arguments needed (answered -32601).
    pub fn parse(conn: u64, msg: &Value) -> Option<Request> {
        if msg.get("method").and_then(Value::as_str) != Some("tools/call")
            || msg.pointer("/params/name").and_then(Value::as_str) != Some("openDiff")
        {
            return None;
        }
        let id = msg.get("id").filter(|id| !id.is_null())?.clone();
        let arg = |k: &str| {
            msg.pointer(&format!("/params/arguments/{k}"))
                .and_then(Value::as_str)
                .map(str::to_string)
        };
        let old_path = arg("old_file_path")?;
        Some(Request {
            conn,
            id,
            new_path: arg("new_file_path").unwrap_or_else(|| old_path.clone()),
            old_path,
            contents: arg("new_file_contents")?,
            tab: arg("tab_name")?,
        })
    }
}

/// Why a change is not shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// Larger than [`MAX_DIFF_BYTES`] or [`MAX_DIFF_LINES`].
    TooLarge,
    /// The path is not a regular file, or cannot be read.
    NotAFile,
    /// The path is not absolute.
    Relative,
    /// [`MAX_RUNNING`] diffs are being made (perhaps held by a hung mount).
    Busy,
    /// Something went wrong making it.
    Failed,
}

impl Problem {
    fn text(self) -> crate::i18n::Text {
        match self {
            Problem::TooLarge => tt!("too large", "大きすぎる"),
            Problem::NotAFile => tt!("not a file kura can read", "kura が読めるファイルではない"),
            Problem::Relative => tt!("not an absolute path", "絶対パスではない"),
            Problem::Busy => tt!("busy", "混み合っている"),
            Problem::Failed => tt!("internal error", "内部のエラー"),
        }
    }
}

/// The file at `path` as it is now; None when it does not exist yet (a new
/// file). Opened without waiting (a FIFO put there must not hold the
/// thread), then checked on the open file to be a regular one.
pub fn read_old(path: &Path) -> Result<Option<String>, Problem> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
    let file = match options.open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Problem::NotAFile),
    };
    let meta = file.metadata().map_err(|_e| Problem::NotAFile)?;
    if !meta.is_file() {
        return Err(Problem::NotAFile);
    }
    if meta.len() > MAX_DIFF_BYTES {
        return Err(Problem::TooLarge);
    }
    let mut bytes = Vec::new();
    // Not more than the limit, should the file grow meanwhile.
    std::io::Read::read_to_end(
        &mut std::io::Read::take(file, MAX_DIFF_BYTES + 1),
        &mut bytes,
    )
    .map_err(|_e| Problem::NotAFile)?;
    if bytes.len() as u64 > MAX_DIFF_BYTES {
        return Err(Problem::TooLarge);
    }
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// What changed in the line endings only, when nothing else did.
fn line_endings_only(old: &str, new: &str) -> Option<&'static str> {
    if old == new || old.replace("\r\n", "\n") != new.replace("\r\n", "\n") {
        return None;
    }
    Some(match (old.contains("\r\n"), new.contains("\r\n")) {
        (true, false) => "CRLF → LF",
        (false, true) => "LF → CRLF",
        _ => "CRLF / LF",
    })
}

/// A diff made to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub text: String,
    /// Cut after [`MAX_SHOWN_LINES`].
    pub cut: bool,
}

/// A line of the diff as shown: tabs as spaces, control and writing
/// direction characters made harmless.
fn sanitize(line: &str) -> String {
    crate::archive::shown(&line.replace('\t', "    "))
}

/// The unified diff from `old` (None: a new file) to `new`, as the diff
/// viewer shows it: a `diff` line and `---` / `+++` naming the files, then
/// the hunks, cut after [`MAX_SHOWN_LINES`]. A change of the line endings
/// only is said first.
pub fn diff_text(
    old_name: &str,
    new_name: &str,
    old: Option<&str>,
    new: &str,
) -> Result<Shown, Problem> {
    let old_text = old.unwrap_or("");
    if new.len() as u64 > MAX_DIFF_BYTES
        || old_text.lines().count() > MAX_DIFF_LINES
        || new.lines().count() > MAX_DIFF_LINES
    {
        return Err(Problem::TooLarge);
    }
    let diff = similar::TextDiff::configure()
        .timeout(DIFF_TIMEOUT)
        .diff_lines(old_text, new);
    let mut lines = vec!["diff (Claude Code)".to_string()];
    if let Some(change) = line_endings_only(old_text, new) {
        lines.push(tf!(
            "(only the line endings change: {})",
            "（改行コードだけが変わる: {}）",
            change
        ));
    }
    lines.extend([
        format!(
            "--- {}",
            old.map_or_else(|| "/dev/null".to_string(), |_| sanitize(old_name))
        ),
        format!("+++ {}", sanitize(new_name)),
    ]);
    let mut more = 0usize;
    let mut hunks = 0usize;
    for hunk in diff.unified_diff().context_radius(3).iter_hunks() {
        hunks += 1;
        for line in hunk.to_string().lines() {
            if lines.len() < MAX_SHOWN_LINES {
                lines.push(sanitize(line));
            } else {
                more = more.saturating_add(1);
            }
        }
    }
    if hunks == 0 {
        lines.push(tf!("(no changes)", "（変更なし）"));
    }
    if more > 0 {
        lines.push(tf!("… {} more line(s)", "… ほかに {} 行", more));
    }
    let mut text = lines.join("\n");
    text.push('\n');
    Ok(Shown {
        text,
        cut: more > 0,
    })
}

/// A diff from Claude Code, made or being made.
struct Proposed {
    conn: u64,
    tab: String,
    id: Value,
    /// The file changed, for the status line.
    path: String,
    title: String,
    /// The diff, once made.
    text: Option<String>,
    /// It was opened once (it does not open by itself again).
    seen: bool,
}

/// What a diff being made comes back as: the connection, the tab, and
/// the diff or why there is none.
type Made = (u64, String, Result<Shown, Problem>);

/// The diffs from Claude Code ([`crate::claude_ide::Ide::diffs`]).
pub struct Diffs {
    list: Vec<Proposed>,
    /// The one in the viewer.
    showing: Option<(u64, String)>,
    tx: Sender<Made>,
    rx: Receiver<Made>,
    /// Threads making a diff now.
    running: Arc<AtomicUsize>,
    /// How the file as it is is read ([`read_old`]; tests put in one that
    /// hangs until told).
    pub(crate) read: Reader,
}

/// Reads the file as it is, on a `claude-diff` thread.
pub(crate) type Reader = Arc<dyn Fn(&Path) -> Result<Option<String>, Problem> + Send + Sync>;

impl Default for Diffs {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Diffs {
            list: Vec::new(),
            showing: None,
            tx,
            rx,
            running: Arc::new(AtomicUsize::new(0)),
            read: Arc::new(read_old),
        }
    }
}

/// One running `claude-diff` thread, counted while it lives: dropped when
/// the thread ends, panics, or is never started.
struct Running(Arc<AtomicUsize>);

impl Running {
    fn new(count: &Arc<AtomicUsize>) -> Running {
        count.fetch_add(1, Ordering::SeqCst);
        Running(Arc::clone(count))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Diffs {
    /// Threads making a diff now.
    #[cfg(test)]
    pub fn running(&self) -> usize {
        self.running.load(Ordering::SeqCst)
    }

    /// The tabs kept, oldest first.
    #[cfg(test)]
    pub fn tabs(&self) -> Vec<String> {
        self.list.iter().map(|p| p.tab.clone()).collect()
    }
}

/// The name of `path` for the status line.
fn short(path: &str) -> String {
    let name = Path::new(path)
        .file_name()
        .map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
    crate::archive::shown(&name)
}

impl App {
    /// `openDiff`: make the diff in the background, or answer -32601 when
    /// kura cannot show it. Looks at nothing on the disk here.
    pub(crate) fn claude_diff_requested(&mut self, req: Request) {
        let name = short(&req.new_path);
        let relative = |p: &str| !Path::new(p).is_absolute();
        let problem = if relative(&req.old_path) || relative(&req.new_path) {
            Some(Problem::Relative)
        } else if req.contents.len() as u64 > MAX_DIFF_BYTES {
            Some(Problem::TooLarge)
        } else if self
            .agent
            .claude_ide
            .as_ref()
            .is_some_and(|ide| ide.diffs.running.load(Ordering::SeqCst) >= MAX_RUNNING)
        {
            Some(Problem::Busy)
        } else {
            None
        };
        let Some(ide) = self.agent.claude_ide.as_mut() else {
            return;
        };
        if let Some(problem) = problem {
            ide.reply(req.conn, &crate::claude_ide::not_found(&req.id, "openDiff"));
            self.say_not_shown(&name, problem);
            return;
        }
        let title = tf!(
            "Claude Code's change to {} — answer Yes/No in Claude Code",
            "Claude Code による {} の変更 — Claude Code で Yes/No を答える",
            crate::archive::shown(&req.new_path)
        );
        // The oldest goes (left unanswered: Claude Code keeps its prompt).
        while ide.diffs.list.len() >= MAX_DIFFS {
            let old = ide.diffs.list.remove(0);
            if ide.diffs.showing.as_ref() == Some(&(old.conn, old.tab.clone())) {
                ide.diffs.showing = None;
                if matches!(self.mode, Mode::Viewer { diff: true, .. }) {
                    self.mode = Mode::Filer;
                }
            }
        }
        ide.diffs.list.push(Proposed {
            conn: req.conn,
            tab: req.tab.clone(),
            id: req.id.clone(),
            path: req.new_path.clone(),
            title,
            text: None,
            seen: false,
        });
        let tx = ide.diffs.tx.clone();
        let (conn, tab) = (req.conn, req.tab.clone());
        let fail_tx = tx.clone();
        let running = Running::new(&ide.diffs.running);
        let read = Arc::clone(&ide.diffs.read);
        let spawned = std::thread::Builder::new()
            .name("claude-diff".into())
            .spawn(move || {
                let _running = running;
                // The reader keeps no state that a panic could leave half
                // changed; the result is thrown away then.
                let made = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let old = read(&PathBuf::from(&req.old_path))?;
                    diff_text(&req.old_path, &req.new_path, old.as_deref(), &req.contents)
                }))
                .unwrap_or(Err(Problem::Failed));
                let _ = tx.send((req.conn, req.tab, made));
            });
        if spawned.is_err() {
            let _ = fail_tx.send((conn, tab, Err(Problem::Failed)));
        }
        if matches!(self.mode, Mode::Filer) {
            self.notify_info(tt!(
                "Claude Code asks about a change to {name}: answer Yes/No in Claude Code",
                "Claude Code が {name} の変更を尋ねている: Claude Code で Yes/No を答える"
            ));
        } else {
            self.notify_info(tt!(
                "Claude Code asks about a change to {name}: its diff opens back in the file list",
                "Claude Code が {name} の変更を尋ねている: 差分はファイル一覧に戻ると開く"
            ));
        }
    }

    /// Said loudly: Claude Code shows no diff either.
    fn say_not_shown(&mut self, name: &str, problem: Problem) {
        let why = problem.text();
        let (en, ja) = (why.en, why.ja);
        self.notify_error(tt!(
            "Cannot show the diff of {name} ({en}); Claude Code shows none either: answer No if unsure",
            "{name} の差分を出せない（{ja}）。Claude Code にも差分は出ない。確かでなければ No を"
        ));
    }

    /// Claude Code closed the diff `tab` of `conn` (every diff of `conn`
    /// when None): the user answered there.
    pub(crate) fn close_claude_diffs(&mut self, conn: u64, tab: Option<&str>) {
        let Some(ide) = self.agent.claude_ide.as_mut() else {
            return;
        };
        let gone = |c: u64, t: &str| c == conn && tab.is_none_or(|tab| tab == t);
        ide.diffs.list.retain(|p| !gone(p.conn, &p.tab));
        if let Some((c, t)) = &ide.diffs.showing {
            if gone(*c, t) {
                ide.diffs.showing = None;
                if matches!(self.mode, Mode::Viewer { diff: true, .. }) {
                    self.mode = Mode::Filer;
                }
            }
        }
    }

    /// Take the diffs made, and open one that waits when the file list is
    /// shown. Whether the screen changed.
    pub(crate) fn poll_claude_diffs(&mut self) -> bool {
        let Some(ide) = self.agent.claude_ide.as_mut() else {
            return false;
        };
        let mut changed = false;
        let mut not_shown = Vec::new();
        while let Ok((conn, tab, made)) = ide.diffs.rx.try_recv() {
            let Some(i) = ide
                .diffs
                .list
                .iter()
                .position(|p| p.conn == conn && p.tab == tab && p.text.is_none())
            else {
                continue;
            };
            match made {
                Ok(shown) => {
                    let p = &mut ide.diffs.list[i];
                    if shown.cut {
                        p.title.push_str(&tf!(
                            " (first {} lines only)",
                            "（先頭の {} 行だけ）",
                            MAX_SHOWN_LINES
                        ));
                    }
                    p.text = Some(shown.text);
                }
                Err(problem) => {
                    let p = ide.diffs.list.remove(i);
                    ide.reply(conn, &crate::claude_ide::not_found(&p.id, "openDiff"));
                    not_shown.push((short(&p.path), problem));
                }
            }
            changed = true;
        }
        // The user closed the viewer.
        if ide.diffs.showing.is_some() && !matches!(self.mode, Mode::Viewer { diff: true, .. }) {
            ide.diffs.showing = None;
        }
        let next = (ide.diffs.showing.is_none() && matches!(self.mode, Mode::Filer))
            .then(|| {
                ide.diffs
                    .list
                    .iter_mut()
                    .find(|p| !p.seen && p.text.is_some())
            })
            .flatten();
        if let Some(p) = next {
            p.seen = true;
            let doc = crate::text_view::TextDoc::diff(
                p.title.clone(),
                p.text.as_deref().unwrap_or_default(),
            );
            ide.diffs.showing = Some((p.conn, p.tab.clone()));
            self.mode = Mode::Viewer {
                doc,
                offset: 0,
                at_end: false,
                diff: true,
            };
            changed = true;
        }
        for (name, problem) in not_shown {
            self.say_not_shown(&name, problem);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn open_diff(args: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
               "params": {"name": "openDiff", "arguments": args}})
    }

    #[test]
    fn open_diff_calls_are_read_with_their_arguments() {
        let msg = open_diff(json!({"old_file_path": "/p/a", "new_file_path": "/p/a",
            "new_file_contents": "x\n", "tab_name": "t"}));
        let req = Request::parse(5, &msg).unwrap();
        assert_eq!(req.conn, 5);
        assert_eq!(req.id, json!(3));
        assert_eq!(req.contents, "x\n");
        assert_eq!(req.tab, "t");
        // Missing contents or tab: not one to show (answered -32601).
        assert_eq!(
            Request::parse(
                5,
                &open_diff(json!({"old_file_path": "/p/a", "tab_name": "t"}))
            ),
            None
        );
        let other = json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
                           "params": {"name": "close_tab", "arguments": {}}});
        assert_eq!(Request::parse(5, &other), None);
    }

    #[test]
    fn the_diff_shows_added_and_removed_lines() {
        let text = diff_text(
            "/p/a.rs",
            "/p/a.rs",
            Some("one\ntwo\nthree\n"),
            "one\n2\nthree\n",
        )
        .unwrap()
        .text;
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[1], "--- /p/a.rs");
        assert_eq!(lines[2], "+++ /p/a.rs");
        assert!(lines.contains(&"-two"));
        assert!(lines.contains(&"+2"));
        assert!(lines.iter().any(|l| l.starts_with("@@")));
    }

    #[test]
    fn a_new_file_is_all_added() {
        let text = diff_text("/p/n", "/p/n", None, "a\nb\n").unwrap().text;
        assert!(text.contains("--- /dev/null"));
        assert!(text.contains("+a\n+b\n"));
        assert!(!text
            .lines()
            .any(|l| l.starts_with('-') && l != "--- /dev/null"));
    }

    #[test]
    fn what_is_shown_is_made_harmless() {
        let text = diff_text(
            "/p/a\u{1b}]x",
            "/p/a\u{202e}",
            Some(""),
            "\u{1b}[31mred\t1\n",
        )
        .unwrap()
        .text;
        assert!(!text.contains('\u{1b}'));
        assert!(!text.contains('\u{202e}'));
        assert!(!text.contains('\t'));
        assert!(text.contains("+?[31mred    1"));
    }

    #[test]
    fn large_diffs_are_refused_or_cut() {
        let many = "x\n".repeat(MAX_DIFF_LINES + 1);
        assert_eq!(diff_text("/a", "/a", None, &many), Err(Problem::TooLarge));
        assert_eq!(
            diff_text("/a", "/a", Some(&many), ""),
            Err(Problem::TooLarge)
        );
        let lines: String = (0..MAX_SHOWN_LINES + 10)
            .map(|i| format!("{i}\n"))
            .collect();
        let made = diff_text("/a", "/a", None, &lines).unwrap();
        assert!(made.cut);
        assert!(!diff_text("/a", "/a", None, "x\n").unwrap().cut);
        let shown: Vec<&str> = made.text.lines().collect();
        assert_eq!(shown.len(), MAX_SHOWN_LINES + 1);
        assert!(shown.last().unwrap().contains("more line"));
    }

    #[test]
    fn a_change_of_the_line_endings_only_is_said() {
        let text = diff_text("/a", "/a", Some("a\r\nb\r\n"), "a\nb\n")
            .unwrap()
            .text;
        assert_eq!(
            text.lines().nth(1),
            Some("(only the line endings change: CRLF → LF)")
        );
        let text = diff_text("/a", "/a", Some("a\n"), "a\r\n").unwrap().text;
        assert!(text.contains("LF → CRLF"));
        // Other changes: not said.
        let text = diff_text("/a", "/a", Some("a\r\n"), "b\n").unwrap().text;
        assert!(!text.contains("line endings"));
        let text = diff_text("/a", "/a", Some("a\n"), "a\n").unwrap().text;
        assert!(!text.contains("line endings"));
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_in_place_of_the_file_does_not_hold_the_reader() {
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("f");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        // SAFETY: mkfifo(3) with a NUL-terminated path.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(read_old(&fifo));
        });
        let got = rx.recv_timeout(Duration::from_secs(3));
        assert_eq!(got, Ok(Err(Problem::NotAFile)));
    }

    #[test]
    fn the_file_as_it_is_is_read_within_limits() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("a");
        assert_eq!(read_old(&p), Ok(None));
        std::fs::write(&p, "hi").unwrap();
        assert_eq!(read_old(&p), Ok(Some("hi".into())));
        assert_eq!(read_old(tmp.path()), Err(Problem::NotAFile));
        let big = vec![b'x'; usize::try_from(MAX_DIFF_BYTES).unwrap() + 1];
        std::fs::write(&p, big).unwrap();
        assert_eq!(read_old(&p), Err(Problem::TooLarge));
    }
}
