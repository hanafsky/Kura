use std::{
    cmp::Reverse,
    ffi::{OsStr, OsString},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use crate::i18n::Tr;
use crate::progress::{cancelled, Progress, Status};
use crate::vfs::{Entry, FileKind, Fs, Metadata};

/// Criteria for sorting the file list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortBy {
    Modified,
    Created,
    Size,
    Name,
    Extension,
}

impl SortBy {
    /// Short name shown in the pane title.
    pub fn label(self) -> &'static str {
        match self {
            SortBy::Modified => "mtime",
            SortBy::Created => "ctime",
            SortBy::Size => "size",
            SortBy::Name => "name",
            SortBy::Extension => "ext",
        }
    }

    /// Whether the normal (not reversed) order is descending: largest
    /// first for sizes, ascending (oldest / A first) for the rest.
    fn descending(self) -> bool {
        self == SortBy::Size
    }
}

/// Sort options in the popup, in row order, with their labels.
pub const SORT_OPTIONS: &[(SortBy, Tr)] = &[
    (SortBy::Modified, Tr::new("Last modified date", "更新日時")),
    (SortBy::Created, Tr::new("Creation date", "作成日時")),
    (SortBy::Size, Tr::new("File size", "サイズ")),
    (SortBy::Name, Tr::new("Alphabetical", "名前")),
    (SortBy::Extension, Tr::new("Extension", "拡張子")),
];

/// Rows of the sort popup: the sort options plus the "Reverse order" and
/// "Directories first" toggles.
pub const SORT_MENU_ROWS: usize = SORT_OPTIONS.len() + 2;

/// Row of the "Reverse order" toggle in the sort popup.
pub const REVERSE_ROW: usize = SORT_OPTIONS.len();

/// Row of the "Directories first" toggle in the sort popup (the last row).
pub const DIRS_FIRST_ROW: usize = SORT_OPTIONS.len() + 1;

/// The order shown in the pane title, e.g. `mtime ↑` (oldest first) or
/// `size ↓` (largest first). The arrow is the direction the list actually
/// runs in: `↑` ascending (A to Z, old to new, small to large), `↓`
/// descending. `None` (the default listing) is by name.
pub fn sort_indicator(sort: Option<SortBy>, reverse: bool) -> String {
    let by = sort.unwrap_or(SortBy::Name);
    let arrow = if by.descending() == reverse {
        '↑'
    } else {
        '↓'
    };
    format!("{} {arrow}", by.label())
}

/// The extension used by [`SortBy::Extension`]: the part after the last
/// `.`, lowercased. Names without one (and names like `.gitignore` that
/// only start with a `.`) give an empty string, so they come first.
fn sort_extension(name: &OsStr) -> String {
    Path::new(name)
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// Order a directory listing. Entries are first ordered by name (byte
/// order, the default listing), then stably by `sort`, then reversed if
/// `reverse` is set, then directories are moved before files if
/// `dirs_first` is set (so directories and files are each reversed).
pub fn sort_entries(items: &mut [Entry], sort: Option<SortBy>, reverse: bool, dirs_first: bool) {
    items.sort_by(|a, b| a.file_name().cmp(b.file_name()));
    match sort {
        None => {}
        Some(SortBy::Modified) => {
            items.sort_by_key(|e| e.modified().unwrap_or(UNIX_EPOCH));
        }
        Some(SortBy::Created) => {
            items.sort_by_key(|e| e.created().unwrap_or(UNIX_EPOCH));
        }
        Some(SortBy::Size) => items.sort_by_key(|e| Reverse(e.len())),
        Some(SortBy::Name) => items.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase()),
        Some(SortBy::Extension) => items.sort_by_cached_key(|e| {
            let name = e.file_name();
            (sort_extension(name), name.to_string_lossy().to_lowercase())
        }),
    }
    if reverse {
        items.reverse();
    }
    if dirs_first {
        // Follows symlinks, like opening an entry does.
        items.sort_by_key(|e| !e.is_dir);
    }
}

/// Apply the chosen sort order to the given pane. The order is kept by
/// later refreshes; the cursor and marks stay on the same files.
pub fn apply_sort(pane: &mut crate::app::Pane, by: SortBy) {
    pane.sort = Some(by);
    pane.resort();
}

/// Where [`find_match_by`] looks for the next match, relative to the cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchFrom {
    /// The cursor row first, then the rows after it (typing a query).
    Here,
    /// The rows after the cursor (`n`).
    Next,
    /// The rows before the cursor, going up (`N`).
    Prev,
}

/// Find the entry whose name `is_match` (the search query, see
/// [`crate::migemo::Search`]), starting from `cursor` in the given
/// direction. The whole list is searched: the search wraps around past the
/// last (or first) entry.
pub fn find_match_by<S: AsRef<str>>(
    names: &[S],
    cursor: usize,
    from: SearchFrom,
    is_match: impl Fn(&str) -> bool,
) -> Option<usize> {
    if names.is_empty() {
        return None;
    }
    let total = names.len();
    let cursor = cursor.min(total - 1);
    let matches = |idx: usize| is_match(names[idx].as_ref());
    match from {
        SearchFrom::Here => (0..total)
            .map(|i| (cursor + i) % total)
            .find(|&i| matches(i)),
        SearchFrom::Next => (1..=total)
            .map(|i| (cursor + i) % total)
            .find(|&i| matches(i)),
        SearchFrom::Prev => (1..=total)
            .map(|i| (cursor + total - i) % total)
            .find(|&i| matches(i)),
    }
}

/// Build the `n`-th "copy" variant of a file name: `name (copy).ext` for
/// `n == 1`, `name (copy n).ext` for `n >= 2`. Directories keep their whole
/// name as the stem (`dir.d (copy)`).
pub fn copy_name(file_name: &OsStr, is_dir: bool, n: usize) -> OsString {
    let (stem, ext) = if is_dir {
        (file_name, None)
    } else {
        split_extension(file_name)
    };
    let mut out = OsString::from(stem);
    if n <= 1 {
        out.push(" (copy)");
    } else {
        out.push(format!(" (copy {n})"));
    }
    if let Some(ext) = ext {
        out.push(".");
        out.push(ext);
    }
    out
}

/// Compression suffixes that form a single extension together with `.tar`.
const TAR_COMPRESSIONS: &[&str] = &["gz", "bz2", "xz", "zst", "lz4", "lz", "lzma", "z", "br"];

/// Split a file name into stem and extension at the last `.`, except that
/// common double extensions such as `.tar.gz` are kept together.
fn split_extension(file_name: &OsStr) -> (&OsStr, Option<OsString>) {
    let as_path = Path::new(file_name);
    let stem = as_path.file_stem().unwrap_or(file_name);
    let Some(ext) = as_path.extension() else {
        return (stem, None);
    };
    let inner = Path::new(stem);
    let is_tar = inner
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|e| e.eq_ignore_ascii_case("tar"));
    let is_compression = ext
        .to_str()
        .is_some_and(|e| TAR_COMPRESSIONS.iter().any(|c| e.eq_ignore_ascii_case(c)));
    if is_tar && is_compression {
        if let (Some(base), Some(tar)) = (inner.file_stem(), inner.extension()) {
            let mut double = OsString::from(tar);
            double.push(".");
            double.push(ext);
            return (base, Some(double));
        }
    }
    (stem, Some(ext.to_os_string()))
}

/// Decide where a pasted entry named `file_name` should land in `dst_dir`.
///
/// `same_location` tells whether the source already lives at
/// `dst_dir/file_name`. In that case the first free `(copy)` / `(copy n)`
/// name is chosen using `exists`; otherwise the plain name is returned.
/// Pure function: no filesystem access besides the injected `exists`.
#[expect(
    clippy::expect_used,
    clippy::maybe_infinite_iter,
    reason = "numbers run out long after names that exist"
)]
pub fn paste_destination(
    file_name: &OsStr,
    dst_dir: &Path,
    is_dir: bool,
    same_location: bool,
    exists: impl Fn(&Path) -> bool,
) -> PathBuf {
    if !same_location {
        return dst_dir.join(file_name);
    }
    (1..)
        .map(|n| dst_dir.join(copy_name(file_name, is_dir, n)))
        .find(|p| !exists(p))
        .expect("an unused copy name always exists")
}

/// Resolve `path` to an absolute path without requiring the final component
/// to exist (its parent must exist).
fn canonicalize_lenient(fs: &dyn Fs, path: &Path) -> io::Result<PathBuf> {
    match fs.canonicalize(path) {
        Ok(p) => Ok(p),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
            let parent = fs.canonicalize(parent.unwrap_or(Path::new(".")))?;
            match path.file_name() {
                Some(name) => Ok(parent.join(name)),
                None => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

/// Whether `src` (an existing entry) and `dst_dir/file_name` refer to the
/// same location on `fs`.
pub fn is_same_location(fs: &dyn Fs, src: &Path, dst_dir: &Path) -> io::Result<bool> {
    let (Some(parent), Some(_)) = (src.parent(), src.file_name()) else {
        return Ok(false);
    };
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    Ok(fs.canonicalize(parent)? == fs.canonicalize(dst_dir)?)
}

/// Copy a single entry (file, directory or symlink) from `src` to `dst` on
/// `fs`. Symlinks are never followed; they are recreated as links.
pub fn copy_entry(fs: &dyn Fs, src: &Path, dst: &Path) -> io::Result<()> {
    let meta = fs.symlink_metadata(src)?;
    match meta.kind {
        FileKind::Symlink => copy_symlink(fs, src, dst),
        FileKind::Dir => copy_dir_recursively(fs, src, dst),
        FileKind::File => {
            if canonicalize_lenient(fs, src)? == canonicalize_lenient(fs, dst)? {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "cannot copy a file onto itself",
                ));
            }
            fs.copy_file(src, dst)
        }
    }
}

fn copy_symlink(fs: &dyn Fs, src: &Path, dst: &Path) -> io::Result<()> {
    let target = fs.read_link(src)?;
    fs.symlink(&target, dst)
}

/// Recursively copy a directory without following symlinks.
///
/// Fails with `InvalidInput` if `dst` is `src` itself or lies inside it,
/// which would otherwise recurse forever.
pub fn copy_dir_recursively(fs: &dyn Fs, src: &Path, dst: &Path) -> io::Result<()> {
    let src_abs = fs.canonicalize(src)?;
    let dst_abs = canonicalize_lenient(fs, dst)?;
    if dst_abs.starts_with(&src_abs) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot copy a folder into itself",
        ));
    }
    copy_dir_inner(fs, src, dst)
}

fn copy_dir_inner(fs: &dyn Fs, src: &Path, dst: &Path) -> io::Result<()> {
    // Like `create_dir_all` for the one level whose parent exists.
    match fs.create_dir(dst) {
        Err(e) if !(e.kind() == io::ErrorKind::AlreadyExists && fs.is_dir(dst)) => return Err(e),
        _ => {}
    }
    // An entry that cannot be read stops the copy, so nothing goes missing
    // without the user knowing.
    for entry in fs.read_dir_all(src)? {
        let entry = entry?;
        let path = entry.path();
        let dst_path = dst.join(entry.file_name());
        let kind = match &entry.meta {
            Some(m) => m.kind,
            None => fs.symlink_metadata(path)?.kind,
        };
        match kind {
            FileKind::Symlink => copy_symlink(fs, path, &dst_path)?,
            FileKind::Dir => copy_dir_inner(fs, path, &dst_path)?,
            FileKind::File => fs.copy_file(path, &dst_path)?,
        }
    }
    Ok(())
}

/// Bytes read and written at a time by [`Copier`] (between progress
/// reports).
const STREAM_BUF: usize = 256 * 1024;

/// An entry a [`Copier`] copied, as it was when copied.
pub struct Copied {
    pub path: PathBuf,
    pub dir: bool,
    /// A file's size and modification time when it was listed, before
    /// it was copied: a move leaves it if it changed since (edited
    /// meanwhile, the copy may lack the change).
    pub stamp: (u64, Option<std::time::SystemTime>),
}

/// Copies entries for a paste: within one filesystem, or from one to
/// another (local ⇔ ssh host), optionally reporting progress.
pub struct Copier<'a> {
    pub src: &'a dyn Fs,
    pub dst: &'a dyn Fs,
    /// `src` and `dst` are the same filesystem (paths of one are valid on
    /// the other).
    pub same_fs: bool,
    /// Told how the copy goes; can cancel it. Without it a copy within
    /// one filesystem uses [`Fs::copy_file`] (`fs::copy` locally).
    pub progress: Option<&'a mut dyn Progress>,
    /// The pasted entry being copied (1-based) and how many there are.
    pub item: usize,
    pub items: usize,
    /// The copy is part of a move (the progress says `Moving`).
    pub moving: bool,
    /// Both sides are the local filesystem: with a [`Copier::progress`],
    /// each file is still copied whole by [`Fs::copy_file`] (`fs::copy`,
    /// which clones on APFS) and reported once, before it is copied. A
    /// copy can then be cancelled between two files, not inside one.
    pub local: bool,
    /// What this copy made at the destination (`true`: a folder), in the
    /// order made: removed again, last first, when the copy fails
    /// ([`crate::paste`]), so that nothing else is touched.
    pub made: Vec<(PathBuf, bool)>,
    /// What was copied from the source, folders before what is in them:
    /// a move removes exactly these, last first.
    pub copied: Vec<Copied>,
    /// The last move by copying left entries in the source (new or
    /// edited meanwhile): moved in part ([`crate::paste`]).
    pub kept_in_source: bool,
    /// What a failed copy could not remove again (the connection went):
    /// unfinished, to be named in the message.
    pub left: Vec<PathBuf>,
    /// Where the entry being copied goes: the only name a file is renamed
    /// to that someone else might take meanwhile (below it, the folders
    /// are this copy's own).
    pub item_dst: PathBuf,
}

impl<'a> Copier<'a> {
    pub fn new(src: &'a dyn Fs, dst: &'a dyn Fs, same_fs: bool, local: bool) -> Self {
        Copier {
            src,
            dst,
            same_fs,
            progress: None,
            item: 0,
            items: 0,
            moving: false,
            local,
            made: Vec::new(),
            copied: Vec::new(),
            kept_in_source: false,
            left: Vec::new(),
            item_dst: PathBuf::new(),
        }
    }

    /// Copies within `fs`, without progress.
    #[cfg(test)]
    pub fn within(fs: &'a dyn Fs) -> Self {
        Copier::new(fs, fs, true, true)
    }

    /// Copy the entry `src` (on [`Copier::src`]) to `dst` (on
    /// [`Copier::dst`]); symlinks are recreated, never followed. A file
    /// left half-written (an error, or the copy was cancelled) is removed.
    pub fn copy(&mut self, src: &Path, dst: &Path) -> io::Result<()> {
        self.item_dst = dst.to_path_buf();
        if self.same_fs && self.progress.is_none() {
            return copy_entry(self.dst, src, dst);
        }
        let meta = self.src.symlink_metadata(src)?;
        if self.same_fs {
            // The same checks as `copy_entry`, before anything is written.
            let fs = self.dst;
            match meta.kind {
                FileKind::Dir => {
                    let src_abs = fs.canonicalize(src)?;
                    if canonicalize_lenient(fs, dst)?.starts_with(&src_abs) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "cannot copy a folder into itself",
                        ));
                    }
                }
                FileKind::File => {
                    if canonicalize_lenient(fs, src)? == canonicalize_lenient(fs, dst)? {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "cannot copy a file onto itself",
                        ));
                    }
                }
                FileKind::Symlink => {}
            }
        }
        self.copy_tree(src, dst, &meta)
    }

    fn copy_tree(&mut self, src: &Path, dst: &Path, meta: &Metadata) -> io::Result<()> {
        match meta.kind {
            FileKind::Symlink | FileKind::File => {
                match meta.kind {
                    FileKind::Symlink => self.dst.symlink(&self.src.read_link(src)?, dst)?,
                    _ => self.copy_file(src, dst, meta)?,
                }
                self.made.push((dst.to_path_buf(), false));
                self.copied.push(Copied {
                    path: src.to_path_buf(),
                    dir: false,
                    stamp: (meta.len, meta.modified),
                });
                Ok(())
            }
            FileKind::Dir => {
                match self.dst.create_dir(dst) {
                    Ok(()) => self.made.push((dst.to_path_buf(), true)),
                    Err(e)
                        if !(e.kind() == io::ErrorKind::AlreadyExists && self.dst.is_dir(dst)) =>
                    {
                        return Err(e)
                    }
                    Err(_) => {}
                }
                self.copied.push(Copied {
                    path: src.to_path_buf(),
                    dir: true,
                    stamp: (0, None),
                });
                // An entry that cannot be read stops the copy.
                for entry in self.src.read_dir_all(src)? {
                    let entry = entry?;
                    let meta = match entry.meta.clone() {
                        Some(m) => m,
                        None => self.src.symlink_metadata(entry.path())?,
                    };
                    self.copy_tree(entry.path(), &dst.join(entry.file_name()), &meta)?;
                }
                Ok(())
            }
        }
    }

    /// Copy a file into a part file next to `dst` ([`part_name`]),
    /// renamed to `dst` once complete: a copy cut short (kura quit before
    /// it stopped) never leaves a file that looks whole.
    fn copy_file(&mut self, src: &Path, dst: &Path, meta: &Metadata) -> io::Result<()> {
        let name = src.file_name().unwrap_or_default().to_string_lossy();
        let part = part_name(dst);
        let local = self.local && self.same_fs;
        if local {
            self.report(&name, 0, 0, false)?;
        }
        if let Some(progress) = self.progress.as_mut() {
            progress.writing(Some(&part));
        }
        let result = match local {
            true => self.dst.copy_file(src, &part),
            false => self.stream(src, &part, &name, meta.len).map(|()| {
                if let Some(mode) = meta.mode {
                    // Best effort, like the permissions `cp` keeps.
                    let _ = self.dst.set_mode(&part, mode);
                }
            }),
        };
        let result = result.and_then(|()| match dst == self.item_dst {
            true => self.dst.rename(&part, dst),
            false => self.dst.rename_in_own(&part, dst),
        });
        if let Some(progress) = self.progress.as_mut() {
            progress.writing(None);
        }
        if result.is_err() {
            self.remove_made(&part, false);
        }
        result
    }

    /// Remove what this copy made, after it failed; what cannot be
    /// removed (the connection went) is [`Copier::left`].
    pub fn remove_made(&mut self, path: &Path, dir: bool) {
        let removed = match dir {
            true => self.dst.remove_dir(path),
            false => self.dst.remove_file(path),
        };
        let gone = |e: &io::Error| e.kind() == io::ErrorKind::NotFound;
        // A folder with something else in it stays, rightly.
        let full = || dir && self.dst.read_dir_all(path).is_ok_and(|l| !l.is_empty());
        if let Err(e) = removed {
            if !gone(&e) && !full() {
                self.left.push(path.to_path_buf());
            }
        }
    }

    fn stream(&mut self, src: &Path, dst: &Path, name: &str, total: u64) -> io::Result<()> {
        self.report(name, 0, total, true)?;
        let mut reader = self.src.open_read(src)?;
        let mut writer = self.dst.create_write(dst)?;
        let mut buf = vec![0; STREAM_BUF];
        let mut done = 0;
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            writer.write_all(&buf[..n])?;
            done += n as u64;
            self.report(name, done, total.max(done), true)?;
        }
        writer.flush()
    }

    fn report(&mut self, name: &str, done: u64, total: u64, sized: bool) -> io::Result<()> {
        let Some(progress) = self.progress.as_mut() else {
            return Ok(());
        };
        let status = Status {
            item: self.item,
            items: self.items,
            name,
            done,
            total,
            sized,
            job: if self.moving {
                crate::progress::Job::Move
            } else {
                crate::progress::Job::Copy
            },
        };
        match progress.update(&status) {
            true => Ok(()),
            false => Err(cancelled()),
        }
    }
}

/// Bytes of an entry's name kept in a temporary name for it: with the
/// rest (about 40 bytes) far below the 255 bytes a name may have.
const NAME_KEPT: usize = 64;

/// The temporary numbers handed out by this kura ([`temp_name`]).
static NEXT_TEMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A name next to `dst` for something not complete yet,
/// `.<name>.kura-<tag>-<pid>-<n>`: the name cut to [`NAME_KEPT`] bytes
/// (at a character), so that the temporary name is never too long where
/// `dst`'s is not; unique in this kura, and as long as no other kura with
/// the same process id writes there, everywhere.
pub fn temp_name(dst: &Path, tag: &str) -> PathBuf {
    let name = dst.file_name().unwrap_or_default().to_string_lossy();
    let mut end = name.len().min(NAME_KEPT);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    let n = NEXT_TEMP.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let pid = std::process::id();
    dst.with_file_name(format!(".{}.kura-{tag}-{pid}-{n}", &name[..end]))
}

/// Where a file is written before it is complete ([`temp_name`]); made
/// with [`Fs::create_write`], which refuses a taken name, so it is not
/// looked up first.
pub fn part_name(dst: &Path) -> PathBuf {
    temp_name(dst, "part")
}

/// Why deleting an entry for good stopped ([`Remover`]).
#[derive(Debug)]
pub enum RemoveStop {
    /// The [`Progress`] said stop (`Esc`). What was removed stays removed.
    Cancelled,
    /// An entry could not be listed or removed; the rest of the entry
    /// being deleted is left in place.
    Failed(io::Error),
}

/// An entry to delete for good: it and everything in it, children before
/// their folder (the order they are removed in). Made by
/// [`Remover::count`].
#[derive(Debug)]
pub struct Doomed {
    entries: Vec<(PathBuf, FileKind)>,
}

/// Deletes entries for good one at a time, so that a long deletion (a
/// large folder on an ssh host) shows its progress and can be cancelled:
/// first [`Remover::count`] every entry to delete (`Counting 1200 …`),
/// then [`Remover::remove`] each (`Deleting 120/3400 …`).
///
/// Symlinks are removed themselves, never followed: whether to go into
/// an entry is decided by its own kind (`lstat`), not its target's.
pub struct Remover<'a> {
    fs: &'a dyn Fs,
    progress: &'a mut dyn Progress,
    /// Entries found so far by [`Remover::count`].
    counted: usize,
    /// Entries removed so far, of `total` (everything counted).
    pub removed: usize,
    pub total: usize,
}

impl<'a> Remover<'a> {
    pub fn new(fs: &'a dyn Fs, progress: &'a mut dyn Progress) -> Self {
        Remover {
            fs,
            progress,
            counted: 0,
            removed: 0,
            total: 0,
        }
    }

    /// List `path` and everything in it, ready to be removed. Nothing is
    /// removed yet.
    pub fn count(&mut self, path: &Path) -> Result<Doomed, RemoveStop> {
        let kind = self
            .fs
            .symlink_metadata(path)
            .map_err(RemoveStop::Failed)?
            .kind;
        let mut entries = Vec::new();
        self.walk(path, kind, &mut entries)?;
        self.total += entries.len();
        Ok(Doomed { entries })
    }

    fn walk(
        &mut self,
        path: &Path,
        kind: FileKind,
        out: &mut Vec<(PathBuf, FileKind)>,
    ) -> Result<(), RemoveStop> {
        self.counted += 1;
        self.report(crate::progress::Job::Count, self.counted, 0, path)?;
        if kind == FileKind::Dir {
            let fail = RemoveStop::Failed;
            for entry in self.fs.read_dir_all(path).map_err(fail)? {
                let entry = entry.map_err(fail)?;
                // The entry itself (`lstat`): a link to a folder is a link.
                let kind = match &entry.meta {
                    Some(m) => m.kind,
                    None => self.fs.symlink_metadata(entry.path()).map_err(fail)?.kind,
                };
                self.walk(entry.path(), kind, out)?;
            }
        }
        out.push((path.to_path_buf(), kind));
        Ok(())
    }

    /// Remove what [`Remover::count`] listed, children first. Stops at the
    /// first entry that cannot be removed, or when cancelled.
    pub fn remove(&mut self, doomed: &Doomed) -> Result<(), RemoveStop> {
        for (path, kind) in &doomed.entries {
            let item = self.removed + 1;
            self.report(crate::progress::Job::Delete, item, self.total, path)?;
            match kind {
                FileKind::Dir => self.fs.remove_dir(path),
                FileKind::File | FileKind::Symlink => self.fs.remove_file(path),
            }
            .map_err(RemoveStop::Failed)?;
            self.removed += 1;
        }
        Ok(())
    }

    fn report(
        &mut self,
        job: crate::progress::Job,
        item: usize,
        items: usize,
        path: &Path,
    ) -> Result<(), RemoveStop> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let status = Status {
            item,
            items,
            name: &name,
            done: 0,
            total: 0,
            sized: false,
            job,
        };
        match self.progress.update(&status) {
            true => Ok(()),
            false => Err(RemoveStop::Cancelled),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::LocalFs;
    use std::fs;

    #[test]
    fn find_match_searches_the_whole_list_and_wraps() {
        fn find_match(
            names: &[&str],
            query: &str,
            cursor: usize,
            from: SearchFrom,
        ) -> Option<usize> {
            let search = crate::migemo::Search::plain(query);
            find_match_by(names, cursor, from, |name| search.is_match(name))
        }
        let names = ["apple", "Banana", "cherry", "grape", "bread"];
        // Typing a query keeps the cursor when it still matches.
        assert_eq!(find_match(&names, "an", 1, SearchFrom::Here), Some(1));
        // Matches before the cursor are found too (wrap-around).
        assert_eq!(find_match(&names, "app", 3, SearchFrom::Here), Some(0));
        assert_eq!(find_match(&names, "AN", 1, SearchFrom::Next), Some(1)); // only match
        assert_eq!(find_match(&names, "r", 2, SearchFrom::Next), Some(3));
        assert_eq!(find_match(&names, "r", 4, SearchFrom::Next), Some(2)); // past the end
        assert_eq!(find_match(&names, "r", 3, SearchFrom::Prev), Some(2));
        assert_eq!(find_match(&names, "r", 2, SearchFrom::Prev), Some(4)); // past the top
        assert_eq!(find_match(&names, "zzz", 0, SearchFrom::Next), None);
        assert_eq!(find_match(&names, "", 0, SearchFrom::Here), None);
        assert_eq!(find_match(&[], "a", 0, SearchFrom::Here), None);
    }
    use std::collections::HashSet;
    use std::os::unix::fs::symlink;

    /// Entries named `names` (a trailing `/` makes a directory), with
    /// sizes from `sizes` (0 when missing) and no times.
    fn entries(names: &[&str], sizes: &[u64]) -> Vec<Entry> {
        names
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let is_dir = n.ends_with('/');
                let meta = Metadata {
                    kind: if is_dir {
                        FileKind::Dir
                    } else {
                        FileKind::File
                    },
                    len: sizes.get(i).copied().unwrap_or(0),
                    modified: None,
                    created: None,
                    mode: None,
                };
                Entry::new(
                    PathBuf::from("/x").join(n.trim_end_matches('/')),
                    Some(meta),
                    is_dir,
                )
            })
            .collect()
    }

    fn sorted(
        names: &[&str],
        sizes: &[u64],
        sort: Option<SortBy>,
        reverse: bool,
        dirs_first: bool,
    ) -> Vec<String> {
        let mut items = entries(names, sizes);
        sort_entries(&mut items, sort, reverse, dirs_first);
        items
            .iter()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn sort_by_extension_groups_names_without_one_first() {
        let names = [
            "b.txt",
            "a.RS",
            "Makefile",
            ".gitignore",
            "c.rs",
            "a.txt",
            "x.tar.gz",
            ".bashrc.bak",
            "README",
        ];
        assert_eq!(
            sorted(&names, &[], Some(SortBy::Extension), false, false),
            [
                // No extension (`.gitignore` only starts with a dot), by name.
                ".gitignore",
                "Makefile",
                "README",
                ".bashrc.bak",
                "x.tar.gz",
                // `RS` and `rs` are the same extension.
                "a.RS",
                "c.rs",
                "a.txt",
                "b.txt",
            ]
        );
    }

    #[test]
    fn sort_by_extension_works_with_dirs_first_and_reverse() {
        let names = ["b.txt", "conf.d/", "a.rs", "src/", "Makefile"];
        let by = Some(SortBy::Extension);
        assert_eq!(
            sorted(&names, &[], by, false, true),
            ["src", "conf.d", "Makefile", "a.rs", "b.txt"]
        );
        assert_eq!(
            sorted(&names, &[], by, true, true),
            ["conf.d", "src", "b.txt", "a.rs", "Makefile"]
        );
        assert_eq!(
            sorted(&names, &[], by, true, false),
            ["b.txt", "a.rs", "conf.d", "src", "Makefile"]
        );
    }

    #[test]
    fn reverse_flips_files_and_directories_separately() {
        let names = ["a", "d/", "c", "b/", "e"];
        let sizes = [1, 0, 3, 0, 2];
        assert_eq!(
            sorted(&names, &sizes, None, false, true),
            ["b", "d", "a", "c", "e"]
        );
        assert_eq!(
            sorted(&names, &sizes, None, true, true),
            ["d", "b", "e", "c", "a"]
        );
        assert_eq!(
            sorted(&names, &sizes, None, true, false),
            ["e", "d", "c", "b", "a"]
        );
        // Size is largest first; reversed, smallest first.
        let size = Some(SortBy::Size);
        assert_eq!(
            sorted(&names, &sizes, size, false, true),
            ["b", "d", "c", "e", "a"]
        );
        assert_eq!(
            sorted(&names, &sizes, size, true, true),
            ["d", "b", "a", "e", "c"]
        );
    }

    #[test]
    fn sort_indicator_shows_the_direction_the_list_runs_in() {
        assert_eq!(sort_indicator(None, false), "name ↑");
        assert_eq!(sort_indicator(None, true), "name ↓");
        assert_eq!(sort_indicator(Some(SortBy::Modified), false), "mtime ↑");
        assert_eq!(sort_indicator(Some(SortBy::Modified), true), "mtime ↓");
        assert_eq!(sort_indicator(Some(SortBy::Created), false), "ctime ↑");
        assert_eq!(sort_indicator(Some(SortBy::Size), false), "size ↓");
        assert_eq!(sort_indicator(Some(SortBy::Size), true), "size ↑");
        assert_eq!(sort_indicator(Some(SortBy::Extension), true), "ext ↓");
    }

    #[test]
    fn copy_name_variants() {
        let n = |s: &str, d, i| copy_name(OsStr::new(s), d, i);
        assert_eq!(n("a.txt", false, 1), "a (copy).txt");
        assert_eq!(n("a.txt", false, 2), "a (copy 2).txt");
        assert_eq!(n("Makefile", false, 1), "Makefile (copy)");
        assert_eq!(n(".bashrc", false, 3), ".bashrc (copy 3)");
        assert_eq!(n("conf.d", true, 1), "conf.d (copy)");
    }

    #[test]
    fn copy_name_keeps_tar_double_extensions() {
        let n = |s: &str, i| copy_name(OsStr::new(s), false, i);
        assert_eq!(n("archive.tar.gz", 1), "archive (copy).tar.gz");
        assert_eq!(n("archive.tar.gz", 2), "archive (copy 2).tar.gz");
        assert_eq!(n("a.tar.bz2", 1), "a (copy).tar.bz2");
        assert_eq!(n("a.tar.xz", 1), "a (copy).tar.xz");
        assert_eq!(n("a.tar.zst", 1), "a (copy).tar.zst");
        assert_eq!(n("a.tar.lz4", 1), "a (copy).tar.lz4");
        assert_eq!(n("A.TAR.GZ", 1), "A (copy).TAR.GZ");
        assert_eq!(n("v1.2.tar.gz", 1), "v1.2 (copy).tar.gz");
    }

    #[test]
    fn copy_name_splits_other_names_at_last_dot() {
        let n = |s: &str| copy_name(OsStr::new(s), false, 1);
        assert_eq!(n("a.tar"), "a (copy).tar");
        assert_eq!(n("a.txt.gz"), "a.txt (copy).gz");
        assert_eq!(n("a.tar.txt"), "a.tar (copy).txt");
        assert_eq!(n("a.gz"), "a (copy).gz");
        assert_eq!(n(".tar.gz"), ".tar (copy).gz");
    }

    #[test]
    fn copy_name_does_not_split_directories() {
        assert_eq!(
            copy_name(OsStr::new("src.tar.gz"), true, 1),
            "src.tar.gz (copy)"
        );
    }

    #[test]
    fn paste_destination_numbers_tar_gz() {
        let taken: HashSet<PathBuf> = ["/d/archive.tar.gz", "/d/archive (copy).tar.gz"]
            .iter()
            .map(PathBuf::from)
            .collect();
        let dst = paste_destination(
            OsStr::new("archive.tar.gz"),
            Path::new("/d"),
            false,
            true,
            |p| taken.contains(p),
        );
        assert_eq!(dst, Path::new("/d/archive (copy 2).tar.gz"));
    }

    #[test]
    fn paste_destination_keeps_name_for_other_dir() {
        let dst = paste_destination(OsStr::new("a.txt"), Path::new("/d"), false, false, |_| true);
        assert_eq!(dst, Path::new("/d/a.txt"));
    }

    #[test]
    fn paste_destination_picks_first_free_copy_name() {
        let taken: HashSet<PathBuf> = ["/d/a.txt", "/d/a (copy).txt", "/d/a (copy 2).txt"]
            .iter()
            .map(PathBuf::from)
            .collect();
        let dst = paste_destination(OsStr::new("a.txt"), Path::new("/d"), false, true, |p| {
            taken.contains(p)
        });
        assert_eq!(dst, Path::new("/d/a (copy 3).txt"));
    }

    #[test]
    fn copy_entry_onto_itself_is_rejected_and_keeps_content() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("a.txt");
        fs::write(&f, "hello").unwrap();
        let err = copy_entry(&LocalFs, &f, &f).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read_to_string(&f).unwrap(), "hello");
    }

    #[test]
    fn copy_dir_into_itself_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("dir");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("f"), "x").unwrap();
        let err = copy_dir_recursively(&LocalFs, &src, &src).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(fs::read_to_string(src.join("f")).unwrap(), "x");
    }

    #[test]
    fn copy_dir_stops_at_an_unreadable_entry() {
        let fs = crate::vfs::mem::MemFs::with(&[], &[("/s/a", "a"), ("/s/sub/x", "x")]);
        fs.make_unreadable("/s/sub/x");
        let err = copy_dir_recursively(&*fs, Path::new("/s"), Path::new("/t")).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn copy_dir_into_descendant_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("dir");
        fs::create_dir_all(src.join("sub")).unwrap();
        let dst = src.join("sub").join("dir");
        let err = copy_dir_recursively(&LocalFs, &src, &dst).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert!(!dst.exists());
    }

    #[test]
    fn copy_dir_to_sibling_with_similar_prefix_is_allowed() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("dir");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("f"), "x").unwrap();
        let dst = tmp.path().join("dir (copy)");
        copy_dir_recursively(&LocalFs, &src, &dst).unwrap();
        assert_eq!(fs::read_to_string(dst.join("f")).unwrap(), "x");
    }

    #[test]
    fn symlinks_are_copied_as_links() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("dir");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("target.txt"), "t").unwrap();
        symlink("target.txt", src.join("link")).unwrap();
        let dst = tmp.path().join("out");
        copy_dir_recursively(&LocalFs, &src, &dst).unwrap();
        let copied = dst.join("link");
        assert!(fs::symlink_metadata(&copied)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&copied).unwrap(), Path::new("target.txt"));
    }

    #[test]
    fn symlink_loop_does_not_recurse() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("dir");
        fs::create_dir_all(src.join("sub")).unwrap();
        symlink("..", src.join("sub").join("up")).unwrap();
        symlink(&src, src.join("self")).unwrap();
        let dst = tmp.path().join("out");
        copy_dir_recursively(&LocalFs, &src, &dst).unwrap();
        assert_eq!(fs::read_link(dst.join("sub/up")).unwrap(), Path::new(".."));
        assert_eq!(fs::read_link(dst.join("self")).unwrap(), src);
    }

    #[test]
    fn top_level_symlink_is_copied_as_link() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("real");
        fs::create_dir(&dir).unwrap();
        let link = tmp.path().join("link");
        symlink(&dir, &link).unwrap();
        let dst = tmp.path().join("link2");
        copy_entry(&LocalFs, &link, &dst).unwrap();
        assert!(fs::symlink_metadata(&dst).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_link(&dst).unwrap(), dir);
    }

    #[test]
    fn copy_into_itself_errors_do_not_contain_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("dir");
        fs::create_dir_all(d.join("sub")).unwrap();
        let err = copy_dir_recursively(&LocalFs, &d, &d.join("sub/dir")).unwrap_err();
        assert_eq!(err.to_string(), "cannot copy a folder into itself");
        let f = tmp.path().join("f");
        fs::write(&f, "x").unwrap();
        let err = copy_entry(&LocalFs, &f, &f).unwrap_err();
        assert_eq!(err.to_string(), "cannot copy a file onto itself");
    }

    /// Keeps the progress texts; stops at the `stop_at`-th report.
    struct Seen {
        texts: Vec<String>,
        stop_at: usize,
    }

    impl Seen {
        fn all() -> Self {
            Seen {
                texts: Vec::new(),
                stop_at: usize::MAX,
            }
        }
    }

    impl Progress for Seen {
        fn update(&mut self, s: &Status) -> bool {
            self.texts.push(crate::progress::text(s));
            self.texts.len() < self.stop_at
        }
    }

    fn tree() -> std::sync::Arc<crate::vfs::mem::MemFs> {
        crate::vfs::mem::MemFs::with(
            &["/r/d/e/empty"],
            &[("/r/d/a", "a"), ("/r/d/e/b", "b"), ("/r/f", "f")],
        )
    }

    #[test]
    fn remover_counts_first_then_removes_children_before_their_folder() {
        let fs = tree();
        let mut seen = Seen::all();
        let mut r = Remover::new(&*fs, &mut seen);
        let d = r.count(Path::new("/r/d")).unwrap();
        let f = r.count(Path::new("/r/f")).unwrap();
        assert_eq!(r.total, 6);
        assert!(fs.exists("/r/d/e/b"), "counting removes nothing");
        r.remove(&d).unwrap();
        r.remove(&f).unwrap();
        assert_eq!(r.removed, 6);
        assert!(!fs.exists("/r/d") && !fs.exists("/r/f"));
        assert!(fs.exists("/r"));
        assert_eq!(
            seen.texts,
            [
                "Counting 1 d  Esc: cancel",
                "Counting 2 a  Esc: cancel",
                "Counting 3 e  Esc: cancel",
                "Counting 4 b  Esc: cancel",
                "Counting 5 empty  Esc: cancel",
                "Counting 6 f  Esc: cancel",
                "Deleting 1/6 a  Esc: cancel",
                "Deleting 2/6 b  Esc: cancel",
                "Deleting 3/6 empty  Esc: cancel",
                "Deleting 4/6 e  Esc: cancel",
                "Deleting 5/6 d  Esc: cancel",
                "Deleting 6/6 f  Esc: cancel",
            ]
        );
    }

    #[test]
    fn a_cancelled_removal_keeps_what_is_left() {
        let fs = tree();
        // Counting (5 reports) and two removals, then stop.
        let mut seen = Seen {
            texts: Vec::new(),
            stop_at: 8,
        };
        let mut r = Remover::new(&*fs, &mut seen);
        let d = r.count(Path::new("/r/d")).unwrap();
        assert!(matches!(r.remove(&d), Err(RemoveStop::Cancelled)));
        assert_eq!((r.removed, r.total), (2, 5));
        assert!(!fs.exists("/r/d/a") && !fs.exists("/r/d/e/b"));
        assert!(fs.exists("/r/d/e/empty"));
        // Cancelled while counting: nothing is removed.
        let mut seen = Seen {
            texts: Vec::new(),
            stop_at: 1,
        };
        let mut r = Remover::new(&*fs, &mut seen);
        assert!(matches!(
            r.count(Path::new("/r/d")),
            Err(RemoveStop::Cancelled)
        ));
        assert!(fs.exists("/r/d/e/empty"));
    }

    #[test]
    fn a_removal_stops_at_an_entry_that_cannot_be_listed() {
        let fs = tree();
        fs.make_unreadable("/r/d/e/b");
        let mut seen = Seen::all();
        let mut r = Remover::new(&*fs, &mut seen);
        let Err(RemoveStop::Failed(e)) = r.count(Path::new("/r/d")) else {
            panic!("the unreadable entry stops the count");
        };
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        assert!(fs.exists("/r/d/a"));
    }

    #[test]
    fn the_remover_deletes_links_to_folders_not_what_they_point_at() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("keep/inner")).unwrap();
        fs::write(root.join("keep/inner/k"), "k").unwrap();
        fs::create_dir(root.join("d")).unwrap();
        symlink(root.join("keep"), root.join("d/link")).unwrap();
        symlink(root.join("keep/inner/k"), root.join("d/file_link")).unwrap();
        let mut seen = Seen::all();
        let mut r = Remover::new(&LocalFs, &mut seen);
        let d = r.count(&root.join("d")).unwrap();
        assert_eq!(r.total, 3);
        r.remove(&d).unwrap();
        assert!(!root.join("d").exists());
        assert_eq!(fs::read_to_string(root.join("keep/inner/k")).unwrap(), "k");
        // A link given itself is removed as a link too.
        symlink(root.join("keep"), root.join("top_link")).unwrap();
        let mut r = Remover::new(&LocalFs, &mut seen);
        let l = r.count(&root.join("top_link")).unwrap();
        r.remove(&l).unwrap();
        assert!(fs::symlink_metadata(root.join("top_link")).is_err());
        assert!(root.join("keep/inner/k").exists());
    }
}
