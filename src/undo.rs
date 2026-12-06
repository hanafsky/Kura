//! Undo (`u`): what kura did to files, newest first, so that it can be
//! taken back one operation at a time.
//!
//! Recorded: moves and renames (`m`, `r`, a paste of moved entries, plan
//! steps), copies and new folders (`c`, `p`, `F`, plan steps) and moves to
//! the Trash (`x`, plan steps). Each user operation, or each plan, is one
//! [`Record`]; its [`Action`]s are taken back in reverse order.
//!
//! - A move or rename is moved back, unless the old place is taken again.
//! - A copy or new folder goes to the Trash, unless what is there changed
//!   since (the number of entries, their total size and the newest
//!   modification time of the files in it: [`Stamp`]). On an ssh host
//!   there is no Trash, so it is refused.
//! - A move to the Trash is put back where the OS can ([`Bin::restore`]:
//!   Linux and Windows); on macOS it is refused with a hint to use Finder.
//! - An entry that replaced another (overwrite) is taken back, but the
//!   replaced one cannot come back: the description says so.
//!
//! The list lives only while kura runs and keeps the last [`LIMIT`]
//! records. A record is dropped once undo was tried, whether or not every
//! action could be taken back, so that one that cannot never blocks the
//! older ones.

use crate::i18n::{tf, Tr};
use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use crate::app::fs_error_message;
use crate::fs_utils::Copier;
use crate::vfs::{FileKind, Fs};

/// How many records are kept.
pub const LIMIT: usize = 100;

/// The longest walk to take a [`Stamp`]; a larger folder cannot be
/// checked and is not taken back.
const STAMP_LIMIT: usize = 20_000;

/// What a made entry looked like right after kura made it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    /// Entries in it (1 for a file).
    entries: u64,
    /// Total size of the files in it.
    bytes: u64,
    /// The newest modification time of the files in it (folders' own
    /// times change when entries come and go, and are left out).
    newest: Option<SystemTime>,
}

/// Take the [`Stamp`] of `path` on `fs`.
pub fn stamp(fs: &dyn Fs, path: &Path) -> io::Result<Stamp> {
    let meta = fs.symlink_metadata(path)?;
    let mut s = Stamp {
        entries: 1,
        bytes: 0,
        newest: None,
    };
    let mut add = |kind: FileKind, len: u64, modified: Option<SystemTime>| {
        if kind != FileKind::Dir {
            s.bytes += len;
            s.newest = s.newest.max(modified);
        }
    };
    if meta.kind != FileKind::Dir {
        add(meta.kind, meta.len, meta.modified);
        return Ok(s);
    }
    s.entries = 0;
    let mut stack = vec![path.to_path_buf()];
    let mut entries = 0u64;
    while let Some(dir) = stack.pop() {
        for entry in fs.read_dir_all(&dir)? {
            let entry = entry?;
            entries += 1;
            if usize::try_from(entries).map_or(true, |n| n > STAMP_LIMIT) {
                return Err(io::Error::other("too many entries to check"));
            }
            let kind = entry.kind();
            add(kind, entry.len(), entry.modified());
            if kind == FileKind::Dir {
                stack.push(entry.path().to_path_buf());
            }
        }
    }
    s.entries = entries;
    Ok(s)
}

/// The OS trash, replaced in tests.
pub trait Bin: Send + Sync {
    /// Move `path` to the trash; the error is for the status line.
    fn trash(&self, path: &Path) -> Result<(), String>;
    /// Put back the entry that was at `path` and went to the trash at
    /// `at` or later (`at` is taken just before): the first one after
    /// `at`, as one put there later (by undo itself) has the same name.
    /// The error is for the status line.
    fn restore(&self, path: &Path, at: SystemTime) -> Result<(), String>;
}

/// The Trash an [`App`](crate::app::App) starts with: the OS's, but in
/// tests a folder of their own ([`tests::FakeBin`]), never the user's
/// (macOS puts things in the real `~/.Trash` whatever `HOME` is).
pub fn default_bin() -> std::sync::Arc<dyn Bin> {
    #[cfg(not(test))]
    return std::sync::Arc::new(OsBin);
    #[cfg(test)]
    std::sync::Arc::new(tests::FakeBin::temporary())
}

/// Stops a test that would reach the OS's Trash (the user's own).
#[cfg(test)]
pub(crate) fn not_in_tests() {
    panic!("a test reached the OS Trash; use a FakeBin (App::bin)");
}

/// Undo a move done in part: move what is at `to` (on `copier.src`) back
/// into `from` (on `copier.dst`), where entries that stayed behind still
/// are. Folders are merged; an entry that is at both places (edited
/// meanwhile: the one at `from` is newer) stays at both, and is named.
fn put_back(copier: &mut Copier, to: &Path, from: &Path) -> std::io::Result<()> {
    let mut both = Vec::new();
    merge_back(copier, to, from, &mut both)?;
    let Some(first) = both.first() else {
        return Ok(());
    };
    let (name, more) = (display_name(first), both.len() - 1);
    Err(std::io::Error::other(if more == 0 {
        tf!(
            "put back, but {name} is at both places (edited meanwhile): the one moved is still there",
            "戻したが {name} は両方にある（その間に編集された）。移した方も残した"
        )
    } else {
        tf!(
            "put back, but {name} and {more} more are at both places (edited meanwhile): the ones moved are still there",
            "戻したが {name} ほか {more} 件は両方にある（その間に編集された）。移した方も残した"
        )
    }))
}

fn merge_back(
    copier: &mut Copier,
    to: &Path,
    from: &Path,
    both: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    if !copier.dst.try_exists_no_follow(from)? {
        return crate::paste::move_to_free(copier, to, from);
    }
    // Not through a link at `from` (made meanwhile): that would put things
    // back outside the folder they came from.
    let dirs = copier.src.symlink_metadata(to)?.is_dir()
        && copier.dst.symlink_metadata(from).is_ok_and(|m| m.is_dir());
    if !dirs {
        both.push(to.to_path_buf());
        return Ok(());
    }
    for entry in copier.src.read_dir_all(to)? {
        let entry = entry?;
        let name = entry.file_name().to_os_string();
        merge_back(copier, &to.join(&name), &from.join(&name), both)?;
    }
    if copier.src.read_dir_all(to)?.is_empty() {
        copier.src.remove_dir(to)?;
    }
    Ok(())
}

/// The trash of the OS ([`trash`] crate).
pub struct OsBin;

impl Bin for OsBin {
    fn trash(&self, path: &Path) -> Result<(), String> {
        crate::actions::move_to_trash(&crate::actions::trash_context(), path)
    }

    #[cfg(any(
        target_os = "windows",
        all(
            unix,
            not(target_os = "macos"),
            not(target_os = "ios"),
            not(target_os = "android")
        )
    ))]
    fn restore(&self, path: &Path, at: SystemTime) -> Result<(), String> {
        #[cfg(test)]
        not_in_tests();
        let name = display_name(path);
        let since = at
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        let items = trash::os_limited::list()
            .map_err(|e| tf!("Cannot read the Trash: {e}", "ゴミ箱を読めない: {e}"))?;
        let item = items
            .into_iter()
            .filter(|i| i.original_path() == path && i.time_deleted >= since)
            .min_by_key(|i| i.time_deleted)
            .ok_or_else(|| {
                tf!(
                    "Not in the Trash any more: {name}",
                    "もうゴミ箱にない: {name}"
                )
            })?;
        trash::os_limited::restore_all([item]).map_err(|e| match e {
            trash::Error::RestoreCollision { .. } => {
                tf!("Already exists: {name}", "すでにある: {name}")
            }
            other => tf!(
                "Cannot put back from the Trash ({other}): {name}",
                "ゴミ箱から戻せない ({other}): {name}"
            ),
        })
    }

    #[cfg(not(any(
        target_os = "windows",
        all(
            unix,
            not(target_os = "macos"),
            not(target_os = "ios"),
            not(target_os = "android")
        )
    )))]
    fn restore(&self, path: &Path, _at: SystemTime) -> Result<(), String> {
        Err(tf!(
            "kura cannot take things out of the Trash here: use Put Back in Finder for {}",
            "ここでは kura はゴミ箱から取り出せない: Finder の「戻す」を使う: {}",
            display_name(path)
        ))
    }
}

/// One thing kura did.
pub enum Action {
    /// `from` was moved or renamed to `to` (from the filesystem `src` to
    /// `dst`; the same one for a rename).
    Moved {
        from: PathBuf,
        to: PathBuf,
        src: Arc<dyn Fs>,
        dst: Arc<dyn Fs>,
        same_fs: bool,
        /// `to` replaced an entry that was there (it is gone).
        replaced: bool,
        /// Moved in part: entries new or edited meanwhile stayed at
        /// `from` ([`crate::paste`]); undo puts the rest back beside them.
        partly: bool,
    },
    /// `path` was made: a copy or a new folder.
    Created {
        path: PathBuf,
        fs: Arc<dyn Fs>,
        /// On the local filesystem (which has a Trash).
        local: bool,
        stamp: Stamp,
        /// `path` replaced an entry that was there (it is gone).
        replaced: bool,
        /// What it is a copy of (on the filesystem it came from), for the
        /// log of what the user did ([`crate::human_log`]).
        source: Option<PathBuf>,
    },
    /// `path` (local) was moved to the Trash at `at` (taken just before).
    Trashed { path: PathBuf, at: SystemTime },
}

impl Action {
    /// A move or rename, as recorded right after it was done.
    pub fn moved(
        from: &Path,
        to: &Path,
        src: &Arc<dyn Fs>,
        dst: &Arc<dyn Fs>,
        same_fs: bool,
    ) -> Action {
        Action::Moved {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
            src: Arc::clone(src),
            dst: Arc::clone(dst),
            same_fs,
            replaced: false,
            partly: false,
        }
    }

    /// Mark a move as done in part (see [`Action::Moved`]).
    pub fn partly(mut self) -> Action {
        if let Action::Moved { partly, .. } = &mut self {
            *partly = true;
        }
        self
    }

    /// A copy or new folder at `path`, recorded right after it was made.
    /// `None` when it cannot be looked at (then it is not recorded).
    pub fn created(path: &Path, fs: &Arc<dyn Fs>, local: bool) -> Option<Action> {
        Some(Action::Created {
            path: path.to_path_buf(),
            fs: Arc::clone(fs),
            local,
            stamp: stamp(&**fs, path).ok()?,
            replaced: false,
            source: None,
        })
    }

    /// Mark that this action made a copy of `src`.
    pub fn copied_from(mut self, src: &Path) -> Action {
        if let Action::Created { source, .. } = &mut self {
            *source = Some(src.to_path_buf());
        }
        self
    }

    /// Mark that this action replaced an existing entry.
    pub fn replacing(mut self) -> Action {
        match &mut self {
            Action::Moved { replaced, .. } | Action::Created { replaced, .. } => *replaced = true,
            Action::Trashed { .. } => {}
        }
        self
    }

    fn replaced(&self) -> bool {
        matches!(
            self,
            Action::Moved { replaced: true, .. } | Action::Created { replaced: true, .. }
        )
    }

    /// Take it back.
    fn undo(&self, bin: &dyn Bin) -> Result<(), String> {
        match self {
            Action::Moved {
                from,
                to,
                src,
                dst,
                same_fs,
                partly,
                ..
            } => {
                if !src.is_alive() || !dst.is_alive() {
                    return Err(tf!(
                        "Not connected any more: {}",
                        "もう接続していない: {}",
                        display_name(to)
                    ));
                }
                if *partly {
                    let mut copier = Copier {
                        moving: true,
                        ..Copier::new(&**dst, &**src, *same_fs, false)
                    };
                    return put_back(&mut copier, to, from).map_err(|e| fs_error_message(&e, to));
                }
                if src.exists_no_follow(from) {
                    return Err(tf!(
                        "Already exists: {}",
                        "すでにある: {}",
                        display_name(from)
                    ));
                }
                // Moved back: from the filesystem it went to.
                let mut copier = Copier {
                    moving: true,
                    ..Copier::new(&**dst, &**src, *same_fs, false)
                };
                crate::paste::move_to_free(&mut copier, to, from)
                    .map_err(|e| fs_error_message(&e, to))
            }
            Action::Created {
                path,
                fs,
                local,
                stamp: made,
                ..
            } => {
                let name = display_name(path);
                if !local {
                    return Err(tf!(
                        "No Trash on an ssh host: {name} was kept",
                        "ssh の接続先にはゴミ箱がない: {name} は残した"
                    ));
                }
                match stamp(&**fs, path) {
                    Ok(now) if now == *made => bin.trash(path),
                    Ok(_) => Err(tf!(
                        "Changed since it was made: {name}",
                        "作ってから変わった: {name}"
                    )),
                    Err(e) => Err(fs_error_message(&e, path)),
                }
            }
            Action::Trashed { path, at } => {
                if path.symlink_metadata().is_ok() {
                    return Err(tf!(
                        "Already exists: {}",
                        "すでにある: {}",
                        display_name(path)
                    ));
                }
                bin.restore(path, *at)
            }
        }
    }
}

/// One operation: what it was (`Copied 2 item(s) to ~/x`) and what it did.
pub struct Record {
    pub what: String,
    pub actions: Vec<Action>,
}

impl Record {
    /// The line that asks before undoing.
    pub fn question(&self) -> String {
        let lost = if self.actions.iter().any(Action::replaced) {
            Tr::new(
                " (entries it replaced cannot come back)",
                " (置き換えられたものは戻らない)",
            )
            .get()
        } else {
            ""
        };
        tf!(
            "Undo: {}{lost}? (y/n)",
            "取り消す: {}{lost}? (y/n)",
            self.what
        )
    }

    /// Take back every action, newest first. Returns the status line:
    /// `(success, text)`.
    #[cfg(test)]
    pub fn undo(&self, bin: &dyn Bin) -> (bool, String) {
        self.undo_each(bin).0
    }

    /// [`Record::undo`], also telling which actions were taken back (in
    /// the order of [`Record::actions`]).
    pub fn undo_each(&self, bin: &dyn Bin) -> ((bool, String), Vec<bool>) {
        let mut done = 0;
        let mut errors = Vec::new();
        let mut each = vec![false; self.actions.len()];
        for (i, action) in self.actions.iter().enumerate().rev() {
            match action.undo(bin) {
                Ok(()) => {
                    done += 1;
                    each[i] = true;
                }
                Err(e) => errors.push(e),
            }
        }
        (self.summary(done, &errors), each)
    }

    fn summary(&self, done: usize, errors: &[String]) -> (bool, String) {
        match errors.first() {
            None => (true, tf!("Undone: {}", "取り消した: {}", self.what)),
            Some(first) if errors.len() == 1 && done == 0 => {
                (false, tf!("Cannot undo: {first}", "取り消せない: {first}"))
            }
            Some(first) => (
                false,
                tf!(
                    "Cannot undo all: {first} (undone {done}, failed {})",
                    "すべては取り消せない: {first} (取り消し {done}・失敗 {})",
                    errors.len()
                ),
            ),
        }
    }
}

/// The records, oldest first, each with what the log of what the user
/// did knows of it ([`crate::human_log::Tag`]).
#[derive(Default)]
pub struct UndoLog {
    records: VecDeque<(Record, Option<crate::human_log::Tag>)>,
}

impl UndoLog {
    /// Remember `record` (nothing when it did nothing), dropping the
    /// oldest beyond [`LIMIT`].
    #[cfg(test)]
    pub fn push(&mut self, what: impl Into<String>, actions: Vec<Action>) {
        self.push_tagged(what, actions, None);
    }

    /// [`UndoLog::push`] with the record's [`crate::human_log::Tag`].
    pub fn push_tagged(
        &mut self,
        what: impl Into<String>,
        actions: Vec<Action>,
        tag: Option<crate::human_log::Tag>,
    ) {
        if actions.is_empty() {
            return;
        }
        let record = Record {
            what: what.into(),
            actions,
        };
        self.records.push_back((record, tag));
        while self.records.len() > LIMIT {
            self.records.pop_front();
        }
    }

    /// The newest record.
    pub fn last(&self) -> Option<&Record> {
        self.records.back().map(|(r, _)| r)
    }

    /// Take the newest record out.
    #[cfg(test)]
    pub fn pop(&mut self) -> Option<Record> {
        self.pop_tagged().map(|(r, _)| r)
    }

    /// Take the newest record out, with its tag.
    pub fn pop_tagged(&mut self) -> Option<(Record, Option<crate::human_log::Tag>)> {
        self.records.pop_back()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.records.len()
    }
}

fn display_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
pub mod tests {
    #[test]
    fn tests_never_reach_the_os_trash() {
        let tmp = tempfile::tempdir().unwrap();
        let app = crate::app::App::with_panes(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().into(),
            tmp.path().into(),
            tmp.path().into(),
        )
        .unwrap();
        let f = tmp.path().join("f");
        let marker = format!("{:?}", SystemTime::now());
        fs::write(&f, &marker).unwrap();
        app.bin.trash(&f).unwrap();
        assert!(!f.exists());
        // In the test's own Trash...
        let prefix = format!("kura-test-bin-{}-", std::process::id());
        let ours = fs::read_dir(std::env::temp_dir())
            .unwrap()
            .flatten()
            .filter(|d| d.file_name().to_string_lossy().starts_with(&prefix))
            .find(|d| fs::read_to_string(d.path().join("0")).is_ok_and(|t| t == marker))
            .expect("it went to the test's own Trash")
            .path();
        // ...which goes with the app.
        drop(app);
        assert!(!ours.exists());
        // And the OS one refuses in a test, before touching anything.
        fs::write(&f, "").unwrap();
        let outcome = std::panic::catch_unwind(|| OsBin.trash(&f));
        assert!(outcome.is_err());
        assert!(f.exists());
    }

    use super::*;
    use crate::vfs::mem::MemFs;
    use crate::vfs::LocalFs;
    use std::fs;
    use std::sync::Mutex;

    /// A trash in a folder of its own: `trash` moves the entry there,
    /// `restore` moves it back (or fails like macOS with `no_restore`).
    pub struct FakeBin {
        pub dir: PathBuf,
        pub no_restore: bool,
        moved: Mutex<Vec<(PathBuf, PathBuf, SystemTime)>>,
        /// Its folder was made for it, and goes with it.
        owned: bool,
    }

    impl FakeBin {
        pub fn new(dir: &Path) -> FakeBin {
            fs::create_dir_all(dir).unwrap();
            FakeBin {
                dir: dir.to_path_buf(),
                no_restore: false,
                moved: Mutex::new(Vec::new()),
                owned: false,
            }
        }

        /// One in a folder of its own under the temporary folder, removed
        /// when it is dropped (the Trash an `App` of a test starts with).
        pub fn temporary() -> FakeBin {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir =
                std::env::temp_dir().join(format!("kura-test-bin-{}-{n}", std::process::id()));
            let mut bin = FakeBin::new(&dir);
            bin.owned = true;
            bin
        }

        /// Paths that went to the trash, in order.
        pub fn trashed(&self) -> Vec<PathBuf> {
            self.moved
                .lock()
                .unwrap()
                .iter()
                .map(|(p, _, _)| p.clone())
                .collect()
        }
    }

    impl Drop for FakeBin {
        fn drop(&mut self) {
            if self.owned {
                let _ = fs::remove_dir_all(&self.dir);
            }
        }
    }

    impl Bin for FakeBin {
        fn trash(&self, path: &Path) -> Result<(), String> {
            let mut moved = self.moved.lock().unwrap();
            let to = self.dir.join(format!("{}", moved.len()));
            fs::rename(path, &to).map_err(|e| fs_error_message(&e, path))?;
            moved.push((path.to_path_buf(), to, SystemTime::now()));
            Ok(())
        }

        fn restore(&self, path: &Path, at: SystemTime) -> Result<(), String> {
            if self.no_restore {
                return Err("kura cannot take things out of the Trash here".into());
            }
            let mut moved = self.moved.lock().unwrap();
            // Like the OS: the first one trashed after `at`.
            let i = moved
                .iter()
                .position(|(p, _, when)| p == path && *when >= at)
                .ok_or("Not in the Trash any more")?;
            let (_, held, _) = moved.remove(i);
            fs::rename(&held, path).map_err(|e| e.to_string())
        }
    }

    fn local() -> Arc<dyn Fs> {
        Arc::new(LocalFs)
    }

    #[test]
    fn a_move_is_moved_back_unless_the_place_is_taken() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        fs::write(&b, "x").unwrap();
        let bin = FakeBin::new(&tmp.path().join(".bin"));
        let rec = Record {
            what: "Renamed a to b".into(),
            actions: vec![Action::moved(&a, &b, &local(), &local(), true)],
        };
        assert_eq!(rec.question(), "Undo: Renamed a to b? (y/n)");
        assert_eq!(rec.undo(&bin), (true, "Undone: Renamed a to b".into()));
        assert!(a.exists() && !b.exists());
        // Back again, but something took the old name meanwhile.
        fs::rename(&a, &b).unwrap();
        fs::write(&a, "new").unwrap();
        let (ok, text) = rec.undo(&bin);
        assert!(!ok);
        assert_eq!(text, "Cannot undo: Already exists: a");
        assert_eq!(fs::read_to_string(&a).unwrap(), "new");
        assert!(b.exists());
    }

    #[test]
    fn a_move_done_in_part_is_put_back_beside_what_stayed() {
        let tmp = tempfile::tempdir().unwrap();
        let (from, to) = (tmp.path().join("d"), tmp.path().join("out/d"));
        // After the move: `new.txt` appeared and `e` was edited meanwhile,
        // so both stayed; the rest went.
        fs::create_dir_all(from.join("sub")).unwrap();
        fs::create_dir_all(to.join("sub")).unwrap();
        fs::write(from.join("new.txt"), "new").unwrap();
        fs::write(from.join("e"), "edited").unwrap();
        fs::write(to.join("e"), "old").unwrap();
        fs::write(to.join("f"), "f").unwrap();
        fs::write(to.join("sub/g"), "g").unwrap();
        let bin = FakeBin::new(&tmp.path().join(".bin"));
        let mv = Action::moved(&from, &to, &local(), &local(), false).partly();
        let err = mv.undo(&bin).unwrap_err();
        assert!(err.contains("e is at both places"), "{err}");
        assert_eq!(fs::read_to_string(from.join("f")).unwrap(), "f");
        assert_eq!(fs::read_to_string(from.join("sub/g")).unwrap(), "g");
        assert_eq!(fs::read_to_string(from.join("new.txt")).unwrap(), "new");
        assert_eq!(fs::read_to_string(from.join("e")).unwrap(), "edited");
        // Only the one at both places is left where it went.
        assert_eq!(fs::read_to_string(to.join("e")).unwrap(), "old");
        assert!(!to.join("f").exists() && !to.join("sub").exists());
        // A link to a folder made at the old place meanwhile is not
        // followed: what went stays where it is, and is named.
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::remove_dir_all(from.join("sub")).unwrap();
        fs::create_dir_all(to.join("sub")).unwrap();
        fs::write(to.join("sub/g"), "g").unwrap();
        std::os::unix::fs::symlink(&outside, from.join("sub")).unwrap();
        assert!(mv.undo(&bin).is_err());
        assert!(fs::read_dir(&outside).unwrap().next().is_none());
        assert_eq!(fs::read_to_string(to.join("sub/g")).unwrap(), "g");
        fs::remove_file(from.join("sub")).unwrap();
        fs::remove_dir_all(to.join("sub")).unwrap();
        // Without that, nothing is left there.
        fs::remove_file(to.join("e")).unwrap();
        fs::write(to.join("h"), "h").unwrap();
        mv.undo(&bin).unwrap();
        assert!(!to.exists());
        assert_eq!(fs::read_to_string(from.join("h")).unwrap(), "h");
    }

    #[test]
    fn a_move_between_filesystems_is_copied_back() {
        let remote = MemFs::with(&["/r"], &[("/r/f.txt", "data")]);
        let remote: Arc<dyn Fs> = remote;
        let tmp = tempfile::tempdir().unwrap();
        let local_path = tmp.path().join("f.txt");
        let bin = FakeBin::new(&tmp.path().join(".bin"));
        // `f.txt` was moved from the host to here.
        fs::write(&local_path, "data").unwrap();
        let mem = Arc::clone(&remote);
        let rec = Record {
            what: "Moved".into(),
            actions: vec![Action::moved(
                Path::new("/r/g.txt"),
                &local_path,
                &remote,
                &local(),
                false,
            )],
        };
        assert!(rec.undo(&bin).0);
        assert!(!local_path.exists());
        assert!(mem.exists_no_follow(Path::new("/r/g.txt")));
    }

    #[test]
    fn a_copy_goes_to_the_trash_unless_it_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = FakeBin::new(&tmp.path().join(".bin"));
        let dir = tmp.path().join("copy");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("one"), "1").unwrap();
        let made = Action::created(&dir, &local(), true).unwrap();
        let rec = Record {
            what: "Copied".into(),
            actions: vec![made],
        };
        // Something written into it: kept.
        fs::write(dir.join("two"), "2").unwrap();
        assert_eq!(
            rec.undo(&bin).1,
            "Cannot undo: Changed since it was made: copy"
        );
        assert!(dir.exists());
        // As it was again: trashed.
        fs::remove_file(dir.join("two")).unwrap();
        assert!(rec.undo(&bin).0);
        assert!(!dir.exists());
        assert_eq!(bin.trashed(), [dir]);
    }

    #[test]
    fn a_changed_file_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = FakeBin::new(&tmp.path().join(".bin"));
        let f = tmp.path().join("f");
        fs::write(&f, "12").unwrap();
        let rec = Record {
            what: "Copied".into(),
            actions: vec![Action::created(&f, &local(), true).unwrap()],
        };
        fs::write(&f, "123").unwrap();
        assert!(!rec.undo(&bin).0);
        assert!(f.exists());
    }

    #[test]
    fn a_new_folder_with_entries_moved_out_again_is_unchanged() {
        // mkdir d, then a moved into d: undone newest first.
        let tmp = tempfile::tempdir().unwrap();
        let bin = FakeBin::new(&tmp.path().join(".bin"));
        let d = tmp.path().join("d");
        let a = tmp.path().join("a");
        fs::create_dir(&d).unwrap();
        let mkdir = Action::created(&d, &local(), true).unwrap();
        fs::write(&a, "a").unwrap();
        fs::rename(&a, d.join("a")).unwrap();
        let mv = Action::moved(&a, &d.join("a"), &local(), &local(), true);
        let rec = Record {
            what: "Plan".into(),
            actions: vec![mkdir, mv],
        };
        assert_eq!(rec.undo(&bin), (true, "Undone: Plan".into()));
        assert!(a.exists() && !d.exists());
    }

    #[test]
    fn nothing_is_trashed_on_an_ssh_host() {
        let mem = MemFs::with(&["/r/new"], &[]);
        let fs: Arc<dyn Fs> = mem;
        let tmp = tempfile::tempdir().unwrap();
        let bin = FakeBin::new(&tmp.path().join(".bin"));
        let rec = Record {
            what: "Copied".into(),
            actions: vec![Action::created(Path::new("/r/new"), &fs, false).unwrap()],
        };
        assert_eq!(
            rec.undo(&bin).1,
            "Cannot undo: No Trash on an ssh host: new was kept"
        );
        assert!(fs.exists_no_follow(Path::new("/r/new")));
    }

    #[test]
    fn a_dead_connection_is_refused() {
        let mem = MemFs::with(&["/r"], &[("/r/b", "x")]);
        let fs: Arc<dyn Fs> = Arc::<MemFs>::clone(&mem);
        mem.kill();
        let tmp = tempfile::tempdir().unwrap();
        let bin = FakeBin::new(&tmp.path().join(".bin"));
        let rec = Record {
            what: "Renamed".into(),
            actions: vec![Action::moved(
                Path::new("/r/a"),
                Path::new("/r/b"),
                &fs,
                &fs,
                true,
            )],
        };
        assert_eq!(rec.undo(&bin).1, "Cannot undo: Not connected any more: b");
    }

    #[test]
    fn trashed_entries_come_back_where_the_os_can() {
        let tmp = tempfile::tempdir().unwrap();
        let mut bin = FakeBin::new(&tmp.path().join(".bin"));
        let f = tmp.path().join("f");
        fs::write(&f, "x").unwrap();
        let at = SystemTime::now();
        bin.trash(&f).unwrap();
        let rec = Record {
            what: "Moved 1 item(s) to Trash".into(),
            actions: vec![Action::Trashed {
                path: f.clone(),
                at,
            }],
        };
        bin.no_restore = true;
        let (ok, text) = rec.undo(&bin);
        assert!(
            !ok && text.contains("cannot take things out of the Trash"),
            "{text}"
        );
        bin.no_restore = false;
        assert!(rec.undo(&bin).0);
        assert!(f.exists());
        // Its place is taken: refused before asking the OS.
        bin.trash(&f).unwrap();
        fs::write(&f, "other").unwrap();
        assert_eq!(rec.undo(&bin).1, "Cannot undo: Already exists: f");
    }

    #[test]
    fn replaced_entries_are_named_in_the_question() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("f");
        fs::write(&f, "x").unwrap();
        let rec = Record {
            what: "Copied 1 item(s)".into(),
            actions: vec![Action::created(&f, &local(), true).unwrap().replacing()],
        };
        assert_eq!(
            rec.question(),
            "Undo: Copied 1 item(s) (entries it replaced cannot come back)? (y/n)"
        );
    }

    #[test]
    fn partial_undo_says_how_many() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = FakeBin::new(&tmp.path().join(".bin"));
        let (a, b, c) = (
            tmp.path().join("a"),
            tmp.path().join("b"),
            tmp.path().join("c"),
        );
        fs::write(&b, "b").unwrap();
        fs::write(&c, "c").unwrap();
        let rec = Record {
            what: "Plan".into(),
            actions: vec![
                Action::moved(&a, &b, &local(), &local(), true),
                // Its old place is taken by `c` itself.
                Action::moved(&c, &c, &local(), &local(), true),
            ],
        };
        assert_eq!(
            rec.undo(&bin).1,
            "Cannot undo all: Already exists: c (undone 1, failed 1)"
        );
        assert!(a.exists());
    }

    #[test]
    fn the_users_own_operations_are_undone_newest_first() {
        use crate::command::Command;
        use crate::delete_confirm::DeleteKind;
        use crate::mode::Mode;
        use ratatui_image::picker::Picker;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (left, right) = (root.join("l"), root.join("r"));
        fs::create_dir_all(&left).unwrap();
        fs::create_dir_all(&right).unwrap();
        for f in ["a", "b", "c", "d"] {
            fs::write(left.join(f), f).unwrap();
        }
        let mut app = crate::app::App::with_panes(
            Picker::halfblocks(),
            left.clone(),
            right.clone(),
            root.clone(),
        )
        .unwrap();
        let bin = Arc::new(FakeBin::new(&root.join(".bin")));
        app.bin = Arc::<FakeBin>::clone(&bin);
        let select = |app: &mut crate::app::App, name: &str| {
            let pane = app.current_pane_mut();
            pane.selected = pane
                .items
                .iter()
                .position(|e| e.file_name() == name)
                .unwrap();
        };
        let apply = |app: &mut crate::app::App, cmds: &[Command]| {
            for c in cmds {
                let _ = app.apply(c.clone());
            }
        };
        // Nothing yet.
        apply(&mut app, &[Command::Undo]);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(app.message.as_ref().unwrap().text, "Nothing to undo");
        // c, m, r, F, x.
        select(&mut app, "a");
        apply(&mut app, &[Command::CopyToOther]);
        select(&mut app, "b");
        apply(&mut app, &[Command::MoveToOther]);
        select(&mut app, "c");
        apply(&mut app, &[Command::RenameStart]);
        if let Mode::Rename { buffer, .. } = &mut app.mode {
            *buffer = "c2".into();
        }
        apply(&mut app, &[Command::RenameCommit, Command::MakeDirStart]);
        if let Mode::MakeDir { buffer } = &mut app.mode {
            *buffer = "new".into();
        }
        apply(&mut app, &[Command::MakeDirCommit]);
        select(&mut app, "d");
        apply(
            &mut app,
            &[Command::Delete(DeleteKind::Normal), Command::ConfirmDelete],
        );
        assert!(right.join("a").exists() && right.join("b").exists());
        assert!(left.join("c2").exists() && left.join("new").exists());
        assert!(!left.join("d").exists());
        assert_eq!(app.undo.len(), 5);
        let undo = |app: &mut crate::app::App| -> String {
            apply(app, &[Command::Undo]);
            let Mode::ConfirmUndo { question } = &app.mode else {
                panic!("no question");
            };
            let q = question.clone();
            apply(app, &[Command::ConfirmUndo]);
            assert!(app.message.as_ref().unwrap().text.starts_with("Undone: "));
            q
        };
        assert_eq!(undo(&mut app), "Undo: Moved 1 item(s) to Trash? (y/n)");
        assert!(left.join("d").exists());
        assert_eq!(undo(&mut app), "Undo: Created new? (y/n)");
        assert!(!left.join("new").exists());
        assert_eq!(undo(&mut app), "Undo: Renamed c to c2? (y/n)");
        assert!(left.join("c").exists());
        assert!(undo(&mut app).starts_with("Undo: Moved 1 item(s) to "));
        assert!(left.join("b").exists() && !right.join("b").exists());
        assert!(undo(&mut app).starts_with("Undo: Copied 1 item(s) to "));
        assert!(left.join("a").exists() && !right.join("a").exists());
        // (`d` came back out of it.)
        assert_eq!(bin.trashed(), [left.join("new"), right.join("a")]);
        // Any key but `y` keeps it.
        select(&mut app, "a");
        apply(
            &mut app,
            &[Command::CopyToOther, Command::Undo, Command::Back],
        );
        assert!(right.join("a").exists());
        assert_eq!(app.undo.len(), 1);
    }

    #[test]
    fn the_log_keeps_the_last_hundred() {
        let mut log = UndoLog::default();
        log.push("nothing", Vec::new());
        assert_eq!(log.len(), 0);
        for i in 0..(LIMIT + 5) {
            let action = Action::Trashed {
                path: PathBuf::from(format!("/{i}")),
                at: SystemTime::now(),
            };
            log.push(format!("{i}"), vec![action]);
        }
        assert_eq!(log.len(), LIMIT);
        assert_eq!(log.last().unwrap().what, format!("{}", LIMIT + 4));
        assert_eq!(log.pop().unwrap().what, format!("{}", LIMIT + 4));
        assert_eq!(log.len(), LIMIT - 1);
    }
}
