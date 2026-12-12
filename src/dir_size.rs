//! Folder totals (`I`, #205): what a folder holds, added up off the event
//! loop, kept for the size column and the status line.
//!
//! [`walk`] goes through a folder without following symlinks (a link
//! counts as itself) and without leaving its disk (a folder another disk
//! is mounted on is left out, like `du -x`). On the local disk a file with
//! several hard links counts once ([`MAX_SEEN`] of them are remembered,
//! so that memory stays bounded). A folder that cannot be read is skipped
//! and counted ([`Total::unreadable`]). Only the folders still to be read
//! are kept, not the files: a local folder is read entry by entry, so
//! hundreds of thousands of files take little memory (on an ssh host the
//! listing is read a batch at a time too, [`Fs::read_dir_each`]).
//!
//! [`Sizes`] runs one [`walk`] at a time on a thread of its own (on the
//! spot in tests, [`Sizes::threaded`] off), reports how far it got for the
//! status line, stops at `Esc` and keeps what it found. A cached total is
//! dropped when kura sees the folder change ([`Sizes::invalidate`],
//! [`Sizes::listed`]); a change deep inside it made by another program is
//! not seen until `R` or `I` again.
//!
//! On an ssh host the walk shares the connection with the event loop: it
//! takes it for one batch of a listing at a time and lets a waiting
//! request go first, so browsing is not held up; `Esc` stops it after the
//! batch being fetched. A copy holding the connection makes the walk stop
//! with [`crate::sftp::BUSY`].

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::SystemTime;

use crate::columns::format_size;
use crate::i18n::{tf, Tr};
use crate::vfs::{FileKind, Fs, Location};

/// Files with several hard links remembered at most, so that each counts
/// once; past this, more may be counted twice.
pub const MAX_SEEN: usize = 1 << 20;

/// What a folder holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Total {
    /// Sum of the sizes of the files and links (apparent sizes, as listed).
    pub bytes: u64,
    /// Files and links.
    pub files: u64,
    /// Folders inside it.
    pub dirs: u64,
    /// Folders (and entries) that could not be read, left out.
    pub unreadable: u64,
    /// Folders on another disk (mount points), left out.
    pub other_disks: u64,
}

impl Total {
    /// Whether some of it was left out.
    pub fn partial(&self) -> bool {
        self.unreadable > 0
    }
}

/// How a walk ended.
#[derive(Debug)]
pub enum Walked {
    Done(Total),
    Cancelled,
    /// The folder itself could not be read, or the connection is busy or
    /// gone.
    Failed(io::Error),
}

/// One entry of a listed folder.
pub struct Item {
    /// Only for a folder (to read it next): files need none.
    pub path: Option<PathBuf>,
    pub kind: FileKind,
    pub len: u64,
    /// The disk it is on (local only).
    pub dev: Option<u64>,
    /// (disk, inode) of a file with several hard links (local only).
    pub link: Option<(u64, u64)>,
}

/// Where a walk reads folders from.
pub trait Source {
    /// Check that `root` is a folder (following a link: the folder asked
    /// for); its disk, where known.
    fn root(&self, root: &Path) -> io::Result<Option<u64>>;
    /// Hand each entry of `dir` (or why it could not be read) to `each`,
    /// until it says to stop; or why `dir` could not be read.
    fn list(&self, dir: &Path, each: &mut dyn FnMut(io::Result<Item>) -> bool) -> io::Result<()>;
    /// Whether `e` ends the whole walk (a busy or broken connection),
    /// rather than just leaving a folder out.
    fn fatal(&self, e: &io::Error) -> bool {
        let _ = e;
        false
    }
}

/// The local disk, with disks and hard links. A folder is read entry by
/// entry, never held whole.
pub struct Local;

impl Source for Local {
    fn root(&self, root: &Path) -> io::Result<Option<u64>> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(root)?;
        if !meta.is_dir() {
            return Err(not_a_folder());
        }
        Ok(Some(meta.dev()))
    }

    fn list(&self, dir: &Path, each: &mut dyn FnMut(io::Result<Item>) -> bool) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        for e in std::fs::read_dir(dir)? {
            let item = e.and_then(|e| {
                // Not followed: `DirEntry::metadata` is `lstat`'s.
                let meta = e.metadata()?;
                let kind = if meta.file_type().is_symlink() {
                    FileKind::Symlink
                } else if meta.is_dir() {
                    FileKind::Dir
                } else {
                    FileKind::File
                };
                let link =
                    (kind != FileKind::Dir && meta.nlink() > 1).then(|| (meta.dev(), meta.ino()));
                Ok(Item {
                    path: (kind == FileKind::Dir).then(|| e.path()),
                    kind,
                    len: meta.len(),
                    dev: Some(meta.dev()),
                    link,
                })
            });
            if !each(item) {
                break;
            }
        }
        Ok(())
    }
}

/// Any [`Fs`] (an ssh host): no disks, no hard links. A folder is read a
/// batch at a time ([`Fs::read_dir_each`]), the connection taken for one
/// batch only.
pub struct OnFs<'a>(pub &'a dyn Fs);

impl Source for OnFs<'_> {
    fn root(&self, root: &Path) -> io::Result<Option<u64>> {
        if !self.0.metadata(root)?.is_dir() {
            return Err(not_a_folder());
        }
        Ok(None)
    }

    fn list(&self, dir: &Path, each: &mut dyn FnMut(io::Result<Item>) -> bool) -> io::Result<()> {
        self.0.read_dir_each(dir, &mut |e| {
            let item = e.and_then(|e| {
                let meta = e
                    .meta
                    .as_ref()
                    .ok_or_else(|| io::Error::other("no metadata"))?;
                Ok(Item {
                    path: (meta.kind == FileKind::Dir).then(|| e.path().to_path_buf()),
                    kind: meta.kind,
                    len: meta.len,
                    dev: None,
                    link: None,
                })
            });
            each(item)
        })
    }

    fn fatal(&self, e: &io::Error) -> bool {
        crate::sftp::is_busy(e) || !self.0.is_alive()
    }
}

/// A walk that panicked.
fn stopped() -> io::Error {
    io::Error::other(STOPPED_UNEXPECTEDLY.en)
}

/// Why a walk ended without a total: it panicked (a bug).
pub const STOPPED_UNEXPECTEDLY: Tr = Tr::new(
    "Counting stopped unexpectedly",
    "合計の計算が予期せず止まった",
);

fn not_a_folder() -> io::Error {
    io::Error::new(io::ErrorKind::NotADirectory, "Not a directory")
}

/// How far a walk got, for the status line.
#[derive(Debug, Default)]
pub struct Counter {
    pub files: AtomicU64,
    pub bytes: AtomicU64,
}

impl Counter {
    fn add(&self, files: u64, bytes: u64) {
        self.files.fetch_add(files, Ordering::Relaxed);
        // Saturating: a total past 16 EiB (a sparse file, a lying server)
        // stays at the most rather than wrapping round.
        // A load and a store, not one atomic step: only the walking
        // thread writes it (the status line only reads it), so nothing
        // is lost in between.
        let b = self.bytes.load(Ordering::Relaxed);
        self.bytes.store(b.saturating_add(bytes), Ordering::Relaxed);
    }

    fn reset(&self) {
        self.files.store(0, Ordering::Relaxed);
        self.bytes.store(0, Ordering::Relaxed);
    }
}

/// Add up what `root` holds ([module docs](self)).
pub fn walk(
    src: &dyn Source,
    root: &Path,
    cancelled: &dyn Fn() -> bool,
    counter: &Counter,
) -> Walked {
    let root_dev = match src.root(root) {
        Ok(dev) => dev,
        Err(e) => return Walked::Failed(e),
    };
    let mut total = Total::default();
    let mut seen: HashSet<(u64, u64)> = HashSet::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancelled() {
            return Walked::Cancelled;
        }
        let mut end = None;
        let mut each = |item: io::Result<Item>| {
            if cancelled() {
                end = Some(Walked::Cancelled);
                return false;
            }
            let item = match item {
                Ok(item) => item,
                Err(e) if src.fatal(&e) => {
                    end = Some(Walked::Failed(e));
                    return false;
                }
                Err(_) => {
                    total.unreadable += 1;
                    return true;
                }
            };
            if item.kind == FileKind::Dir {
                if root_dev.is_some() && item.dev != root_dev {
                    total.other_disks += 1;
                } else if let Some(path) = item.path {
                    total.dirs += 1;
                    stack.push(path);
                }
                return true;
            }
            if let Some(key) = item.link {
                if seen.contains(&key) {
                    return true;
                }
                if seen.len() < MAX_SEEN {
                    seen.insert(key);
                }
            }
            total.files += 1;
            total.bytes = total.bytes.saturating_add(item.len);
            counter.add(1, item.len);
            true
        };
        let listed = src.list(&dir, &mut each);
        if let Some(end) = end {
            return end;
        }
        match listed {
            Ok(()) => {}
            Err(e) if dir == root || src.fatal(&e) => return Walked::Failed(e),
            Err(_) => total.unreadable += 1,
        }
    }
    Walked::Done(total)
}

/// A total kept for a folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sized {
    pub total: Total,
    /// The folder's modified time when it was added up (from the listing
    /// of its parent), to notice it was replaced or changed.
    pub stamp: Option<SystemTime>,
}

/// A folder to add up.
#[derive(Clone, Debug)]
pub struct Root {
    pub place: Location,
    pub stamp: Option<SystemTime>,
}

/// What a running walk is for.
struct Job {
    roots: Vec<Root>,
    /// Changed while being added up: not kept.
    stale: Vec<bool>,
    /// Roots answered so far.
    answered: usize,
    cancel: Arc<AtomicBool>,
    counter: Arc<Counter>,
    /// The root being added up now.
    at: Arc<AtomicUsize>,
    /// Each root's walk, and whether its failure ends the run.
    rx: Receiver<(usize, Walked, bool)>,
    /// Added up so far, for the message at the end.
    sum: Total,
    done: usize,
    failed: Option<(io::Error, PathBuf)>,
}

/// How a run of `I` ended, for the message ([`Sizes::poll`]).
#[derive(Debug)]
pub enum Finished {
    /// `n` folders added up to `total`; `changed` were not kept because
    /// they changed meanwhile.
    Done {
        n: usize,
        name: String,
        total: Total,
        changed: usize,
    },
    /// A folder could not be read (the first one); the others were kept.
    Failed(io::Error, PathBuf),
}

/// The folder totals of both panes and the walk running ([`Background::sizes`]).
///
/// [`Background::sizes`]: crate::app::Background::sizes
pub struct Sizes {
    /// By host (`None`: local), then by path.
    cache: HashMap<Option<String>, HashMap<PathBuf, Sized>>,
    job: Option<Job>,
    /// Walk on a thread of its own (off in tests: on the spot).
    pub threaded: bool,
}

impl Default for Sizes {
    fn default() -> Self {
        Sizes {
            cache: HashMap::new(),
            job: None,
            threaded: !cfg!(test),
        }
    }
}

/// Whether one of `a` and `b` holds the other (or they are the same).
fn related(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

impl Sizes {
    /// The total kept for `path` on `host`.
    pub fn get(&self, host: Option<&str>, path: &Path) -> Option<&Sized> {
        self.cache.get(&host.map(str::to_string))?.get(path)
    }

    /// The total kept for the listed folder `e` on `host`, unless it
    /// changed since (its modified time).
    pub fn fresh(&self, host: Option<&str>, e: &crate::vfs::Entry) -> Option<Total> {
        if !e.is_dir || self.is_empty() {
            return None;
        }
        let sized = self.get(host, e.path())?;
        (sized.stamp == e.modified()).then_some(sized.total)
    }

    /// Keep `sized` for `place` (tests of what is drawn).
    #[cfg(test)]
    pub fn keep(&mut self, place: &Location, sized: Sized) {
        self.cache
            .entry(place.host().map(str::to_string))
            .or_default()
            .insert(place.path().to_path_buf(), sized);
    }

    /// Whether no total is kept (nothing to look up while drawing).
    pub fn is_empty(&self) -> bool {
        self.cache.values().all(HashMap::is_empty)
    }

    /// Whether a walk runs.
    pub fn active(&self) -> bool {
        self.job.is_some()
    }

    /// Forget every total (`R`, `Ctrl-r`).
    pub fn clear(&mut self) {
        self.cache.clear();
        if let Some(job) = &mut self.job {
            job.stale.iter_mut().for_each(|s| *s = true);
        }
    }

    /// `place` changed (a file in it, or it itself): forget the totals of
    /// the folders holding it and of those in it.
    pub fn invalidate(&mut self, place: &Location) {
        let host = place.host().map(str::to_string);
        let path = place.path();
        if let Some(map) = self.cache.get_mut(&host) {
            map.retain(|k, _| !related(k, path));
        }
        if let Some(job) = &mut self.job {
            for (root, stale) in job.roots.iter().zip(&mut job.stale) {
                if root.place.host() == place.host() && related(root.place.path(), path) {
                    *stale = true;
                }
            }
        }
    }

    /// Something in the folder `place` changed: forget the totals of it
    /// and of the folders holding it, not of those in it.
    pub fn touched(&mut self, place: &Location) {
        let path = place.path();
        let host = place.host().map(str::to_string);
        if let Some(map) = self.cache.get_mut(&host) {
            map.retain(|k, _| !path.starts_with(k));
        }
        if let Some(job) = &mut self.job {
            for (root, stale) in job.roots.iter().zip(&mut job.stale) {
                if root.place.host() == place.host() && path.starts_with(root.place.path()) {
                    *stale = true;
                }
            }
        }
    }

    /// `dir` on `host` was listed again with `entries`: forget the totals
    /// of `dir` and the folders holding it (something in it may have
    /// changed), and of the folders in it that are gone or whose
    /// modified time changed.
    pub fn listed(&mut self, place: &Location, entries: &[crate::vfs::Entry]) {
        let dir = place.path();
        let changed = |k: &Path, stamp: Option<SystemTime>| {
            if dir.starts_with(k) {
                return true;
            }
            if k.parent() != Some(dir) {
                return false;
            }
            match entries.iter().find(|e| e.path() == k) {
                Some(e) => e.modified() != stamp,
                None => true,
            }
        };
        let host = place.host().map(str::to_string);
        if let Some(map) = self.cache.get_mut(&host) {
            map.retain(|k, s| !changed(k, s.stamp));
        }
        if let Some(job) = &mut self.job {
            for (root, stale) in job.roots.iter().zip(&mut job.stale) {
                if root.place.host() == place.host() && changed(root.place.path(), root.stamp) {
                    *stale = true;
                }
            }
        }
    }

    /// Add up `roots` (all on `fs`), replacing a walk that runs.
    pub fn start(&mut self, fs: Arc<dyn Fs>, roots: Vec<Root>) {
        self.cancel();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let counter = Arc::new(Counter::default());
        let at = Arc::new(AtomicUsize::new(0));
        let job = Job {
            stale: vec![false; roots.len()],
            answered: 0,
            cancel: Arc::clone(&cancel),
            counter: Arc::clone(&counter),
            at: Arc::clone(&at),
            rx,
            sum: Total::default(),
            done: 0,
            failed: None,
            roots: roots.clone(),
        };
        // `fs` (an ssh connection) is held by the walk until it stops: at
        // the next entry once cancelled.
        let work = move || {
            for (i, root) in roots.iter().enumerate() {
                at.store(i, Ordering::Relaxed);
                counter.reset();
                let cancelled = || cancel.load(Ordering::Relaxed);
                // A panic (a bug) ends the walk with an error instead of
                // leaving it "Counting…" for good.
                let walked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match root
                    .place
                    .local_path()
                {
                    Some(path) => walk(&Local, path, &cancelled, &counter),
                    None => walk(&OnFs(&*fs), root.place.path(), &cancelled, &counter),
                }))
                .unwrap_or_else(|_| Walked::Failed(stopped()));
                let fatal = match &walked {
                    Walked::Failed(e) => OnFs(&*fs).fatal(e),
                    _ => false,
                };
                let stop = fatal || matches!(walked, Walked::Cancelled);
                if tx.send((i, walked, fatal)).is_err() || stop {
                    return;
                }
            }
        };
        self.job = Some(job);
        if self.threaded {
            let spawned = std::thread::Builder::new()
                .name("kura-dir-size".into())
                .spawn(work);
            if let (Err(e), Some(job)) = (spawned, self.job.as_mut()) {
                let path = job.roots[0].place.path().to_path_buf();
                job.failed = Some((e, path));
                job.answered = job.roots.len();
            }
        } else {
            work();
        }
    }

    /// Stop the walk that runs; whether one ran. What was added up is kept.
    pub fn cancel(&mut self) -> bool {
        // Keep the folders added up already.
        self.take_answers();
        match self.job.take() {
            Some(job) => {
                job.cancel.store(true, Ordering::Relaxed);
                true
            }
            None => false,
        }
    }

    /// Keep what the walk brought; once it is done, how it ended.
    pub fn poll(&mut self) -> Option<Finished> {
        if !self.take_answers() {
            return None;
        }
        let job = self.job.take()?;
        if let Some((e, path)) = job.failed {
            return Some(Finished::Failed(e, path));
        }
        let name = job
            .roots
            .first()
            .map(|r| name_of(r.place.path()))
            .unwrap_or_default();
        Some(Finished::Done {
            n: job.done,
            name,
            total: job.sum,
            changed: job.stale.iter().filter(|s| **s).count(),
        })
    }

    /// Keep the totals the walk sent; whether it ended.
    fn take_answers(&mut self) -> bool {
        let Some(job) = self.job.as_mut() else {
            return false;
        };
        let mut ended = job.answered >= job.roots.len();
        loop {
            let (i, walked, fatal) = match job.rx.try_recv() {
                Ok(answer) => answer,
                Err(mpsc::TryRecvError::Empty) => break,
                // The thread is gone without saying how it ended.
                Err(mpsc::TryRecvError::Disconnected) => {
                    if !ended && job.failed.is_none() {
                        // The folder it was adding up.
                        let at = job.at.load(Ordering::Relaxed).min(job.roots.len() - 1);
                        let path = job.roots[at].place.path().to_path_buf();
                        job.failed = Some((stopped(), path));
                    }
                    ended = true;
                    break;
                }
            };
            job.answered += 1;
            let root = &job.roots[i];
            match walked {
                Walked::Done(_) if job.stale[i] => {}
                Walked::Done(total) => {
                    job.done += 1;
                    let sum = &mut job.sum;
                    sum.bytes = sum.bytes.saturating_add(total.bytes);
                    sum.files = sum.files.saturating_add(total.files);
                    sum.dirs = sum.dirs.saturating_add(total.dirs);
                    sum.unreadable = sum.unreadable.saturating_add(total.unreadable);
                    sum.other_disks = sum.other_disks.saturating_add(total.other_disks);
                    self.cache
                        .entry(root.place.host().map(str::to_string))
                        .or_default()
                        .insert(
                            root.place.path().to_path_buf(),
                            Sized {
                                total,
                                stamp: root.stamp,
                            },
                        );
                }
                Walked::Cancelled => ended = true,
                Walked::Failed(e) => {
                    if job.failed.is_none() {
                        job.failed = Some((e, root.place.path().to_path_buf()));
                    }
                    ended |= fatal;
                }
            }
            if job.answered >= job.roots.len() {
                ended = true;
            }
        }
        ended
    }

    /// The status line while a walk runs: `Counting src (2/3): 1234 files,
    /// 12M…  Esc: cancel`.
    pub fn line(&self) -> Option<String> {
        let job = self.job.as_ref()?;
        let at = job.at.load(Ordering::Relaxed).min(job.roots.len() - 1);
        // On the screen only ([`crate::archive::shown`]).
        let name = crate::archive::shown(&name_of(job.roots[at].place.path()));
        let files = job.counter.files.load(Ordering::Relaxed);
        let size = format_size(job.counter.bytes.load(Ordering::Relaxed));
        let line = if job.roots.len() > 1 {
            let (i, n) = (at + 1, job.roots.len());
            tf!(
                "Counting {name} ({i}/{n}): {files} file(s), {size}…  Esc: cancel",
                "{name} を計算中（{i}/{n}）: {files} 件、{size}…  Esc: 止める"
            )
        } else {
            tf!(
                "Counting {name}: {files} file(s), {size}…  Esc: cancel",
                "{name} を計算中: {files} 件、{size}…  Esc: 止める"
            )
        };
        Some(line)
    }
}

/// The last part of `path` (or all of it: `/`), as it is.
fn name_of(path: &Path) -> String {
    crate::actions::display_name(path)
}

/// The message once `I` is done.
pub fn done_text(n: usize, name: &str, total: &Total, changed: usize) -> String {
    let size = format_size(total.bytes);
    let files = total.files;
    let mut text = if n == 1 {
        tf!(
            "{name}: {size} in {files} file(s)",
            "{name}: {size}（{files} 件）"
        )
    } else {
        tf!(
            "{n} folders: {size} in {files} file(s)",
            "フォルダ {n} 件: {size}（{files} 件）"
        )
    };
    if total.unreadable > 0 {
        let k = total.unreadable;
        text.push_str(&tf!("; {k} could not be read", "。{k} 件は読めなかった"));
    }
    if total.other_disks > 0 {
        text.push_str(Tr::new("; other disks not counted", "。別のディスクは数えない").get());
    }
    if changed > 0 {
        text.push_str(&tf!(
            "; {changed} changed meanwhile, press I again",
            "。{changed} 件は途中で変わったので I でもう一度"
        ));
    }
    text
}

/// Shown when `Esc` stops a walk.
pub const STOPPED: Tr = Tr::new("Stopped counting", "計算を止めた");
/// `I` with no folder at the cursor or among the marks.
pub const NO_FOLDER: Tr = Tr::new("No folder to count", "計算するフォルダがない");

/// The marked entries added up, for the status line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MarkedSum {
    pub count: usize,
    pub bytes: u64,
    /// Marked folders without a total.
    pub uncounted: usize,
}

/// Add up `marked` entries: (is a folder, its size: the file's, or the
/// folder's total when known).
pub fn marked_sum(marked: impl Iterator<Item = (bool, Option<u64>)>) -> MarkedSum {
    let mut sum = MarkedSum::default();
    for (is_dir, size) in marked {
        sum.count += 1;
        match size {
            Some(b) => sum.bytes = sum.bytes.saturating_add(b),
            None if is_dir => sum.uncounted += 1,
            None => {}
        }
    }
    sum
}

/// `3 selected 12M` / `3 selected 12M (2 folders not counted)`; `short`
/// leaves the folders out (`12M+`).
pub fn marked_text(sum: &MarkedSum, short: bool) -> String {
    let n = sum.count;
    let size = format_size(sum.bytes);
    if sum.uncounted == 0 {
        return tf!("{n} selected {size}", "{n} 件選択 {size}");
    }
    if short {
        return tf!("{n} selected {size}+", "{n} 件選択 {size}+");
    }
    let k = sum.uncounted;
    tf!(
        "{n} selected {size} ({k} folder(s) not counted)",
        "{n} 件選択 {size}（フォルダ {k} 件は未計算）"
    )
}

/// The free space of a disk, for the pane's frame: `120G free`.
pub fn free_text(bytes: u64) -> String {
    let size = format_size(bytes);
    tf!("{size} free", "空き {size}")
}

#[cfg(test)]
mod tests;

impl crate::app::App {
    /// `I`: add up the folder under the cursor, or the marked folders.
    pub fn count_sizes(&mut self) {
        let pane = self.current_pane();
        let marked: Vec<&crate::vfs::Entry> = pane
            .items
            .iter()
            .filter(|e| pane.marked.contains(e.path()))
            .collect();
        let entries = if marked.is_empty() {
            pane.items.get(pane.selected).into_iter().collect()
        } else {
            marked
        };
        let roots: Vec<Root> = entries
            .into_iter()
            .filter(|e| e.is_dir)
            .map(|e| Root {
                place: pane.location.with_path(e.path().to_path_buf()),
                stamp: e.modified(),
            })
            .collect();
        if roots.is_empty() {
            self.notify_error(NO_FOLDER);
            return;
        }
        let fs = Arc::clone(&pane.fs);
        self.background.sizes.start(fs, roots);
        // Done already when it ran on the spot (tests).
        self.poll_sizes();
    }

    /// Keep what the walk of `I` brought and say how it ended. Called in
    /// the event loop; whether the screen changed (its progress too).
    pub fn poll_sizes(&mut self) -> bool {
        let running = self.background.sizes.active();
        match self.background.sizes.poll() {
            Some(Finished::Done {
                n,
                name,
                total,
                changed,
            }) => {
                let text = done_text(n, &name, &total, changed);
                if total.partial() {
                    self.notify_error(text);
                } else {
                    self.notify_info(text);
                }
            }
            Some(Finished::Failed(e, path)) => {
                let reason = e.to_string();
                let text = if reason == STOPPED_UNEXPECTEDLY.en {
                    STOPPED_UNEXPECTEDLY.get().to_string()
                } else if let Some(reason) = crate::sftp::localized(&reason) {
                    reason.to_string()
                } else {
                    crate::app::fs_error_message(&e, &path)
                };
                self.notify_error(text);
            }
            None => {}
        }
        running
    }

    /// Both panes were re-read outside [`App::refresh_panes`]: forget the
    /// totals that what they list says changed ([`Sizes::listed`]).
    ///
    /// [`App::refresh_panes`]: crate::app::App::refresh_panes
    pub fn panes_reread(&mut self) {
        self.background
            .sizes
            .listed(&self.left.location, &self.left.items);
        self.background
            .sizes
            .listed(&self.right.location, &self.right.items);
    }

    /// The total kept for the folder `e` of `pane`, unless the folder
    /// changed since (its modified time).
    pub fn dir_size(&self, pane: &crate::app::Pane, e: &crate::vfs::Entry) -> Option<Total> {
        self.background.sizes.fresh(pane.location.host(), e)
    }
}
