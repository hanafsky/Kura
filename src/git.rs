//! Git status for the directory shown in a pane.
//!
//! `git status --porcelain=v2 --branch -z` is run once when a pane loads a
//! directory and the result is cached in the pane. Parsing and path lookup
//! are pure functions so they can be tested without git or a terminal.
//!
//! git gets [`STATUS_LIMIT`] in all (a huge repository, a stuck network
//! disk) and runs in a process group of its own, killed as a whole when
//! the time is up or the read is cancelled (#264). The status is then
//! unknown: `None`, as outside a repository, and the folder is listed
//! without it (and without the branch). A git that ends by itself leaves
//! its group alone: `git status` may start `git fsmonitor--daemon` there
//! (`core.fsmonitor`), which is meant to outlive it.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    io::Read,
    path::Path,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};

/// How long the git commands of [`read_status`] may take in all.
pub const STATUS_LIMIT: Duration = Duration::from_secs(5);

/// How long the output of a git that ended is waited for at least.
const OUTPUT_GRACE: Duration = Duration::from_millis(200);

/// Status of one entry, as shown in front of its name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileStatus {
    Modified,
    Added,
    Deleted,
    Renamed,
    Conflicted,
    Untracked,
    Ignored,
    /// A directory that contains changed (non-ignored) entries.
    DirtyDir,
}

impl FileStatus {
    pub fn symbol(self) -> char {
        match self {
            FileStatus::Modified => 'M',
            FileStatus::Added => 'A',
            FileStatus::Deleted => 'D',
            FileStatus::Renamed => 'R',
            FileStatus::Conflicted => 'U',
            FileStatus::Untracked => '?',
            FileStatus::Ignored => '!',
            FileStatus::DirtyDir => '+',
        }
    }

    /// Ordering used when the same path appears in several records
    /// (e.g. `D.` and `?` after `git rm --cached`): a tracked change wins.
    fn rank(self) -> u8 {
        match self {
            FileStatus::Conflicted => 6,
            FileStatus::Deleted => 5,
            FileStatus::Renamed => 4,
            FileStatus::Added => 3,
            FileStatus::Modified => 2,
            FileStatus::Untracked => 1,
            FileStatus::Ignored | FileStatus::DirtyDir => 0,
        }
    }

    /// Whether the entry counts as a change (for `+` and the changed-only filter).
    pub fn is_change(self) -> bool {
        self != FileStatus::Ignored
    }
}

/// Parsed `git status` output for one directory.
#[derive(Debug, Default, PartialEq)]
pub struct GitStatus {
    /// Branch name, or `None` for a detached HEAD.
    pub branch: Option<String>,
    /// Path of the shown directory relative to the repository root, with a
    /// trailing `/` (empty at the root), from `git rev-parse --show-prefix`.
    prefix: String,
    /// Status by repository-relative path (directories without trailing `/`).
    entries: HashMap<String, FileStatus>,
    /// Every directory that contains a changed (non-ignored) entry.
    dirty_dirs: HashSet<String>,
}

/// Map a porcelain v2 `XY` field to a status.
fn status_from_xy(xy: &str) -> FileStatus {
    let has = |c: char| xy.contains(c);
    if has('D') {
        FileStatus::Deleted
    } else if has('A') {
        FileStatus::Added
    } else if has('R') || has('C') {
        FileStatus::Renamed
    } else {
        FileStatus::Modified
    }
}

/// Parse `git status --porcelain=v2 --branch -z` output. `prefix` is the
/// output of `git rev-parse --show-prefix` for the shown directory.
pub fn parse_status(output: &[u8], prefix: &str) -> GitStatus {
    let text = String::from_utf8_lossy(output);
    let mut status = GitStatus {
        prefix: prefix.trim_end_matches(['\n', '\r']).to_string(),
        ..GitStatus::default()
    };
    let mut records = text.split('\0');
    while let Some(record) = records.next() {
        let (kind, path) = match record.as_bytes().first() {
            Some(b'#') => {
                if let Some(head) = record.strip_prefix("# branch.head ") {
                    if head != "(detached)" {
                        status.branch = Some(head.to_string());
                    }
                }
                continue;
            }
            Some(b'1') => match record.splitn(9, ' ').collect::<Vec<_>>()[..] {
                [_, xy, .., path] => (status_from_xy(xy), path),
                _ => continue,
            },
            Some(b'2') => {
                // The original path follows as a separate NUL-terminated token.
                records.next();
                match record.splitn(10, ' ').collect::<Vec<_>>()[..] {
                    [_, xy, .., path] => (
                        if xy.contains('R') || xy.contains('C') {
                            FileStatus::Renamed
                        } else {
                            status_from_xy(xy)
                        },
                        path,
                    ),
                    _ => continue,
                }
            }
            Some(b'u') => match record.splitn(11, ' ').collect::<Vec<_>>()[..] {
                [.., path] => (FileStatus::Conflicted, path),
                _ => continue,
            },
            Some(b'?') => (FileStatus::Untracked, &record[2.min(record.len())..]),
            Some(b'!') => (FileStatus::Ignored, &record[2.min(record.len())..]),
            _ => continue,
        };
        let path = path.trim_end_matches('/');
        if path.is_empty() {
            continue;
        }
        status.insert(path, kind);
    }
    status
}

impl GitStatus {
    fn insert(&mut self, path: &str, kind: FileStatus) {
        let slot = self.entries.entry(path.to_string()).or_insert(kind);
        if kind.rank() > slot.rank() {
            *slot = kind;
        }
        if kind.is_change() {
            let mut dir = path;
            while let Some(idx) = dir.rfind('/') {
                dir = &dir[..idx];
                if !self.dirty_dirs.insert(dir.to_string()) {
                    break;
                }
            }
        }
    }

    /// Whether the shown directory itself is ignored (or inside an ignored
    /// directory), e.g. `target/`. Everything listed there is ignored too.
    pub fn in_ignored_dir(&self) -> bool {
        let mut dir = self.prefix.trim_end_matches('/');
        while !dir.is_empty() {
            if self.entries.get(dir) == Some(&FileStatus::Ignored) {
                return true;
            }
            dir = dir.rfind('/').map_or("", |idx| &dir[..idx]);
        }
        false
    }

    /// Status of the entry `name` in the shown directory.
    pub fn lookup(&self, name: &str, is_dir: bool) -> Option<FileStatus> {
        let path = format!("{}{}", self.prefix, name);
        if let Some(&s) = self.entries.get(&path) {
            return Some(s);
        }
        // Inside an untracked or ignored directory, git reports only the
        // directory itself; its contents share that status.
        let mut dir = path.as_str();
        while let Some(idx) = dir.rfind('/') {
            dir = &dir[..idx];
            if let Some(&s) = self.entries.get(dir) {
                if matches!(s, FileStatus::Untracked | FileStatus::Ignored) {
                    return Some(s);
                }
            }
        }
        if is_dir && self.dirty_dirs.contains(&path) {
            return Some(FileStatus::DirtyDir);
        }
        None
    }
}

/// Run `git` (the program `git`) in `dir` until `deadline` (or until
/// `cancelled`); its stdout, or `None` on any failure. It runs in a
/// process group of its own, registered with [`crate::cleanup`] while it
/// runs, and killed as a whole only when it is stopped: what it leaves
/// running once it ends by itself (an fsmonitor daemon) is left alone.
fn run_git(
    git: &OsStr,
    dir: &Path,
    args: &[&str],
    deadline: Instant,
    cancelled: &dyn Fn() -> bool,
) -> Option<Vec<u8>> {
    if cancelled() || Instant::now() >= deadline {
        return None;
    }
    let mut cmd = Command::new(git);
    // Don't take index.lock: other tools may be committing concurrently.
    cmd.arg("--no-optional-locks")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0)
    };
    let mut child = cmd.spawn().ok()?;
    let pgid = i32::try_from(child.id()).unwrap_or(0);
    // Killed as a whole, before it is reaped (its group id cannot be
    // taken by another group meanwhile); unregistered once reaped, so
    // that kura ending never kills a group of that id again.
    let stop = |child: &mut Child, registered: Option<crate::cleanup::Registered>| {
        crate::cleanup::kill_group(pgid);
        let _ = child.kill();
        let _ = child.wait();
        drop(registered);
        None
    };
    let registered = if cfg!(unix) {
        // None: kura is ending, and the group is killed already.
        let Some(r) = crate::cleanup::register(pgid, dir) else {
            return stop(&mut child, None);
        };
        Some(r)
    } else {
        None
    };
    // Read on a thread, so that a full pipe never blocks git.
    let stdout = child.stdout.take();
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::Builder::new()
        .name("kura-git-out".into())
        .spawn(move || {
            let buf = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut buf = Vec::new();
                if let Some(mut pipe) = stdout {
                    let _ = pipe.read_to_end(&mut buf);
                }
                buf
            }))
            .unwrap_or_default();
            let _ = tx.send(buf);
        });
    if reader.is_err() {
        return stop(&mut child, registered);
    }
    loop {
        match child.try_wait() {
            // Reaped: what it left in its group (an fsmonitor daemon) is
            // not kura's to kill.
            Ok(Some(status)) => {
                drop(registered);
                if !status.success() {
                    return None;
                }
                break;
            }
            Ok(None) if cancelled() || Instant::now() >= deadline => {
                return stop(&mut child, registered)
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => return stop(&mut child, registered),
        }
    }
    // Something it left running may hold the pipe: not waited for long
    // past the deadline, but long enough for the output of a git that
    // ended just before it.
    let left = deadline.saturating_duration_since(Instant::now());
    rx.recv_timeout(left.max(OUTPUT_GRACE)).ok()
}

/// Read the git status of `dir`. Returns `None` outside a work tree, when
/// git is not available, or when it takes longer than [`STATUS_LIMIT`].
pub fn read_status(dir: &Path) -> Option<GitStatus> {
    read_status_until(dir, &|| false)
}

/// [`read_status`] that stops git (and gives `None`) once `cancelled`
/// turns true.
pub fn read_status_until(dir: &Path, cancelled: &dyn Fn() -> bool) -> Option<GitStatus> {
    read_status_with(OsStr::new("git"), dir, STATUS_LIMIT, cancelled)
}

/// [`read_status_until`] running the program `git` with the time `limit`
/// for all its commands.
pub fn read_status_with(
    git: &OsStr,
    dir: &Path,
    limit: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Option<GitStatus> {
    let deadline = Instant::now().checked_add(limit)?;
    let prefix = run_git(
        git,
        dir,
        &["rev-parse", "--show-prefix"],
        deadline,
        cancelled,
    )?;
    let output = run_git(
        git,
        dir,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--ignored",
            "--",
            ".",
        ],
        deadline,
        cancelled,
    )?;
    Some(parse_status(&output, &String::from_utf8_lossy(&prefix)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real output (NULs shown as `|`) from a repo where `a` is modified,
    /// `b` was renamed to `b2`, `sub/c` was removed from the index
    /// (`git rm --cached`) leaving `sub/` untracked, `un/` is untracked and
    /// `target/` is ignored.
    const ROOT: &str = "# branch.oid a12521d8dbb2b92a049f52b2653e774b599039a3|# branch.head main|1 .M N... 100644 100644 100644 78981922613b2afb6025042ff6bd878ac1994e85 78981922613b2afb6025042ff6bd878ac1994e85 a|2 R. N... 100644 100644 100644 61780798228d17af2d34fce4cfbdf35556832472 61780798228d17af2d34fce4cfbdf35556832472 R100 b2|b|1 D. N... 100644 000000 000000 f2ad6c76f0115a6ba5b00456a849810e7ec0af20 0000000000000000000000000000000000000000 sub/c|? sub/|? un/|! target/|";

    fn parse(sample: &str, prefix: &str) -> GitStatus {
        parse_status(sample.replace('|', "\0").as_bytes(), prefix)
    }

    #[test]
    fn parses_branch_and_records() {
        let st = parse(ROOT, "\n");
        assert_eq!(st.branch.as_deref(), Some("main"));
        assert_eq!(st.lookup("a", false), Some(FileStatus::Modified));
        assert_eq!(st.lookup("b2", false), Some(FileStatus::Renamed));
        // The original path of a rename is not a record of its own.
        assert_eq!(st.lookup("b", false), None);
        assert_eq!(st.lookup("un", true), Some(FileStatus::Untracked));
        assert_eq!(st.lookup("target", true), Some(FileStatus::Ignored));
        assert_eq!(st.lookup(".gitignore", false), None);
    }

    #[test]
    fn record_after_rename_is_parsed() {
        let sample = "2 R. N... 100644 100644 100644 aa bb R100 new name|old name|1 A. N... 000000 100644 100644 00 cc added file|";
        let st = parse(sample, "");
        assert_eq!(st.lookup("new name", false), Some(FileStatus::Renamed));
        assert_eq!(st.lookup("added file", false), Some(FileStatus::Added));
        assert_eq!(st.lookup("old name", false), None);
    }

    #[test]
    fn tracked_change_wins_over_untracked() {
        let st = parse("? x|1 D. N... 100644 000000 000000 aa 00 x|", "");
        assert_eq!(st.lookup("x", false), Some(FileStatus::Deleted));
    }

    #[test]
    fn detached_head_and_conflict() {
        let sample = "# branch.oid abc|# branch.head (detached)|u UU N... 100644 100644 100644 100644 a b c both.txt|";
        let st = parse(sample, "");
        assert_eq!(st.branch, None);
        assert_eq!(st.lookup("both.txt", false), Some(FileStatus::Conflicted));
    }

    #[test]
    fn directory_with_changes_is_dirty() {
        let sample = "1 .M N... 100644 100644 100644 aa aa src/deep/x.rs|! build/out|";
        let st = parse(sample, "");
        assert_eq!(st.lookup("src", true), Some(FileStatus::DirtyDir));
        // Only ignored entries below: not marked as changed.
        assert_eq!(st.lookup("build", true), None);
        let st = parse(sample, "src/\n");
        assert_eq!(st.lookup("deep", true), Some(FileStatus::DirtyDir));
        // The prefix is used, so a same-named entry at the root does not match.
        assert_eq!(st.lookup("src", true), None);
    }

    #[test]
    fn deleted_file_marks_its_directory() {
        // A deleted file has no row of its own; its directory shows `+`.
        let st = parse("1 .D N... 100644 100644 000000 aa aa docs/gone.md|", "");
        assert_eq!(st.lookup("docs", true), Some(FileStatus::DirtyDir));
        assert_eq!(FileStatus::DirtyDir.symbol(), '+');
        assert!(FileStatus::DirtyDir.symbol().is_ascii());
    }

    #[test]
    fn paths_resolve_against_shown_directory() {
        let st = parse(ROOT, "sub/\n");
        // `sub/c` is listed both as deleted and inside the untracked `sub/`.
        assert_eq!(st.lookup("c", false), Some(FileStatus::Deleted));
        // Anything else below the untracked `sub/` is untracked too.
        assert_eq!(st.lookup("new", false), Some(FileStatus::Untracked));
    }

    #[test]
    fn contents_of_untracked_and_ignored_dirs_inherit_status() {
        // Output from inside `un/deep` and `target/x`: only the top directory is listed.
        let st = parse("# branch.head main|? un/deep/|", "un/deep/\n");
        assert_eq!(st.lookup("f", false), Some(FileStatus::Untracked));
        let st = parse("# branch.head main|! target/|", "target/x/\n");
        assert_eq!(st.lookup("t", false), Some(FileStatus::Ignored));
    }

    #[test]
    fn in_ignored_dir_checks_the_shown_directory_and_its_parents() {
        let st = parse("# branch.head main|! target/|", "target/x/\n");
        assert!(st.in_ignored_dir());
        let st = parse("# branch.head main|! target/|", "target/\n");
        assert!(st.in_ignored_dir());
        assert!(!parse(ROOT, "\n").in_ignored_dir());
        assert!(!parse(ROOT, "un/\n").in_ignored_dir()); // untracked, not ignored
    }

    #[test]
    fn read_status_outside_repo_is_none() {
        let dir = tempfile::tempdir().unwrap();
        // The temp dir may itself sit inside a repo on some machines; only
        // check the outside-repo case when git agrees it is outside.
        let out = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(["rev-parse", "--show-prefix"])
            .output()
            .unwrap();
        if !out.status.success() {
            assert_eq!(read_status(dir.path()), None);
        }
    }

    /// A fake `git` in `dir`: `rev-parse` and `status` answer at once,
    /// except the command `stuck`, which starts a `sleep` of its own (the
    /// pid of that grandchild goes in `pid`) and waits for it.
    #[cfg(unix)]
    fn fake_git(dir: &Path, stuck: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let pid = dir.join("pid");
        let script = dir.join("git");
        let body = format!(
            "#!/bin/sh\n\
             case \"$4\" in\n\
             {stuck}) sleep 30 & echo $! > '{}'; wait ;;\n\
             rev-parse) printf 'sub/\\n' ;;\n\
             status) printf '# branch.head main\\0001 .M N... 100644 100644 100644 a a sub/a\\000' ;;\n\
             esac\n",
            pid.display()
        );
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        (script, pid)
    }

    /// Whether the process `pid` is gone, waiting for it at most 5 s.
    #[cfg(unix)]
    fn gone(pid: &Path) -> bool {
        let until = Instant::now() + Duration::from_secs(5);
        let pid = loop {
            if let Some(p) = std::fs::read_to_string(pid)
                .ok()
                .and_then(|s| s.trim().parse::<i32>().ok())
            {
                break p;
            }
            assert!(Instant::now() < until, "the fake git never started");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(pid > 0);
        loop {
            // SAFETY: kill(2) with signal 0 only checks that `pid` exists.
            let alive = unsafe { libc::kill(pid, 0) } == 0;
            if !alive {
                return true;
            }
            if Instant::now() >= until {
                // Not left behind for other tests.
                // SAFETY: kill(2) on the sleep this test started.
                unsafe { libc::kill(pid, libc::SIGKILL) };
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Run [`read_status_with`] on a thread, waiting for it at most 10 s.
    #[cfg(unix)]
    fn read_on_thread(
        git: &Path,
        dir: &Path,
        limit: Duration,
        cancelled: impl Fn() -> bool + Send + 'static,
    ) -> (Option<GitStatus>, Duration) {
        let (tx, rx) = std::sync::mpsc::channel();
        let (git, dir) = (git.to_path_buf(), dir.to_path_buf());
        std::thread::spawn(move || {
            let start = Instant::now();
            let got = read_status_with(git.as_os_str(), &dir, limit, &cancelled);
            let _ = tx.send((got, start.elapsed()));
        });
        rx.recv_timeout(Duration::from_secs(10))
            .expect("read_status did not stop")
    }

    #[cfg(unix)]
    #[test]
    fn the_fake_git_answers_when_not_stuck() {
        let tmp = tempfile::tempdir().unwrap();
        let (git, _) = fake_git(tmp.path(), "none");
        let (got, _) = read_on_thread(&git, tmp.path(), Duration::from_secs(10), || false);
        let st = got.expect("a status");
        assert_eq!(st.branch.as_deref(), Some("main"));
        assert_eq!(st.lookup("a", false), Some(FileStatus::Modified));
    }

    #[cfg(unix)]
    #[test]
    fn a_stuck_git_status_is_stopped_at_the_limit_with_its_children() {
        for stuck in ["rev-parse", "status"] {
            let tmp = tempfile::tempdir().unwrap();
            let (git, pid) = fake_git(tmp.path(), stuck);
            let limit = Duration::from_millis(1500);
            let (got, took) = read_on_thread(&git, tmp.path(), limit, || false);
            assert_eq!(got, None, "{stuck}: the status is unknown");
            assert!(took >= limit, "{stuck}: stopped early ({took:?})");
            assert!(
                took < limit + Duration::from_secs(3),
                "{stuck}: took {took:?}"
            );
            assert!(gone(&pid), "{stuck}: its sleep was left running");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_cancelled_git_status_stops_at_once_with_its_children() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        let tmp = tempfile::tempdir().unwrap();
        let (git, pid) = fake_git(tmp.path(), "status");
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        let pid_file = pid.clone();
        // Cancelled once git is running.
        std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(5);
            while !pid_file.exists() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            flag.store(true, Ordering::SeqCst);
        });
        let (got, took) = read_on_thread(&git, tmp.path(), Duration::from_secs(60), move || {
            cancel.load(Ordering::SeqCst)
        });
        assert_eq!(got, None);
        assert!(took < Duration::from_secs(5), "took {took:?}");
        assert!(gone(&pid), "its sleep was left running");
    }

    /// A git that ends by itself leaves what it started in its group
    /// running (`git fsmonitor--daemon`).
    #[cfg(unix)]
    #[test]
    fn what_a_git_that_ends_leaves_running_is_not_killed() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let (pid, alive) = (tmp.path().join("pid"), tmp.path().join("alive"));
        let script = tmp.path().join("git");
        let body = format!(
            "#!/bin/sh\n\
             case \"$4\" in\n\
             rev-parse) printf '\\n' ;;\n\
             status) (sleep 1; echo alive > '{}') </dev/null >/dev/null 2>&1 &\n\
             echo $! > '{}'; printf '# branch.head main\\000' ;;\n\
             esac\n",
            alive.display(),
            pid.display()
        );
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (got, _) = read_on_thread(&script, tmp.path(), Duration::from_secs(10), || false);
        assert_eq!(got.expect("a status").branch.as_deref(), Some("main"));
        let until = Instant::now() + Duration::from_secs(5);
        while !alive.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        let survived = alive.exists();
        if !survived {
            // Not left behind for other tests.
            if let Some(p) = std::fs::read_to_string(&pid)
                .ok()
                .and_then(|s| s.trim().parse::<i32>().ok())
                .filter(|p| *p > 0)
            {
                // SAFETY: kill(2) on the subshell this test started.
                unsafe { libc::kill(p, libc::SIGKILL) };
            }
        }
        assert!(survived, "what git left running was killed");
    }
}
