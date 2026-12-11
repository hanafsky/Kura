//! `E`: rename many entries at once by editing their names in `$VISUAL` /
//! `$EDITOR`.
//!
//! The names of the marked entries (or of every listed entry when nothing
//! is marked) are written one per line into a temporary file, which the
//! event loop opens in the editor like `e` ([`crate::editor`]). The lines
//! that changed, once checked ([`plan`]), are listed for a `y` / `n`
//! answer, then renamed through the pane's [`Fs`] ([`execute`]): every
//! entry first goes to a temporary name in the same folder, then to its
//! new name, so that swaps (`a→b`, `b→a`) and cycles work, and nothing is
//! ever replaced.

use std::collections::HashSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::app::{fs_error_message, App};
use crate::i18n::{tf, tt, Text, Tr};
use crate::mode::Mode;
use crate::undo::Action;
use crate::vfs::Fs;

/// Names waiting for the editor: set by [`App::start_bulk_rename`],
/// taken by the event loop.
pub struct Request {
    /// The folder the entries are in.
    pub dir: PathBuf,
    /// The filesystem of the pane (an ssh host too).
    pub fs: Arc<dyn Fs>,
    /// The names, in the order of the lines.
    pub names: Vec<String>,
    /// The local temporary file holding them.
    pub file: PathBuf,
}

/// One rename of the plan: old name → new name, in the same folder.
pub type Rename = (String, String);

/// Why the edited names cannot be used. Nothing is renamed then.
#[derive(Debug, PartialEq, Eq)]
pub enum PlanError {
    /// The file has another number of lines than names were written.
    LineCount { expected: usize, got: usize },
    /// Line `line` (1-based) is empty.
    Empty { line: usize },
    /// Line `line` is not a name: it holds `/` or NUL, or is `.` / `..`.
    Invalid { line: usize, name: String },
    /// Two lines give the same name.
    Duplicate { name: String },
    /// The new name is taken by an entry that is not being renamed.
    Exists { name: String },
}

impl PlanError {
    pub fn message(&self) -> Text {
        match self {
            PlanError::LineCount { expected, got } => tt!(
                "Not renamed: {got} line(s) for {expected} name(s)",
                "名前を変えなかった: 名前 {expected} 件に対して {got} 行"
            ),
            PlanError::Empty { line } => tt!(
                "Not renamed: line {line} is empty",
                "名前を変えなかった: {line} 行目が空"
            ),
            PlanError::Invalid { line, name } => tt!(
                "Not renamed: line {line} is not a valid name: {name}",
                "名前を変えなかった: {line} 行目は名前に使えない: {name}"
            ),
            PlanError::Duplicate { name } => tt!(
                "Not renamed: {name} is given twice",
                "名前を変えなかった: {name} が重複している"
            ),
            PlanError::Exists { name } => tt!(
                "Not renamed: {name} already exists",
                "名前を変えなかった: {name} はすでにある"
            ),
        }
    }
}

/// Check the edited text against the `old` names (one line each, in
/// order) and return the renames of the lines that changed.
///
/// `existing` are the names of every entry in the folder (hidden and
/// masked ones too): a new name may only be one of them if that entry is
/// renamed as well. One newline at the end and `\r` before a newline are
/// allowed.
pub fn plan(old: &[String], text: &str, existing: &[String]) -> Result<Vec<Rename>, PlanError> {
    let text = text.strip_suffix('\n').unwrap_or(text);
    let lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    if lines.len() != old.len() {
        return Err(PlanError::LineCount {
            expected: old.len(),
            got: lines.len(),
        });
    }
    let mut seen = HashSet::new();
    for (i, name) in lines.iter().enumerate() {
        let line = i + 1;
        if name.is_empty() {
            return Err(PlanError::Empty { line });
        }
        if name.contains(['/', '\0']) || *name == "." || *name == ".." {
            return Err(PlanError::Invalid {
                line,
                name: name.to_string(),
            });
        }
        if !seen.insert(*name) {
            return Err(PlanError::Duplicate {
                name: name.to_string(),
            });
        }
    }
    let renamed: HashSet<&str> = old.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    for (from, to) in old.iter().zip(&lines) {
        if from == to {
            continue;
        }
        // Compared by exact name: on a case-insensitive filesystem `a`
        // → `A` is the same entry, and a clash missed here is still
        // refused by `Fs::rename`, which never replaces.
        if !renamed.contains(to) && existing.iter().any(|e| e == to) {
            return Err(PlanError::Exists {
                name: to.to_string(),
            });
        }
        out.push((from.clone(), to.to_string()));
    }
    Ok(out)
}

/// What [`execute`] did.
#[derive(Debug, Default)]
pub struct Outcome {
    /// The renames that were carried out.
    pub done: Vec<Rename>,
    /// Every move made, in order (temporary names included), for `u`.
    pub steps: Vec<(PathBuf, PathBuf)>,
    /// The rename that failed, and why.
    pub failed: Option<(Rename, String)>,
    /// Entries left under a temporary name (could not be moved back):
    /// (temporary name, old name).
    pub stranded: Vec<(String, String)>,
}

/// Prefix of the temporary names in the folder.
const TEMP_PREFIX: &str = ".kura-rename-";

/// A name in `dir` nothing has, for the `i`-th entry.
#[expect(
    clippy::expect_used,
    clippy::maybe_infinite_iter,
    reason = "numbers run out long after names that exist"
)]
fn temp_name(fs: &dyn Fs, dir: &Path, i: usize) -> String {
    let pid = std::process::id();
    (0..)
        .map(|n| match n {
            0 => format!("{TEMP_PREFIX}{pid}-{i}"),
            n => format!("{TEMP_PREFIX}{pid}-{i}-{n}"),
        })
        .find(|name| !fs.exists_no_follow(&dir.join(name)))
        .expect("an unused name")
}

/// Carry out the `renames` in `dir` on `fs`: every entry goes to a
/// temporary name first, then to its new name. On a failure the entries
/// still under a temporary name are moved back to their old names.
pub fn execute(fs: &dyn Fs, dir: &Path, renames: &[Rename]) -> Outcome {
    let mut out = Outcome::default();
    let step = |out: &mut Outcome, from: &str, to: &str| -> io::Result<()> {
        let (from, to) = (dir.join(from), dir.join(to));
        fs.rename(&from, &to)?;
        out.steps.push((from, to));
        Ok(())
    };
    // (temporary name, rename) of the entries moved aside.
    let mut aside: Vec<(String, &Rename)> = Vec::new();
    let mut failed = None;
    for (i, r) in renames.iter().enumerate() {
        let temp = temp_name(fs, dir, i);
        match step(&mut out, &r.0, &temp) {
            Ok(()) => aside.push((temp, r)),
            Err(e) => {
                failed = Some((r.clone(), fs_error_message(&e, &dir.join(&r.0))));
                break;
            }
        }
    }
    // With every entry to rename moved aside, a new name still taken is
    // another entry (one the check missed: another case or Unicode form
    // on a filesystem that ignores it, or one made meanwhile): rename
    // nothing.
    if failed.is_none() {
        if let Some((_, r)) = aside
            .iter()
            .find(|(_, r)| fs.exists_no_follow(&dir.join(&r.1)))
        {
            let e = io::Error::new(io::ErrorKind::AlreadyExists, "already exists");
            failed = Some(((*r).clone(), fs_error_message(&e, &dir.join(&r.1))));
        }
    }
    let mut left = Vec::new();
    let mut entries = aside.into_iter();
    if failed.is_none() {
        for (temp, r) in entries.by_ref() {
            match step(&mut out, &temp, &r.1) {
                Ok(()) => out.done.push(r.clone()),
                Err(e) => {
                    // `Fs::rename` names nothing taken but the new name.
                    let path = if e.kind() == io::ErrorKind::AlreadyExists {
                        dir.join(&r.1)
                    } else {
                        dir.join(&r.0)
                    };
                    failed = Some((r.clone(), fs_error_message(&e, &path)));
                    left.push((temp, r));
                    break;
                }
            }
        }
    }
    left.extend(entries);
    for (temp, r) in left {
        if step(&mut out, &temp, &r.0).is_err() {
            out.stranded.push((temp, r.0.clone()));
        }
    }
    out.failed = failed;
    out
}

/// The status line after [`execute`].
pub fn outcome_message(out: &Outcome, total: usize) -> (bool, Text) {
    let n = out.done.len();
    let Some(((from, to), why)) = &out.failed else {
        return (true, tt!("Renamed {n} item(s)", "{n} 件の名前を変更"));
    };
    const SHOWN: usize = 3;
    let mut done: Vec<String> = out
        .done
        .iter()
        .take(SHOWN)
        .map(|(a, b)| format!("{a} → {b}"))
        .collect();
    if n > SHOWN {
        done.push("…".into());
    }
    let done = done.join(", ");
    let mut text = if n == 0 {
        tt!(
            "Renamed nothing; {from} → {to} failed: {why}",
            "名前を変えなかった; {from} → {to} に失敗: {why}"
        )
    } else {
        tt!(
            "Renamed {n} of {total} ({done}); {from} → {to} failed: {why}",
            "{total} 件中 {n} 件の名前を変更 ({done}); {from} → {to} に失敗: {why}"
        )
    };
    if !out.stranded.is_empty() {
        let left = out
            .stranded
            .iter()
            .map(|(temp, old)| format!("{old} → {temp}"))
            .collect::<Vec<_>>()
            .join(", ");
        text = Text::join(
            &[
                text,
                tt!(
                    "left under a temporary name: {left}",
                    "一時名のまま: {left}"
                ),
            ],
            "; ",
        );
    }
    (false, text)
}

/// Most renames listed in the question.
const MAX_LISTED: usize = 15;

/// A name for the screen, control and writing-direction characters
/// replaced ([`crate::archive::shown`]).
fn shown(name: &str) -> String {
    crate::archive::shown(name)
}

/// The lines of the question about `renames` (without borders), at most
/// `max_lines` of them: the list is shortened so that the question and
/// the answer keys always fit. `host` is the ssh host the folder is on.
pub fn dialog_lines(renames: &[Rename], host: Option<&str>, max_lines: usize) -> Vec<String> {
    let n = renames.len();
    let header = match host.map(shown) {
        Some(host) => tf!(
            "Rename {n} item(s) on {host}?",
            "{host} の {n} 件の名前を変える?"
        ),
        None => tf!("Rename {n} item(s)?", "{n} 件の名前を変える?"),
    };
    // header + blank + list + blank + answer
    let room = max_lines.saturating_sub(4).min(MAX_LISTED);
    let mut list = Vec::new();
    if room > 0 {
        let shown_n = if n <= room { n } else { room - 1 };
        list.extend(
            renames
                .iter()
                .take(shown_n)
                .map(|(a, b)| format!("  {} → {}", shown(a), shown(b))),
        );
        if shown_n < n {
            list.push(tf!("  ... and {} more", "  ... ほか {} 件", n - shown_n));
        }
    }
    let mut lines = vec![header];
    if !list.is_empty() {
        lines.push(String::new());
        lines.extend(list);
    }
    lines.push(String::new());
    lines.push(
        Tr::new(
            "Press y to rename, any other key to cancel (y/N)",
            "y: 名前を変える  ほかのキー: やめる (y/N)",
        )
        .get()
        .to_string(),
    );
    lines
}

/// Open the names of `req` in the editor (the event loop owns the
/// terminal), then go on with [`App::finish_bulk_rename`]. When the editor
/// fails nothing is renamed.
pub fn edit<B: ratatui::backend::Backend<Error = io::Error>>(
    terminal: &mut ratatui::Terminal<B>,
    app: &mut App,
    req: Request,
) -> io::Result<()> {
    let edited = crate::editor::run(terminal, app, &req.file);
    match edited {
        Ok(true) => {
            let text = std::fs::read_to_string(&req.file);
            app.finish_bulk_rename(req, text);
            Ok(())
        }
        Ok(false) => {
            // The editor's failure is in the status line.
            let _ = std::fs::remove_file(&req.file);
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::remove_file(&req.file);
            Err(e)
        }
    }
}

/// Where the temporary file goes: a new file in the system's temporary
/// folder (local, also for a pane on an ssh host).
fn create_temp_file() -> io::Result<(PathBuf, std::fs::File)> {
    let dir = std::env::temp_dir();
    let pid = std::process::id();
    let mut last = None;
    for n in 0..100u32 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let path = dir.join(format!("kura-rename-{pid}-{nanos}-{n}.txt"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = Some(e),
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("no temporary file")))
}

impl App {
    /// `E`: write the names of the marked entries (or of every listed
    /// one) into a temporary file and queue it for the editor.
    pub(crate) fn start_bulk_rename(&mut self) {
        let pane = self.current_pane();
        let entries: Vec<&crate::vfs::Entry> = if pane.marked.is_empty() {
            pane.items.iter().collect()
        } else {
            pane.items
                .iter()
                .filter(|e| pane.marked.contains(e.path()))
                .collect()
        };
        if entries.is_empty() {
            self.notify_info(Tr::new("Nothing to rename", "名前を変えるものがない"));
            return;
        }
        let mut names = Vec::with_capacity(entries.len());
        for entry in &entries {
            let raw = entry.file_name();
            match raw.to_str() {
                Some(name) if !name.contains(['\n', '\r']) => names.push(name.to_string()),
                _ => {
                    let name = raw.to_string_lossy().escape_debug().to_string();
                    self.notify_error(tt!(
                        "Cannot rename in the editor: {name} does not fit on a line",
                        "エディタで名前を変えられない: {name} は 1 行に書けない"
                    ));
                    return;
                }
            }
        }
        let (dir, fs) = (pane.current_dir().to_path_buf(), Arc::clone(&pane.fs));
        let written = create_temp_file().and_then(|(path, mut file)| {
            let mut text = names.join("\n");
            text.push('\n');
            match file.write_all(text.as_bytes()) {
                Ok(()) => Ok(path),
                Err(e) => {
                    let _ = std::fs::remove_file(&path);
                    Err(e)
                }
            }
        });
        match written {
            Ok(file) => {
                self.pending.bulk_rename = Some(Request {
                    dir,
                    fs,
                    names,
                    file,
                });
            }
            Err(e) => self.notify_error(fs_error_message(&e, &std::env::temp_dir())),
        }
    }

    /// The editor closed: check the `edited` names and ask about the
    /// changes ([`Mode::ConfirmBulkRename`]). The temporary file is
    /// removed.
    pub(crate) fn finish_bulk_rename(&mut self, req: Request, edited: io::Result<String>) {
        let _ = std::fs::remove_file(&req.file);
        let text = match edited {
            Ok(text) => text,
            Err(e) => {
                self.notify_error(fs_error_message(&e, &req.file));
                return;
            }
        };
        let existing = match req.fs.read_dir(&req.dir) {
            Ok(entries) => entries
                .iter()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            Err(e) => {
                self.notify_error(fs_error_message(&e, &req.dir));
                return;
            }
        };
        match plan(&req.names, &text, &existing) {
            Ok(renames) if renames.is_empty() => {
                self.notify_info(Tr::new("No names changed", "名前は変わっていない"));
            }
            Ok(renames) => {
                self.mode = Mode::ConfirmBulkRename {
                    dir: req.dir,
                    fs: req.fs,
                    renames,
                }
            }
            Err(e) => self.notify_error(e.message()),
        }
    }

    /// `y` in [`Mode::ConfirmBulkRename`]: rename, refresh, report.
    pub(crate) fn confirm_bulk_rename(&mut self) {
        let Mode::ConfirmBulkRename { dir, fs, renames } =
            std::mem::replace(&mut self.mode, Mode::Filer)
        else {
            return;
        };
        let out = execute(&*fs, &dir, &renames);
        if !out.done.is_empty() {
            let n = out.done.len();
            let what = tf!("Renamed {n} item(s)", "{n} 件の名前を変更");
            let actions = out
                .steps
                .iter()
                .map(|(from, to)| Action::moved(from, to, &fs, &fs, true))
                .collect();
            // The pane the names were edited in (the active one first).
            let host = [self.current_pane(), &self.left, &self.right]
                .into_iter()
                .find(|p| p.current_dir() == dir)
                .and_then(|p| p.location.host());
            let hosts = crate::human_log::Hosts::same(host);
            self.record_done(
                crate::human_log::Op::BulkRename,
                what,
                actions,
                hosts,
                Vec::new(),
            );
        }
        // The marks name the old paths.
        for pane in [&mut self.left, &mut self.right] {
            if pane.current_dir() == dir {
                pane.marked.clear();
            }
        }
        let _ = self.refresh_panes(true, true);
        match outcome_message(&out, renames.len()) {
            (true, text) => self.notify_info(text),
            (false, text) => self.notify_error(text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Command;
    use crate::vfs::mem::MemFs;
    use crate::vfs::Location;
    use ratatui_image::picker::Picker;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(std::string::ToString::to_string).collect()
    }

    fn r(pairs: &[(&str, &str)]) -> Vec<Rename> {
        pairs
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    #[test]
    fn the_question_makes_the_host_harmless() {
        let lines = dialog_lines(&r(&[("a", "b")]), Some("h\u{1b}[2Jo\u{202e}st"), 10).concat();
        assert!(!lines.contains(['\u{1b}', '\u{202e}']), "{lines:?}");
        assert!(lines.contains("h?[2Jo?st"), "{lines:?}");
    }

    #[test]
    fn the_question_makes_the_names_harmless() {
        let lines = dialog_lines(&r(&[("a\u{1b}[2Jb\u{202e}c", "d\u{2066}e")]), None, 10).concat();
        assert!(
            !lines.contains(['\u{1b}', '\u{202e}', '\u{2066}']),
            "{lines:?}"
        );
        assert!(lines.contains("a?[2Jb?c → d?e"), "{lines:?}");
    }

    #[test]
    fn plan_keeps_only_the_changed_lines() {
        let old = s(&["a", "b", "c"]);
        assert_eq!(plan(&old, "a\nB\nc\n", &old), Ok(r(&[("b", "B")])));
        assert_eq!(plan(&old, "a\nb\nc\n", &old), Ok(vec![]));
        // No newline at the end, and CRLF, are fine.
        assert_eq!(plan(&old, "a\r\nb\r\nz", &old), Ok(r(&[("c", "z")])));
    }

    #[test]
    fn plan_allows_swaps_and_cycles() {
        let old = s(&["a", "b", "c"]);
        assert_eq!(
            plan(&old, "b\na\nc\n", &old),
            Ok(r(&[("a", "b"), ("b", "a")]))
        );
        assert_eq!(
            plan(&old, "b\nc\na\n", &old),
            Ok(r(&[("a", "b"), ("b", "c"), ("c", "a")]))
        );
    }

    #[test]
    fn plan_refuses_a_changed_number_of_lines() {
        let old = s(&["a", "b"]);
        assert_eq!(
            plan(&old, "a\n", &old),
            Err(PlanError::LineCount {
                expected: 2,
                got: 1
            })
        );
        assert_eq!(
            plan(&old, "a\nb\nc\n", &old),
            Err(PlanError::LineCount {
                expected: 2,
                got: 3
            })
        );
        // A second newline at the end is a line too.
        assert_eq!(
            plan(&old, "a\nb\n\n", &old),
            Err(PlanError::LineCount {
                expected: 2,
                got: 3
            })
        );
    }

    #[test]
    fn plan_refuses_empty_lines_and_invalid_names() {
        let old = s(&["a", "b"]);
        assert_eq!(plan(&old, "\nb\n", &old), Err(PlanError::Empty { line: 1 }));
        assert_eq!(
            plan(&old, "a\nx/y\n", &old),
            Err(PlanError::Invalid {
                line: 2,
                name: "x/y".into()
            })
        );
        for bad in [".", "..", "x\0y"] {
            assert!(matches!(
                plan(&old, &format!("{bad}\nb\n"), &old),
                Err(PlanError::Invalid { line: 1, .. })
            ));
        }
    }

    #[test]
    fn plan_refuses_duplicates() {
        let old = s(&["a", "b", "c"]);
        assert_eq!(
            plan(&old, "x\nx\nc\n", &old),
            Err(PlanError::Duplicate { name: "x".into() })
        );
        // Onto a name that stays.
        assert_eq!(
            plan(&old, "c\nb\nc\n", &old),
            Err(PlanError::Duplicate { name: "c".into() })
        );
    }

    #[test]
    fn plan_refuses_names_of_other_entries() {
        let old = s(&["a", "b"]);
        let existing = s(&["a", "b", ".hidden", "other"]);
        assert_eq!(
            plan(&old, "other\nb\n", &existing),
            Err(PlanError::Exists {
                name: "other".into()
            })
        );
        assert_eq!(
            plan(&old, "a\n.hidden\n", &existing),
            Err(PlanError::Exists {
                name: ".hidden".into()
            })
        );
        // The same name in another case is another entry here.
        assert_eq!(
            plan(&old, "OTHER\nb\n", &existing),
            Ok(r(&[("a", "OTHER")]))
        );
    }

    fn mem() -> Arc<MemFs> {
        MemFs::with(
            &["/r/dir"],
            &[("/r/a", "A"), ("/r/b", "B"), ("/r/c", "C"), ("/r/x", "X")],
        )
    }

    #[test]
    fn execute_swaps_and_cycles() {
        let fs = mem();
        let out = execute(&*fs, Path::new("/r"), &r(&[("a", "b"), ("b", "a")]));
        assert!(out.failed.is_none());
        assert_eq!(out.done.len(), 2);
        assert_eq!(fs.read("/r/a").as_deref(), Some("B"));
        assert_eq!(fs.read("/r/b").as_deref(), Some("A"));

        let out = execute(
            &*fs,
            Path::new("/r"),
            &r(&[("a", "b"), ("b", "c"), ("c", "a"), ("dir", "d")]),
        );
        assert!(out.failed.is_none());
        assert_eq!(fs.read("/r/b").as_deref(), Some("B"));
        assert_eq!(fs.read("/r/c").as_deref(), Some("A"));
        assert_eq!(fs.read("/r/a").as_deref(), Some("C"));
        assert!(fs.exists("/r/d") && !fs.exists("/r/dir"));
        // No temporary names are left.
        let names: Vec<String> = fs
            .read_dir(Path::new("/r"))
            .unwrap()
            .iter()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().all(|n| !n.starts_with(TEMP_PREFIX)),
            "{names:?}"
        );
    }

    #[test]
    fn execute_renames_nothing_onto_a_name_taken_meanwhile() {
        let fs = mem();
        // `x` is taken although the check let it through (made meanwhile,
        // or another case on a filesystem that ignores case).
        let out = execute(
            &*fs,
            Path::new("/r"),
            &r(&[("a", "y"), ("b", "x"), ("c", "z")]),
        );
        assert!(out.done.is_empty());
        let ((from, to), why) = out.failed.clone().unwrap();
        assert_eq!((from.as_str(), to.as_str()), ("b", "x"));
        assert!(out.stranded.is_empty());
        assert_eq!(fs.read("/r/x").as_deref(), Some("X"));
        assert_eq!(fs.read("/r/a").as_deref(), Some("A"));
        assert_eq!(fs.read("/r/b").as_deref(), Some("B"));
        assert_eq!(fs.read("/r/c").as_deref(), Some("C"));
        assert!(!fs.exists("/r/y"));
        let (ok, text) = outcome_message(&out, 3);
        assert!(!ok);
        assert_eq!(why, "already exists: x");
        assert_eq!(text.en, "Renamed nothing; b → x failed: already exists: x");
    }

    /// A filesystem whose renames onto `name` fail.
    struct FailOnto {
        inner: Arc<MemFs>,
        name: &'static str,
    }

    impl Fs for FailOnto {
        fn read_dir_all(&self, dir: &Path) -> io::Result<Vec<io::Result<crate::vfs::Entry>>> {
            self.inner.read_dir_all(dir)
        }
        fn metadata(&self, p: &Path) -> io::Result<crate::vfs::Metadata> {
            self.inner.metadata(p)
        }
        fn symlink_metadata(&self, p: &Path) -> io::Result<crate::vfs::Metadata> {
            self.inner.symlink_metadata(p)
        }
        fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
            self.inner.canonicalize(p)
        }
        fn read_link(&self, p: &Path) -> io::Result<PathBuf> {
            self.inner.read_link(p)
        }
        fn symlink(&self, t: &Path, l: &Path) -> io::Result<()> {
            self.inner.symlink(t, l)
        }
        fn create_dir(&self, p: &Path) -> io::Result<()> {
            self.inner.create_dir(p)
        }
        fn remove_file(&self, p: &Path) -> io::Result<()> {
            self.inner.remove_file(p)
        }
        fn remove_dir(&self, p: &Path) -> io::Result<()> {
            self.inner.remove_dir(p)
        }
        fn remove_dir_all(&self, p: &Path) -> io::Result<()> {
            self.inner.remove_dir_all(p)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            if to.file_name().is_some_and(|n| n == self.name) {
                return Err(io::Error::from(io::ErrorKind::PermissionDenied));
            }
            self.inner.rename(from, to)
        }
        fn open_read(&self, p: &Path) -> io::Result<Box<dyn io::Read + Send>> {
            self.inner.open_read(p)
        }
        fn open_write(&self, p: &Path) -> io::Result<Box<dyn io::Write + Send>> {
            self.inner.open_write(p)
        }
    }

    #[test]
    fn a_failure_midway_keeps_what_was_done_and_moves_the_rest_back() {
        let fs = FailOnto {
            inner: mem(),
            name: "B2",
        };
        let out = execute(
            &fs,
            Path::new("/r"),
            &r(&[("a", "b"), ("b", "B2"), ("c", "a")]),
        );
        assert_eq!(out.done, r(&[("a", "b")]));
        let ((from, to), why) = out.failed.clone().unwrap();
        assert_eq!((from.as_str(), to.as_str()), ("b", "B2"));
        assert!(why.ends_with(": b"), "{why}");
        // `b` could not go back (`a` took the name), `c` did.
        assert_eq!(out.stranded.len(), 1);
        let (temp, old) = &out.stranded[0];
        assert_eq!(old, "b");
        assert!(temp.starts_with(TEMP_PREFIX));
        assert_eq!(fs.inner.read("/r/b").as_deref(), Some("A"));
        assert_eq!(fs.inner.read("/r/c").as_deref(), Some("C"));
        assert_eq!(fs.inner.read(&format!("/r/{temp}")).as_deref(), Some("B"));
        let (ok, text) = outcome_message(&out, 3);
        assert!(!ok);
        assert!(
            text.en
                .starts_with("Renamed 1 of 3 (a → b); b → B2 failed: ")
                && text
                    .en
                    .ends_with(&format!("left under a temporary name: b → {temp}")),
            "{}",
            text.en
        );
    }

    #[test]
    fn execute_reports_a_filesystem_that_cannot_rename() {
        let fs = mem();
        fs.refuse_renames();
        let out = execute(&*fs, Path::new("/r"), &r(&[("a", "b"), ("b", "a")]));
        assert!(out.done.is_empty() && out.steps.is_empty());
        let (ok, text) = outcome_message(&out, 2);
        assert!(!ok);
        assert!(
            text.en.starts_with("Renamed nothing; a → b failed: "),
            "{}",
            text.en
        );
        assert_eq!(fs.read("/r/a").as_deref(), Some("A"));
    }

    #[test]
    fn outcome_message_names_stranded_entries() {
        let out = Outcome {
            done: r(&[("a", "b")]),
            failed: Some((("c".into(), "d".into()), "gone: c".into())),
            stranded: vec![(".kura-rename-1-2".into(), "c".into())],
            ..Outcome::default()
        };
        let (_, text) = outcome_message(&out, 2);
        assert_eq!(
            text.en,
            "Renamed 1 of 2 (a → b); c → d failed: gone: c; \
             left under a temporary name: c → .kura-rename-1-2"
        );
    }

    #[test]
    fn the_question_lists_the_renames_and_fits_the_screen() {
        let renames = r(&[("a", "b"), ("b", "a"), ("c\td", "e")]);
        assert_eq!(
            dialog_lines(&renames, None, 40),
            [
                "Rename 3 item(s)?",
                "",
                "  a → b",
                "  b → a",
                "  c?d → e",
                "",
                "Press y to rename, any other key to cancel (y/N)"
            ]
        );
        let lines = dialog_lines(&renames, Some("web"), 6);
        assert_eq!(lines.len(), 6);
        assert_eq!(lines[0], "Rename 3 item(s) on web?");
        assert_eq!(lines[3], "  ... and 2 more");
        // Too small for a list: the question and the keys stay.
        assert_eq!(dialog_lines(&renames, None, 3).len(), 3);
        let many: Vec<Rename> = (0..40)
            .map(|i| (format!("f{i}"), format!("g{i}")))
            .collect();
        let lines = dialog_lines(&many, None, 100);
        assert_eq!(lines.len(), MAX_LISTED + 4);
        assert_eq!(lines[MAX_LISTED + 1], "  ... and 26 more");
    }

    // ---- In the app ----

    fn app_in(dir: &Path) -> App {
        App::with_dir(Picker::halfblocks(), dir.to_path_buf()).unwrap()
    }

    fn remote_app(local: &Path, fs: &Arc<MemFs>) -> App {
        let mut app = app_in(local);
        app.left = crate::app::Pane::with_fs(
            Arc::<MemFs>::clone(fs),
            Location::Remote {
                host: "web".into(),
                path: "/r".into(),
            },
        )
        .unwrap();
        app
    }

    /// `E`, then the editor writes `edit(names written)`.
    fn edit_names(app: &mut App, edit: impl FnOnce(&str) -> String) {
        let _ = app.apply(Command::BulkRename);
        let req = app
            .pending
            .bulk_rename
            .take()
            .expect("names for the editor");
        let written = std::fs::read_to_string(&req.file).unwrap();
        assert_eq!(written, format!("{}\n", req.names.join("\n")));
        let file = req.file.clone();
        app.finish_bulk_rename(req, Ok(edit(&written)));
        assert!(!file.exists(), "the temporary file is removed");
    }

    fn message(app: &App) -> &str {
        app.message.as_ref().map_or("", |m| m.text.as_str())
    }

    fn confirm_list(app: &App) -> Vec<Rename> {
        match &app.mode {
            Mode::ConfirmBulkRename { renames, .. } => renames.clone(),
            _ => panic!("confirmation expected, got {:?}", message(app)),
        }
    }

    #[test]
    fn swaps_in_a_local_folder_after_y_and_can_be_undone() {
        let tmp = tempfile::tempdir().unwrap();
        for n in ["a", "b", "c"] {
            std::fs::write(tmp.path().join(n), n).unwrap();
        }
        let mut app = app_in(tmp.path());
        edit_names(&mut app, |t| {
            assert_eq!(t, "a\nb\nc\n");
            "b\na\nc\n".into()
        });
        assert_eq!(confirm_list(&app), r(&[("a", "b"), ("b", "a")]));
        let _ = app.apply(Command::ConfirmBulkRename);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(message(&app), "Renamed 2 item(s)");
        let read = |n: &str| std::fs::read_to_string(tmp.path().join(n)).unwrap();
        assert_eq!(
            (read("a"), read("b"), read("c")),
            ("b".into(), "a".into(), "c".into())
        );

        let _ = app.apply(Command::Undo);
        let _ = app.apply(Command::ConfirmUndo);
        assert_eq!((read("a"), read("b")), ("a".into(), "b".into()));
        assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 3);
    }

    #[test]
    fn only_the_marked_entries_are_listed() {
        let tmp = tempfile::tempdir().unwrap();
        for n in ["a", "b", "c"] {
            std::fs::write(tmp.path().join(n), n).unwrap();
        }
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::MoveDown(1));
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::MoveDown(1));
        let _ = app.apply(Command::ToggleMark);
        edit_names(&mut app, |t| {
            assert_eq!(t, "b\nc\n");
            "c\nb\n".into()
        });
        let _ = app.apply(Command::ConfirmBulkRename);
        assert!(app.left.marked.is_empty());
        let read = |n: &str| std::fs::read_to_string(tmp.path().join(n)).unwrap();
        assert_eq!(
            (read("a"), read("b"), read("c")),
            ("a".into(), "c".into(), "b".into())
        );
    }

    #[test]
    fn other_keys_cancel_and_errors_change_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        for n in ["a", "b", ".hidden"] {
            std::fs::write(tmp.path().join(n), n).unwrap();
        }
        let mut app = app_in(tmp.path());
        app.left.hiding = crate::app::Hiding::All;
        let _ = app.left.refresh();
        edit_names(&mut app, |_| "x\ny\n".into());
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(message(&app), "Rename cancelled");

        // A hidden entry that is not listed still takes its name.
        edit_names(&mut app, |_| ".hidden\nb\n".into());
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(message(&app), "Not renamed: .hidden already exists");
        edit_names(&mut app, |_| "a\n".into());
        assert_eq!(message(&app), "Not renamed: 1 line(s) for 2 name(s)");
        edit_names(&mut app, |t| t.into());
        assert_eq!(message(&app), "No names changed");
        assert!(tmp.path().join("a").exists() && tmp.path().join("b").exists());
    }

    #[test]
    fn the_editor_failing_to_save_changes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a"), "a").unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::BulkRename);
        let req = app.pending.bulk_rename.take().unwrap();
        let file = req.file.clone();
        app.finish_bulk_rename(req, Err(io::Error::from(io::ErrorKind::NotFound)));
        assert!(matches!(app.mode, Mode::Filer));
        assert!(!file.exists());
        assert!(tmp.path().join("a").exists());
    }

    #[test]
    fn an_empty_folder_has_nothing_to_rename() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::BulkRename);
        assert!(app.pending.bulk_rename.is_none());
        assert_eq!(message(&app), "Nothing to rename");
    }

    #[test]
    fn names_that_do_not_fit_on_a_line_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("two\nlines"), "").unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::BulkRename);
        assert!(app.pending.bulk_rename.is_none());
        assert!(message(&app).starts_with("Cannot rename in the editor"));
    }

    #[test]
    fn cycles_on_an_ssh_host_go_through_its_fs() {
        let local = tempfile::tempdir().unwrap();
        let fs = mem();
        let mut app = remote_app(local.path(), &fs);
        // dir, a, b, c, x
        edit_names(&mut app, |t| {
            assert_eq!(t, "dir\na\nb\nc\nx\n");
            "dir\nb\nc\na\nx\n".into()
        });
        let _ = app.apply(Command::ConfirmBulkRename);
        assert_eq!(message(&app), "Renamed 3 item(s)");
        assert_eq!(fs.read("/r/a").as_deref(), Some("C"));
        assert_eq!(fs.read("/r/b").as_deref(), Some("A"));
        assert_eq!(fs.read("/r/c").as_deref(), Some("B"));
        // The local folder was not touched.
        assert_eq!(std::fs::read_dir(local.path()).unwrap().count(), 0);

        let _ = app.apply(Command::Undo);
        let _ = app.apply(Command::ConfirmUndo);
        assert_eq!(fs.read("/r/a").as_deref(), Some("A"));
        assert_eq!(fs.read("/r/c").as_deref(), Some("C"));
    }

    #[test]
    fn a_failure_on_an_ssh_host_is_reported() {
        let local = tempfile::tempdir().unwrap();
        let fs = mem();
        let mut app = remote_app(local.path(), &fs);
        edit_names(&mut app, |_| "dir\nb\na\nc\nx\n".into());
        fs.refuse_renames();
        let _ = app.apply(Command::ConfirmBulkRename);
        assert!(message(&app).starts_with("Renamed nothing; a → b failed"));
        assert_eq!(fs.read("/r/a").as_deref(), Some("A"));
        assert!(app.undo.last().is_none());
    }

    #[test]
    fn an_ai_cannot_ask_for_it() {
        assert!(crate::keymap::ai_action("bulk_rename").is_none());
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a"), "a").unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply_from(crate::guard::Origin::Agent, Command::BulkRename);
        assert!(app.pending.bulk_rename.is_none());
    }
}
