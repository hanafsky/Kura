//! Paste planning and execution.
//!
//! Pasting is split into three phases so the decision logic can be tested
//! without a terminal:
//!
//! 1. [`prepare`] inspects each clipboard entry (on the pane's [`Fs`]).
//! 2. [`Planner`] walks the entries, detects name collisions in the
//!    destination and turns each entry into a [`Step`]. Collisions are
//!    resolved one at a time by the user (Overwrite / Skip / Keep both,
//!    optionally "apply to all remaining"). The planner only touches the
//!    filesystem through an injected `exists` function.
//! 3. [`execute`] runs the steps and collects a per-item [`PasteReport`].

use std::collections::HashSet;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use crossterm::event::KeyCode;

use crate::app::fs_error_message;
use crate::fs_utils::{is_same_location, paste_destination, Copier};
use crate::vfs::Fs;

/// How to handle an entry whose name is already taken in the destination.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Resolution {
    /// Replace the existing entry with the pasted one.
    Overwrite,
    /// Leave the existing entry alone and do not paste this one.
    Skip,
    /// Paste under a free `name (copy).ext` / `name (copy n).ext` name.
    KeepBoth,
}

/// A clipboard entry, inspected and ready to be planned.
#[derive(Clone, Debug)]
pub struct PasteItem {
    pub src: PathBuf,
    pub file_name: OsString,
    pub is_dir: bool,
    /// The source already lives at `dst_dir/file_name` (pasting onto itself).
    pub same_location: bool,
}

/// What to do with one entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Copy to a destination that is free.
    Copy { src: PathBuf, dst: PathBuf },
    /// Replace the existing entry at `dst`.
    Overwrite { src: PathBuf, dst: PathBuf },
    /// Do nothing.
    Skip { src: PathBuf },
}

/// Inspect a clipboard entry on `fs`. Returns `Ok(None)` for paths
/// without a file name (such as `/`), which cannot be pasted and are
/// ignored. With `same_fs`, the destination directory is on `fs` too and
/// pasting into the entry's own directory is detected.
pub fn prepare(
    fs: &dyn Fs,
    src: &Path,
    dst_dir: &Path,
    same_fs: bool,
) -> io::Result<Option<PasteItem>> {
    let Some(file_name) = src.file_name() else {
        return Ok(None);
    };
    let is_dir = fs.symlink_metadata(src)?.is_dir();
    let same_location = same_fs && is_same_location(fs, src, dst_dir)?;
    Ok(Some(PasteItem {
        src: src.to_path_buf(),
        file_name: file_name.to_os_string(),
        is_dir,
        same_location,
    }))
}

/// Turns [`PasteItem`]s into [`Step`]s, stopping at each collision that
/// needs a decision from the user.
///
/// Usage: call [`Planner::next_conflict`]; while it returns an item, ask the
/// user and pass the answer to [`Planner::resolve`]. When it returns `None`
/// every item is planned and [`Planner::into_steps`] gives the plan.
#[derive(Debug)]
pub struct Planner {
    items: Vec<PasteItem>,
    dst_dir: PathBuf,
    /// Index of the next item to plan.
    next: usize,
    /// Destinations already used by earlier items of this batch.
    claimed: HashSet<PathBuf>,
    steps: Vec<Step>,
    /// Set by "apply to all remaining": resolves later collisions silently.
    apply_all: Option<Resolution>,
}

impl Planner {
    /// The folder the entries go to.
    pub fn dst_dir(&self) -> &Path {
        &self.dst_dir
    }

    pub fn new(items: Vec<PasteItem>, dst_dir: PathBuf) -> Self {
        Self {
            items,
            dst_dir,
            next: 0,
            claimed: HashSet::new(),
            steps: Vec::new(),
            apply_all: None,
        }
    }

    /// Plan items until one collides with an existing entry (on disk or
    /// claimed earlier in this batch) and no "apply to all" answer is set.
    /// Returns that item, or `None` once every item is planned.
    pub fn next_conflict(&mut self, exists: &dyn Fn(&Path) -> bool) -> Option<&PasteItem> {
        while let Some(item) = self.items.get(self.next) {
            if item.same_location {
                // Pasting onto itself always keeps both; no question needed.
                self.plan_current(Resolution::KeepBoth, exists);
                continue;
            }
            let target = self.dst_dir.join(&item.file_name);
            let taken = exists(&target) || self.claimed.contains(&target);
            match (taken, self.apply_all) {
                (false, _) => {
                    self.claimed.insert(target.clone());
                    self.steps.push(Step::Copy {
                        src: item.src.clone(),
                        dst: target,
                    });
                    self.next += 1;
                }
                (true, Some(res)) => self.plan_current(res, exists),
                (true, None) => return self.items.get(self.next),
            }
        }
        None
    }

    /// Answer the collision returned by the last [`Planner::next_conflict`].
    /// With `apply_to_rest`, later collisions get the same answer.
    pub fn resolve(
        &mut self,
        res: Resolution,
        apply_to_rest: bool,
        exists: &dyn Fn(&Path) -> bool,
    ) {
        if self.next >= self.items.len() {
            return;
        }
        if apply_to_rest {
            self.apply_all = Some(res);
        }
        self.plan_current(res, exists);
    }

    /// The item currently waiting for a decision, if any.
    pub fn current(&self) -> Option<&PasteItem> {
        self.items.get(self.next)
    }

    /// Position of the item currently waiting for a decision (1-based) and
    /// the number of items in the batch, for the dialog.
    pub fn progress(&self) -> (usize, usize) {
        (self.next + 1, self.items.len())
    }

    pub fn into_steps(self) -> Vec<Step> {
        self.steps
    }

    fn plan_current(&mut self, res: Resolution, exists: &dyn Fn(&Path) -> bool) {
        let item = &self.items[self.next];
        let step = match res {
            Resolution::Skip => Step::Skip {
                src: item.src.clone(),
            },
            Resolution::Overwrite => {
                let dst = self.dst_dir.join(&item.file_name);
                self.claimed.insert(dst.clone());
                Step::Overwrite {
                    src: item.src.clone(),
                    dst,
                }
            }
            Resolution::KeepBoth => {
                let claimed = &self.claimed;
                let dst =
                    paste_destination(&item.file_name, &self.dst_dir, item.is_dir, true, |p| {
                        exists(p) || claimed.contains(p)
                    });
                self.claimed.insert(dst.clone());
                Step::Copy {
                    src: item.src.clone(),
                    dst,
                }
            }
        };
        self.steps.push(step);
        self.next += 1;
    }
}

/// What a batch of entries is copied for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Transfer {
    /// `p`: paste the clipboard into the active pane.
    Paste,
    /// `c`: copy to the opposite pane's directory (`to`, as shown).
    Copy { to: String },
    /// `m`: move to the opposite pane's directory (`to`, as shown).
    Move { to: String },
}

impl Transfer {
    pub fn is_move(&self) -> bool {
        matches!(self, Transfer::Move { .. })
    }

    /// Past tense, lower case: `pasted` / `copied` / `moved`.
    fn done(&self) -> &'static str {
        match self {
            Transfer::Paste => "pasted",
            Transfer::Copy { .. } => "copied",
            Transfer::Move { .. } => "moved",
        }
    }

    /// The action, capitalized: `Paste` / `Copy` / `Move`.
    pub fn verb(&self) -> &'static str {
        self.verb_tr().get()
    }

    /// [`Transfer::verb`] in both languages.
    pub fn verb_tr(&self) -> crate::i18n::Tr {
        use crate::i18n::Tr;
        match self {
            Transfer::Paste => Tr::new("Paste", "貼り付け"),
            Transfer::Copy { .. } => Tr::new("Copy", "コピー"),
            Transfer::Move { .. } => Tr::new("Move", "移動"),
        }
    }
}

/// A paste waiting for the user's answers in the collision dialog.
pub struct PendingPaste {
    pub planner: Planner,
    /// Entries that could not even be inspected (e.g. deleted meanwhile).
    pub failures: Vec<(PathBuf, io::Error)>,
    /// The filesystem the entries are copied from.
    pub src_fs: std::sync::Arc<dyn Fs>,
    /// The filesystem the entries are copied to.
    pub dst_fs: std::sync::Arc<dyn Fs>,
    /// Both are the same filesystem.
    pub same_fs: bool,
    /// An ssh host is involved (the copy shows its progress).
    pub ssh: bool,
    /// The destination is on the local filesystem (for undo: it has a
    /// Trash).
    pub dst_local: bool,
    pub transfer: Transfer,
    /// `c` / `m`: clear the marks of the active pane (the entries came
    /// from there) when done. Not for files dropped from outside, whose
    /// destination is the active pane.
    pub clear_marks: bool,
    /// The hosts of both sides, for the log of what the user did.
    pub hosts: crate::human_log::Hosts,
}

/// What a key press in the collision dialog means.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConflictChoice {
    /// Resolve the current collision; `true` = also for all remaining ones.
    Resolve(Resolution, bool),
    /// Abort the whole paste without copying anything.
    Cancel,
}

/// Key bindings of the collision dialog. Lower case answers for this item,
/// upper case applies the answer to all remaining collisions.
pub fn conflict_choice(code: KeyCode) -> Option<ConflictChoice> {
    let (res, all) = match code {
        KeyCode::Char('o') => (Resolution::Overwrite, false),
        KeyCode::Char('O') => (Resolution::Overwrite, true),
        KeyCode::Char('s') => (Resolution::Skip, false),
        KeyCode::Char('S') => (Resolution::Skip, true),
        KeyCode::Char('b') => (Resolution::KeepBoth, false),
        KeyCode::Char('B') => (Resolution::KeepBoth, true),
        KeyCode::Esc => return Some(ConflictChoice::Cancel),
        _ => return None,
    };
    Some(ConflictChoice::Resolve(res, all))
}

/// Outcome of a paste, item by item.
#[derive(Debug, Default)]
pub struct PasteReport {
    pub pasted: usize,
    pub skipped: usize,
    pub failures: Vec<(PathBuf, io::Error)>,
    /// Stopped with `Esc`; the remaining entries were not pasted.
    pub cancelled: bool,
    /// What was done, for undo: the source, where it went and whether it
    /// replaced an entry there.
    pub done: Vec<(PathBuf, PathBuf, bool)>,
    /// Moved in part (as in `done`): copied whole, but entries new or
    /// edited meanwhile were left in the source. Failed, and undone by
    /// putting back what went.
    pub partly: Vec<(PathBuf, PathBuf, bool)>,
    /// Unfinished entries a failed copy could not remove (on
    /// [`PasteReport::left_host`]): the connection went.
    pub left: Vec<PathBuf>,
    pub left_host: Option<String>,
}

impl PasteReport {
    /// Status line text of a paste (`p`).
    #[cfg(test)]
    pub fn message(&self) -> (bool, String) {
        self.message_for(&Transfer::Paste)
    }

    /// Status line text. On success `Pasted N item(s)` (`Copied N item(s)
    /// to <dir>` / `Moved …` for `c` / `m`); on failure
    /// `reason: item (pasted N, failed M)`, naming the first item that
    /// failed.
    pub fn message_for(&self, transfer: &Transfer) -> (bool, String) {
        use crate::i18n::tf;
        let done = transfer.done();
        let verb = transfer.verb_tr().ja;
        let n = self.pasted;
        let skipped = if self.skipped > 0 {
            tf!(", skipped {}", "・飛ばした {}", self.skipped)
        } else {
            String::new()
        };
        let left = match self.left.first() {
            None => String::new(),
            Some(first) => {
                let at = match &self.left_host {
                    Some(host) => format!("{host}:{}", first.display()),
                    None => first.display().to_string(),
                };
                match self.left.len() - 1 {
                    0 => tf!("; left unfinished: {at}", "。書きかけで残った: {at}"),
                    more => tf!(
                        "; left unfinished: {at} and {more} more",
                        "。書きかけで残った: {at} ほか {more} 件"
                    ),
                }
            }
        };
        if self.cancelled {
            let en = transfer.verb_tr().en;
            return (
                false,
                tf!(
                    "{en} cancelled ({done} {n}{skipped}){left}",
                    "{verb}をやめた ({verb} {n}{skipped}){left}"
                ),
            );
        }
        match self.failures.first() {
            None => {
                let text = match transfer {
                    Transfer::Paste => {
                        tf!("{done} {n} item(s){skipped}", "{n} 件を{verb}{skipped}")
                    }
                    Transfer::Copy { to } | Transfer::Move { to } => tf!(
                        "{done} {n} item(s) to {to}{skipped}",
                        "{n} 件を {to} へ{verb}{skipped}"
                    ),
                };
                let mut text = text;
                if text.is_char_boundary(1) {
                    text[..1].make_ascii_uppercase();
                }
                (true, text)
            }
            Some((src, err)) => {
                let err = fs_error_message(err, src);
                let failed = self.failures.len();
                (
                    false,
                    tf!(
                        "{err} ({done} {n}, failed {failed}{skipped}){left}",
                        "{err} ({verb} {n}・失敗 {failed}{skipped}){left}"
                    ),
                )
            }
        }
    }

    /// [`PasteReport::message_for`] in both languages.
    pub fn message_text(&self, transfer: &Transfer) -> (bool, crate::i18n::Text) {
        let ok = self.message_for(transfer).0;
        (ok, crate::i18n::both(|| self.message_for(transfer).1))
    }
}

/// Run a plan with `copier`. Every step is attempted; failures are
/// collected per item. A cancelled copy stops the rest. With `moving`,
/// each entry is moved instead (see [`move_to_free`] and
/// [`move_overwriting`]).
pub fn execute(
    copier: &mut Copier,
    steps: Vec<Step>,
    mut failures: Vec<(PathBuf, io::Error)>,
    moving: bool,
) -> PasteReport {
    let mut report = PasteReport::default();
    copier.items = steps
        .iter()
        .filter(|s| !matches!(s, Step::Skip { .. }))
        .count();
    copier.item = 0;
    for step in steps {
        let (src, dst, replaced, res) = match step {
            Step::Skip { .. } => {
                report.skipped += 1;
                continue;
            }
            Step::Copy { src, dst } => {
                copier.item += 1;
                let res = if moving {
                    move_to_free(copier, &src, &dst)
                } else {
                    copy_to_free(copier, &src, &dst)
                };
                (src, dst, false, res)
            }
            Step::Overwrite { src, dst } => {
                copier.item += 1;
                let res = if moving {
                    move_overwriting(copier, &src, &dst)
                } else {
                    overwrite_entry(copier, &src, &dst)
                };
                (src, dst, true, res)
            }
        };
        let partly = std::mem::take(&mut copier.kept_in_source);
        match res {
            Ok(()) => {
                report.pasted += 1;
                report.done.push((src, dst, replaced));
            }
            // Also what failed because the task was cancelled (reading on
            // in a compressed archive stops with its own error, #204).
            Err(e)
                if e.kind() == io::ErrorKind::Interrupted
                    || crate::progress::cancel_while_waiting() =>
            {
                report.cancelled = true;
                break;
            }
            Err(e) => {
                if partly {
                    report.partly.push((src.clone(), dst, replaced));
                }
                failures.push((src, e));
            }
        }
    }
    report.failures = failures;
    report.left = std::mem::take(&mut copier.left);
    report
}

/// Copy to a destination that was free when planned. Refuses instead of
/// silently replacing if something appeared there in the meantime. What
/// a failed or cancelled copy made there (a folder copied in part) is
/// removed again, and only that: an entry put in such a folder meanwhile
/// (by the user) keeps it.
fn copy_to_free(copier: &mut Copier, src: &Path, dst: &Path) -> io::Result<()> {
    if copier.dst.try_exists_no_follow(dst)? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "already exists",
        ));
    }
    copier.made.clear();
    copier.copied.clear();
    let result = copier.copy(src, dst);
    if result.is_err() {
        for (path, dir) in std::mem::take(&mut copier.made).into_iter().rev() {
            copier.remove_made(&path, dir);
        }
    }
    result
}

/// After a move made by copying: remove from the source what was copied,
/// and only that. An entry that appeared in a moved folder meanwhile, or a
/// file changed after it was listed (edited meanwhile: the copy may lack
/// the change), stays, and the move is reported as not complete.
fn remove_copied(copier: &mut Copier, src: &Path) -> io::Result<()> {
    let mut kept = false;
    for c in std::mem::take(&mut copier.copied).into_iter().rev() {
        if c.dir {
            if let Err(e) = copier.src.remove_dir(&c.path) {
                match copier.src.read_dir_all(&c.path) {
                    Ok(left) if !left.is_empty() => kept = true,
                    _ => return Err(e),
                }
            }
            continue;
        }
        let now = match copier.src.symlink_metadata(&c.path) {
            Ok(now) => now,
            // Gone already (deleted meanwhile): nothing to remove.
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e),
        };
        if (now.len, now.modified) != c.stamp {
            kept = true;
            continue;
        }
        copier.src.remove_file(&c.path)?;
    }
    if kept {
        copier.kept_in_source = true;
        let name = src.file_name().unwrap_or_default().to_string_lossy();
        return Err(io::Error::other(format!(
            "copied, but {name} changed while it was moved (new or edited entries); they were left there"
        )));
    }
    Ok(())
}

/// Whether a failed rename should be done as a copy and a removal
/// instead: the destination is on another device (`EXDEV`), or the server
/// could not rename (SFTP reports only a generic failure).
fn rename_needs_copy(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::CrossesDevices | io::ErrorKind::Unsupported | io::ErrorKind::Other
    )
}

/// Move `src` to a destination that was free when planned. On one
/// filesystem this is a rename; across filesystems (or when the rename
/// cannot cross devices) the entry is copied and the source removed only
/// if the whole copy succeeded.
pub fn move_to_free(copier: &mut Copier, src: &Path, dst: &Path) -> io::Result<()> {
    if copier.same_fs {
        if copier.dst.try_exists_no_follow(dst)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "already exists",
            ));
        }
        match copier.dst.rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(e) if !rename_needs_copy(&e) => return Err(e),
            Err(_) => {}
        }
    }
    copy_to_free(copier, src, dst)?;
    remove_copied(copier, src)
}

/// Move `src` onto the existing entry at `dst`, replacing it. On one
/// filesystem the old entry is renamed aside, `src` renamed into place and
/// the old entry removed (put back if the rename fails). Otherwise it is
/// [`overwrite_entry`] followed by removing the source.
pub fn move_overwriting(copier: &mut Copier, src: &Path, dst: &Path) -> io::Result<()> {
    if copier.same_fs {
        let fs = copier.dst;
        check_overwrite(fs, src, dst)?;
        let backup = staging_name(fs, dst, "old");
        fs.rename(dst, &backup)?;
        match fs.rename(src, dst) {
            Ok(()) => return remove_entry(fs, &backup),
            Err(e) => {
                let _ = fs.rename(&backup, dst);
                if !rename_needs_copy(&e) {
                    return Err(e);
                }
            }
        }
    }
    overwrite_entry(copier, src, dst)?;
    remove_copied(copier, src)
}

/// Absolute form of `path` without resolving its last component, so a
/// symlink is identified by its own location rather than its target.
fn absolute_no_follow(fs: &dyn Fs, path: &Path) -> io::Result<PathBuf> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    let parent = fs.canonicalize(parent.unwrap_or(Path::new(".")))?;
    Ok(match path.file_name() {
        Some(name) => parent.join(name),
        None => parent,
    })
}

/// A name next to `dst` that is not in use, for staging a copy.
fn staging_name(fs: &dyn Fs, dst: &Path, tag: &str) -> PathBuf {
    // Looked up all the same: an overwrite is rare, and a folder is
    // renamed there too.
    loop {
        let name = crate::fs_utils::temp_name(dst, tag);
        if !fs.exists_no_follow(&name) {
            return name;
        }
    }
}

fn remove_entry(fs: &dyn Fs, path: &Path) -> io::Result<()> {
    let meta = fs.symlink_metadata(path)?;
    if meta.is_dir() {
        fs.remove_dir_all(path)
    } else {
        // Files and symlinks (the link itself, never its target).
        fs.remove_file(path)
    }
}

/// On one filesystem, refuse to replace `dst` with `src` when they are the
/// same entry or `dst` contains `src`.
fn check_overwrite(fs: &dyn Fs, src: &Path, dst: &Path) -> io::Result<()> {
    let src_abs = absolute_no_follow(fs, src)?;
    let dst_abs = absolute_no_follow(fs, dst)?;
    if src_abs == dst_abs {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot overwrite an item with itself",
        ));
    }
    if src_abs.starts_with(&dst_abs) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot overwrite a folder that contains the source",
        ));
    }
    Ok(())
}

/// Replace the existing entry at `dst` with a copy of `src`.
///
/// A directory is replaced as a whole (its old contents are not merged).
/// The copy is made under a temporary name first and swapped in with
/// renames, so the existing entry survives if copying fails.
pub fn overwrite_entry(copier: &mut Copier, src: &Path, dst: &Path) -> io::Result<()> {
    let fs = copier.dst;
    if copier.same_fs {
        check_overwrite(fs, src, dst)?;
    }

    let staged = staging_name(fs, dst, "new");
    copier.copied.clear();
    if let Err(e) = copier.copy(src, &staged) {
        let _ = remove_entry(fs, &staged);
        return Err(e);
    }
    let backup = staging_name(fs, dst, "old");
    if let Err(e) = fs.rename(dst, &backup) {
        let _ = remove_entry(fs, &staged);
        return Err(e);
    }
    if let Err(e) = fs.rename(&staged, dst) {
        let _ = fs.rename(&backup, dst);
        let _ = remove_entry(fs, &staged);
        return Err(e);
    }
    remove_entry(fs, &backup)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::LocalFs;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn item(src: &str, is_dir: bool, same: bool) -> PasteItem {
        let src = PathBuf::from(src);
        PasteItem {
            file_name: src.file_name().unwrap().to_os_string(),
            src,
            is_dir,
            same_location: same,
        }
    }

    fn on_disk(names: &'static [&'static str]) -> impl Fn(&Path) -> bool {
        move |p: &Path| names.iter().any(|n| Path::new("/dst").join(n) == p)
    }

    /// Calls `act` at each report (counted from 1); cancels at `stop`.
    struct Meddle<F: FnMut(usize)> {
        n: usize,
        stop: usize,
        act: F,
    }

    impl<F: FnMut(usize)> crate::progress::Progress for Meddle<F> {
        fn update(&mut self, _: &crate::progress::Status) -> bool {
            self.n += 1;
            (self.act)(self.n);
            self.n < self.stop
        }
    }

    #[test]
    fn temporary_names_stay_short_whatever_the_name() {
        for name in ["a".repeat(250), "日本語のながい名前".repeat(9) + "ab"] {
            assert!(name.len() > 240 && name.len() <= 255, "{}", name.len());
            let dst = Path::new("/d").join(&name);
            for tag in ["part", "new", "old"] {
                let t = crate::fs_utils::temp_name(&dst, tag);
                let t = t.file_name().unwrap().to_str().unwrap();
                assert!(t.len() <= 120, "{t}");
                assert!(t.starts_with(&format!(".{}", &name[..3])));
            }
        }
    }

    #[test]
    fn names_near_the_longest_are_copied_and_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        // 250 bytes in ASCII; 245 in Japanese (three bytes a character).
        let names = ["a".repeat(250), "日本語のながい名前".repeat(9) + "ab"];
        for (i, name) in names.iter().enumerate() {
            let src = tmp.path().join(format!("src{i}"));
            let out = tmp.path().join(format!("out{i}"));
            fs::create_dir_all(src.join(name)).unwrap();
            fs::create_dir(&out).unwrap();
            fs::write(src.join(name).join(name), "1").unwrap();
            // Whole folder, through part files, with a progress; then
            // again over it (an overwrite: staged under temporary names).
            for (same_fs, local) in [(true, true), (false, false)] {
                let mut going = Meddle {
                    n: 0,
                    stop: usize::MAX,
                    act: |_| {},
                };
                let mut copier = Copier {
                    progress: Some(&mut going),
                    ..Copier::new(&LocalFs, &LocalFs, same_fs, local)
                };
                let steps = vec![Step::Overwrite {
                    src: src.join(name),
                    dst: out.join(name),
                }];
                let first = vec![Step::Copy {
                    src: src.join(name),
                    dst: out.join(name),
                }];
                let steps = match out.join(name).exists() {
                    true => steps,
                    false => first,
                };
                let report = execute(&mut copier, steps, Vec::new(), false);
                assert_eq!(report.pasted, 1, "{:?}", report.failures);
            }
            assert_eq!(fs::read_to_string(out.join(name).join(name)).unwrap(), "1");
            let left: Vec<_> = fs::read_dir(&out).unwrap().collect();
            assert_eq!(left.len(), 1, "no temporary names left");
        }
    }

    #[test]
    fn a_cancelled_copy_removes_what_it_made_and_nothing_else() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("d"), tmp.path().join("out/d"));
        fs::create_dir_all(&src).unwrap();
        fs::create_dir(tmp.path().join("out")).unwrap();
        fs::write(src.join("f1"), "1").unwrap();
        fs::write(src.join("f2"), "2").unwrap();
        let mine = dst.join("mine.txt");
        let mut progress = Meddle {
            n: 0,
            stop: 2,
            // The user saves a file into the folder being copied.
            act: |n| {
                if n == 2 {
                    fs::write(&mine, "mine").unwrap();
                }
            },
        };
        let mut copier = Copier {
            progress: Some(&mut progress),
            ..Copier::new(&LocalFs, &LocalFs, true, true)
        };
        assert!(copy_to_free(&mut copier, &src, &dst).is_err());
        let left: Vec<_> = fs::read_dir(&dst)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["mine.txt"], "the copied file is gone, theirs stays");
        assert_eq!(fs::read_to_string(&mine).unwrap(), "mine");
        assert!(src.join("f1").exists() && src.join("f2").exists());
    }

    #[test]
    fn a_move_by_copying_keeps_what_appeared_in_the_source_meanwhile() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("d"), tmp.path().join("out/d"));
        fs::create_dir_all(&src).unwrap();
        fs::create_dir(tmp.path().join("out")).unwrap();
        fs::write(src.join("f1"), "1").unwrap();
        fs::write(src.join("f2"), "2").unwrap();
        let new = src.join("new.txt");
        let mut progress = Meddle {
            n: 0,
            stop: usize::MAX,
            // Listed already: the new file is not copied.
            act: |n| {
                if n == 1 {
                    fs::write(&new, "new").unwrap();
                }
            },
        };
        // Across filesystems: copied, then the source removed.
        let mut copier = Copier {
            progress: Some(&mut progress),
            moving: true,
            ..Copier::new(&LocalFs, &LocalFs, false, false)
        };
        let err = move_to_free(&mut copier, &src, &dst).unwrap_err();
        assert!(err.to_string().contains("new or edited entries"), "{err}");
        assert!(copier.kept_in_source, "recorded as moved in part");
        assert_eq!(fs::read_to_string(dst.join("f1")).unwrap(), "1");
        assert_eq!(fs::read_to_string(dst.join("f2")).unwrap(), "2");
        assert!(!src.join("f1").exists() && !src.join("f2").exists());
        assert_eq!(fs::read_to_string(&new).unwrap(), "new");
    }

    #[test]
    fn a_paste_reports_a_move_done_in_part_for_undo() {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("out");
        let (d, e) = (tmp.path().join("d"), tmp.path().join("e"));
        for dir in [&d, &e, &out] {
            fs::create_dir_all(dir).unwrap();
            fs::write(dir.join("f"), "f").unwrap();
        }
        let new = d.join("new.txt");
        let mut progress = Meddle {
            n: 0,
            stop: usize::MAX,
            act: |n| {
                if n == 1 {
                    fs::write(&new, "new").unwrap();
                }
            },
        };
        let mut copier = Copier {
            progress: Some(&mut progress),
            moving: true,
            ..Copier::new(&LocalFs, &LocalFs, false, false)
        };
        let steps = vec![
            Step::Copy {
                src: d.clone(),
                dst: out.join("d"),
            },
            Step::Copy {
                src: e.clone(),
                dst: out.join("e"),
            },
        ];
        let report = execute(&mut copier, steps, Vec::new(), true);
        assert_eq!(report.partly, vec![(d.clone(), out.join("d"), false)]);
        assert_eq!(report.done, vec![(e.clone(), out.join("e"), false)]);
        assert_eq!(report.failures.len(), 1);
        // The next item starts afresh.
        assert!(!copier.kept_in_source);
        let fs: std::sync::Arc<dyn Fs> = std::sync::Arc::new(LocalFs);
        let actions = crate::actions::paste_actions(&report, true, &fs, &fs, false, true);
        assert_eq!(actions.len(), 2);
    }

    #[test]
    fn a_move_by_copying_keeps_a_file_edited_after_it_was_listed() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("d"), tmp.path().join("out/d"));
        fs::create_dir_all(&src).unwrap();
        fs::create_dir(tmp.path().join("out")).unwrap();
        fs::write(src.join("f1"), "1").unwrap();
        fs::write(src.join("f2"), "2").unwrap();
        let (f1, f2) = (src.join("f1"), src.join("f2"));
        let mut progress = Meddle {
            n: 0,
            stop: usize::MAX,
            // An editor saves both while the move runs (one is copied
            // already, the other was listed before).
            act: |n| {
                if n == 2 {
                    fs::write(&f1, "edited").unwrap();
                    fs::write(&f2, "edited").unwrap();
                }
            },
        };
        let mut copier = Copier {
            progress: Some(&mut progress),
            moving: true,
            ..Copier::new(&LocalFs, &LocalFs, false, false)
        };
        let err = move_to_free(&mut copier, &src, &dst).unwrap_err();
        assert!(err.to_string().contains("new or edited entries"), "{err}");
        // The edits are not lost: the files stay where they were.
        assert_eq!(fs::read_to_string(src.join("f1")).unwrap(), "edited");
        assert_eq!(fs::read_to_string(src.join("f2")).unwrap(), "edited");
    }

    #[test]
    fn a_file_is_written_under_a_part_name_until_it_is_complete() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, dst) = (tmp.path().join("f"), tmp.path().join("g"));
        fs::write(&src, "data").unwrap();
        let seen = std::cell::RefCell::new(Vec::new());
        struct Watch<'a>(&'a std::cell::RefCell<Vec<Option<PathBuf>>>);
        impl crate::progress::Progress for Watch<'_> {
            fn update(&mut self, _: &crate::progress::Status) -> bool {
                true
            }
            fn writing(&mut self, part: Option<&Path>) {
                self.0.borrow_mut().push(part.map(Path::to_path_buf));
            }
        }
        for (same_fs, local) in [(true, true), (false, false)] {
            let _ = fs::remove_file(&dst);
            seen.borrow_mut().clear();
            let mut watch = Watch(&seen);
            let mut copier = Copier {
                progress: Some(&mut watch),
                ..Copier::new(&LocalFs, &LocalFs, same_fs, local)
            };
            copy_to_free(&mut copier, &src, &dst).unwrap();
            let seen = seen.borrow();
            let part = seen[0].clone().unwrap();
            assert!(part
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".g.kura-part-"));
            assert_eq!(seen[1], None);
            assert!(!part.exists());
            assert_eq!(fs::read_to_string(&dst).unwrap(), "data");
        }
    }

    fn copy(src: &str, dst: &str) -> Step {
        Step::Copy {
            src: src.into(),
            dst: dst.into(),
        }
    }

    #[test]
    fn no_conflicts_plans_plain_copies() {
        let exists = on_disk(&[]);
        let mut p = Planner::new(
            vec![item("/a/x.txt", false, false), item("/a/d", true, false)],
            "/dst".into(),
        );
        assert!(p.next_conflict(&exists).is_none());
        assert_eq!(
            p.into_steps(),
            vec![copy("/a/x.txt", "/dst/x.txt"), copy("/a/d", "/dst/d")]
        );
    }

    #[test]
    fn conflict_stops_and_each_answer_is_applied() {
        let exists = on_disk(&["a.txt", "b.txt", "c.txt"]);
        let mut p = Planner::new(
            vec![
                item("/s/a.txt", false, false),
                item("/s/b.txt", false, false),
                item("/s/c.txt", false, false),
                item("/s/new.txt", false, false),
            ],
            "/dst".into(),
        );
        assert_eq!(p.next_conflict(&exists).unwrap().src, Path::new("/s/a.txt"));
        p.resolve(Resolution::Overwrite, false, &exists);
        assert_eq!(p.next_conflict(&exists).unwrap().src, Path::new("/s/b.txt"));
        assert_eq!(p.progress(), (2, 4));
        p.resolve(Resolution::Skip, false, &exists);
        assert_eq!(p.next_conflict(&exists).unwrap().src, Path::new("/s/c.txt"));
        p.resolve(Resolution::KeepBoth, false, &exists);
        assert!(p.next_conflict(&exists).is_none());
        assert_eq!(
            p.into_steps(),
            vec![
                Step::Overwrite {
                    src: "/s/a.txt".into(),
                    dst: "/dst/a.txt".into()
                },
                Step::Skip {
                    src: "/s/b.txt".into()
                },
                copy("/s/c.txt", "/dst/c (copy).txt"),
                copy("/s/new.txt", "/dst/new.txt"),
            ]
        );
    }

    #[test]
    fn apply_to_all_resolves_remaining_conflicts_silently() {
        let exists = on_disk(&["a", "b", "c"]);
        let mut p = Planner::new(
            vec![
                item("/s/a", false, false),
                item("/s/b", false, false),
                item("/s/c", false, false),
            ],
            "/dst".into(),
        );
        assert!(p.next_conflict(&exists).is_some());
        p.resolve(Resolution::Skip, true, &exists);
        assert!(p.next_conflict(&exists).is_none());
        assert!(p
            .into_steps()
            .iter()
            .all(|s| matches!(s, Step::Skip { .. })));
    }

    #[test]
    fn keep_both_avoids_names_on_disk_and_in_batch() {
        // Same name from two different directories, and "a (copy)" exists.
        let exists = on_disk(&["a", "a (copy)"]);
        let mut p = Planner::new(
            vec![item("/s1/a", false, false), item("/s2/a", false, false)],
            "/dst".into(),
        );
        assert!(p.next_conflict(&exists).is_some());
        p.resolve(Resolution::KeepBoth, true, &exists);
        assert!(p.next_conflict(&exists).is_none());
        assert_eq!(
            p.into_steps(),
            vec![
                copy("/s1/a", "/dst/a (copy 2)"),
                copy("/s2/a", "/dst/a (copy 3)"),
            ]
        );
    }

    #[test]
    fn same_name_twice_in_batch_conflicts_with_itself() {
        let exists = on_disk(&[]);
        let mut p = Planner::new(
            vec![item("/s1/a", false, false), item("/s2/a", false, false)],
            "/dst".into(),
        );
        let second = p.next_conflict(&exists).unwrap();
        assert_eq!(second.src, Path::new("/s2/a"));
        p.resolve(Resolution::KeepBoth, false, &exists);
        assert_eq!(
            p.into_steps(),
            vec![copy("/s1/a", "/dst/a"), copy("/s2/a", "/dst/a (copy)")]
        );
    }

    #[test]
    fn same_location_keeps_both_without_asking() {
        let exists = on_disk(&["a.txt"]);
        let mut p = Planner::new(vec![item("/dst/a.txt", false, true)], "/dst".into());
        assert!(p.next_conflict(&exists).is_none());
        assert_eq!(
            p.into_steps(),
            vec![copy("/dst/a.txt", "/dst/a (copy).txt")]
        );
    }

    #[test]
    fn same_location_numbering_avoids_batch_names() {
        let exists = on_disk(&["a.txt"]);
        let mut p = Planner::new(
            vec![
                item("/dst/a.txt", false, true),
                item("/dst/a.txt", false, true),
            ],
            "/dst".into(),
        );
        assert!(p.next_conflict(&exists).is_none());
        assert_eq!(
            p.into_steps(),
            vec![
                copy("/dst/a.txt", "/dst/a (copy).txt"),
                copy("/dst/a.txt", "/dst/a (copy 2).txt"),
            ]
        );
    }

    #[test]
    fn conflict_keys() {
        use ConflictChoice::*;
        use Resolution::*;
        assert_eq!(
            conflict_choice(KeyCode::Char('o')),
            Some(Resolve(Overwrite, false))
        );
        assert_eq!(
            conflict_choice(KeyCode::Char('S')),
            Some(Resolve(Skip, true))
        );
        assert_eq!(
            conflict_choice(KeyCode::Char('b')),
            Some(Resolve(KeepBoth, false))
        );
        assert_eq!(conflict_choice(KeyCode::Esc), Some(Cancel));
        assert_eq!(conflict_choice(KeyCode::Char('x')), None);
    }

    #[test]
    fn report_message_names_failed_item_and_counts() {
        let report = PasteReport {
            pasted: 2,
            skipped: 0,
            failures: vec![(
                PathBuf::from("/very/long/path/broken.txt"),
                io::Error::new(io::ErrorKind::NotFound, "No such file or directory"),
            )],
            cancelled: false,
            done: vec![],
            partly: vec![],
            left: vec![],
            left_host: None,
        };
        assert_eq!(
            report.message(),
            (
                false,
                "No such file or directory: broken.txt (pasted 2, failed 1)".to_string()
            )
        );
        let ok = PasteReport {
            pasted: 3,
            skipped: 1,
            failures: vec![],
            cancelled: false,
            done: vec![],
            partly: vec![],
            left: vec![],
            left_host: None,
        };
        assert_eq!(
            ok.message(),
            (true, "Pasted 3 item(s), skipped 1".to_string())
        );
        let stopped = PasteReport {
            cancelled: true,
            ..ok
        };
        assert_eq!(
            stopped.message(),
            (false, "Paste cancelled (pasted 3, skipped 1)".to_string())
        );
    }

    #[test]
    fn report_message_for_copy_and_move() {
        let to = "~/proj/docs".to_string();
        let ok = PasteReport {
            pasted: 3,
            ..PasteReport::default()
        };
        assert_eq!(
            ok.message_for(&Transfer::Move { to: to.clone() }),
            (true, "Moved 3 item(s) to ~/proj/docs".to_string())
        );
        assert_eq!(
            ok.message_for(&Transfer::Copy { to: to.clone() }),
            (true, "Copied 3 item(s) to ~/proj/docs".to_string())
        );
        let failed = PasteReport {
            pasted: 1,
            failures: vec![(
                PathBuf::from("/s/x"),
                io::Error::new(io::ErrorKind::PermissionDenied, "Permission denied"),
            )],
            ..PasteReport::default()
        };
        assert_eq!(
            failed.message_for(&Transfer::Move { to: to.clone() }),
            (
                false,
                "Permission denied: x (moved 1, failed 1)".to_string()
            )
        );
        let stopped = PasteReport {
            cancelled: true,
            ..PasteReport::default()
        };
        assert_eq!(
            stopped.message_for(&Transfer::Copy { to }),
            (false, "Copy cancelled (copied 0)".to_string())
        );
    }

    #[test]
    fn move_renames_and_refuses_to_replace_a_folder_holding_the_source() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("sub/inner/sub")).unwrap();
        fs::write(tmp.path().join("sub/inner/sub/f"), "keep").unwrap();
        fs::write(tmp.path().join("x"), "x").unwrap();
        let mut copier = Copier::within(&LocalFs);
        let err = move_overwriting(
            &mut copier,
            &tmp.path().join("sub/inner/sub"),
            &tmp.path().join("sub"),
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(tmp.path().join("sub/inner/sub/f").exists());

        move_to_free(&mut copier, &tmp.path().join("x"), &tmp.path().join("y")).unwrap();
        assert!(!tmp.path().join("x").exists());
        assert_eq!(fs::read_to_string(tmp.path().join("y")).unwrap(), "x");
        // A destination that appeared meanwhile is not replaced.
        fs::write(tmp.path().join("x"), "new").unwrap();
        assert!(move_to_free(&mut copier, &tmp.path().join("x"), &tmp.path().join("y")).is_err());
        assert_eq!(fs::read_to_string(tmp.path().join("y")).unwrap(), "x");
    }

    #[test]
    fn execute_overwrites_skips_and_reports_each_item() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("a.txt"), "new").unwrap();
        fs::write(src.join("b.txt"), "new").unwrap();
        fs::write(dst.join("a.txt"), "old").unwrap();
        fs::write(dst.join("b.txt"), "old").unwrap();

        let steps = vec![
            Step::Overwrite {
                src: src.join("a.txt"),
                dst: dst.join("a.txt"),
            },
            Step::Skip {
                src: src.join("b.txt"),
            },
            Step::Copy {
                src: src.join("missing.txt"),
                dst: dst.join("missing.txt"),
            },
        ];
        let report = execute(&mut Copier::within(&LocalFs), steps, vec![], false);
        assert_eq!(fs::read_to_string(dst.join("a.txt")).unwrap(), "new");
        assert_eq!(fs::read_to_string(dst.join("b.txt")).unwrap(), "old");
        assert_eq!((report.pasted, report.skipped), (1, 1));
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].0, src.join("missing.txt"));
        // No staging leftovers.
        assert_eq!(fs::read_dir(&dst).unwrap().count(), 2);
    }

    #[test]
    fn copy_step_refuses_to_replace_entry_that_appeared() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("s"), "new").unwrap();
        fs::write(tmp.path().join("d"), "old").unwrap();
        let report = execute(
            &mut Copier::within(&LocalFs),
            vec![Step::Copy {
                src: tmp.path().join("s"),
                dst: tmp.path().join("d"),
            }],
            vec![],
            false,
        );
        assert_eq!(report.failures.len(), 1);
        assert_eq!(fs::read_to_string(tmp.path().join("d")).unwrap(), "old");
    }

    #[test]
    fn overwrite_replaces_directory_as_a_whole() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src/d");
        let dst = tmp.path().join("dst/d");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("new"), "1").unwrap();
        fs::write(dst.join("old"), "1").unwrap();
        overwrite_entry(&mut Copier::within(&LocalFs), &src, &dst).unwrap();
        assert!(dst.join("new").exists());
        assert!(!dst.join("old").exists());
        assert_eq!(fs::read_dir(tmp.path().join("dst")).unwrap().count(), 1);
    }

    #[test]
    fn overwrite_file_with_directory_and_back() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path().join("s/x")).unwrap();
        fs::create_dir_all(tmp.path().join("d")).unwrap();
        fs::write(tmp.path().join("d/x"), "file").unwrap();
        overwrite_entry(
            &mut Copier::within(&LocalFs),
            &tmp.path().join("s/x"),
            &tmp.path().join("d/x"),
        )
        .unwrap();
        assert!(tmp.path().join("d/x").is_dir());

        fs::create_dir_all(tmp.path().join("s2")).unwrap();
        fs::write(tmp.path().join("s2/x"), "file").unwrap();
        overwrite_entry(
            &mut Copier::within(&LocalFs),
            &tmp.path().join("s2/x"),
            &tmp.path().join("d/x"),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(tmp.path().join("d/x")).unwrap(), "file");
    }

    #[test]
    fn overwrite_folder_containing_source_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        // Paste /t/sub/inner/sub into /t: the target /t/sub contains the source.
        let src = tmp.path().join("sub/inner/sub");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("f"), "keep").unwrap();
        let err = overwrite_entry(&mut Copier::within(&LocalFs), &src, &tmp.path().join("sub"))
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read_to_string(src.join("f")).unwrap(), "keep");
    }

    #[test]
    fn overwrite_symlink_replaces_link_not_target() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("target.txt");
        fs::write(&target, "target").unwrap();
        fs::create_dir(tmp.path().join("d")).unwrap();
        symlink(&target, tmp.path().join("d/x")).unwrap();
        fs::create_dir(tmp.path().join("s")).unwrap();
        fs::write(tmp.path().join("s/x"), "new").unwrap();
        overwrite_entry(
            &mut Copier::within(&LocalFs),
            &tmp.path().join("s/x"),
            &tmp.path().join("d/x"),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "target");
        let meta = fs::symlink_metadata(tmp.path().join("d/x")).unwrap();
        assert!(meta.is_file());
        assert_eq!(fs::read_to_string(tmp.path().join("d/x")).unwrap(), "new");
    }

    #[test]
    fn failed_overwrite_keeps_existing_entry() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("d")).unwrap();
        fs::write(tmp.path().join("d/x"), "old").unwrap();
        let err = overwrite_entry(
            &mut Copier::within(&LocalFs),
            &tmp.path().join("missing/x"),
            &tmp.path().join("d/x"),
        );
        assert!(err.is_err());
        assert_eq!(fs::read_to_string(tmp.path().join("d/x")).unwrap(), "old");
        assert_eq!(fs::read_dir(tmp.path().join("d")).unwrap().count(), 1);
    }
}
