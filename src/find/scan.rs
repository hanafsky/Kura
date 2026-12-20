//! The walk behind `f`: the names of everything under a folder, read by
//! several threads at once and kept in memory.
//!
//! - A folder is read entry by entry; the names go to [`Names`] a batch
//!   at a time. The folders still to be read are kept as numbers, so that
//!   memory is bounded by [`Limits`] alone.
//! - Links are not followed, another disk is not entered, and what
//!   [`Rules`] leaves out is not read (nor listed). A folder is opened
//!   from the one it is in, step by step from the one searched
//!   ([`Trail`]), so that a folder above it replaced by a link meanwhile
//!   leads nowhere either. A folder reached twice (a firmlink of macOS)
//!   is read once.
//! - A read that never comes back (a dead share) keeps its own thread
//!   only: the others go on, and nobody waits for it. Such a thread holds
//!   no names, so that they can be let go of meanwhile.
//! - On macOS, folders whose contents are not on this machine (iCloud)
//!   are left out: reading them would download them.

use std::collections::{HashSet, VecDeque};
use std::ffi::{CStr, CString, OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, Weak};
use std::time::Duration;

use crate::pattern::Pattern;

/// Folders left out wherever they are: what tools make, not the user.
const LEFT_OUT: &[&str] = &[
    "node_modules",
    ".git",
    "target",
    "__pycache__",
    ".tox",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
];

/// Python's virtual environments, left out when they are one
/// ([`VENV_MARK`] is in them).
const VENVS: &[&str] = &[".venv", "venv"];
const VENV_MARK: &str = "pyvenv.cfg";

/// What Julia keeps in a depot for itself.
const DEPOT_FOLDERS: &[&str] = &["packages", "artifacts", "compiled", "registries"];

/// Names handed over at a time.
const BATCH: usize = 512;

/// How often a thread without a folder to read looks whether the walk was
/// stopped, should it not be told.
const IDLE: Duration = Duration::from_millis(100);

/// Folders above the one read that a thread keeps open at most.
const TRAIL: usize = 16;

/// Folders remembered at most, to read none twice; past it, the walk goes
/// on without.
const SEEN: usize = 1_000_000;

/// The parent of what is right in the folder searched.
const TOP: u32 = u32::MAX;

/// How much is kept of a walk; past it, the walk ends ("not everything").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub entries: usize,
    /// Bytes of all names together.
    pub bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            entries: 2_000_000,
            bytes: 100 << 20,
        }
    }
}

/// What an open folder is, looked at just before it is read.
#[derive(Clone, Copy, Debug)]
pub struct Look {
    /// The disk it is on.
    pub dev: u64,
    /// Which folder of that disk it is.
    pub ino: u64,
    /// Its contents are not on this machine: reading them would fetch
    /// them.
    pub away: bool,
}

/// Where folders are read from (a slow or failing one in tests).
pub trait Disk: Send + Sync {
    /// Open the folder searched, by its real path.
    fn open(&self, path: &Path) -> io::Result<Box<dyn Folder>>;
}

/// An open folder. What is in it is reached from it, not by a path: a
/// folder above it may be something else by now.
pub trait Folder {
    fn look(&self) -> io::Result<Look>;
    /// Open the folder `name` in it; fails for a link to one.
    fn enter(&self, name: &OsStr) -> io::Result<Box<dyn Folder>>;
    /// Whether there is an entry `name` in it.
    fn holds(&self, name: &OsStr) -> bool;
    /// Hand the name of each entry, and whether it is a folder (a link is
    /// not), to `each` until it says to stop.
    fn list(&self, each: &mut dyn FnMut(io::Result<(OsString, bool)>) -> bool) -> io::Result<()>;
}

/// The local disk.
pub struct Local;

/// A folder of the local disk, open.
struct Opened(File);

/// Never through a link, and not kept open in a program kura starts.
const OPEN: libc::c_int = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;

/// `name` for the OS; a name with a NUL is none.
fn c_name(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
}

/// The folder behind `fd`, the answer of `open` or `openat`.
fn opened(fd: libc::c_int) -> io::Result<Box<dyn Folder>> {
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` was just returned by `open` / `openat` without an
    // error, and nothing else owns it.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    Ok(Box::new(Opened(File::from(fd))))
}

impl Disk for Local {
    fn open(&self, path: &Path) -> io::Result<Box<dyn Folder>> {
        let path = c_name(path.as_os_str())?;
        // SAFETY: `path` is a NUL-terminated string that outlives the call.
        opened(unsafe { libc::open(path.as_ptr(), OPEN) })
    }
}

impl Opened {
    /// Whether the entry `name` is a folder itself (not a link to one).
    fn is_dir_at(&self, name: &CStr) -> bool {
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: the fd is open, `name` is NUL-terminated and `stat` is
        // room for one `stat`, which is all the call writes.
        let got = unsafe {
            libc::fstatat(
                self.0.as_raw_fd(),
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        // SAFETY: the call succeeded, so it filled `stat`.
        got == 0 && unsafe { stat.assume_init() }.st_mode & libc::S_IFMT == libc::S_IFDIR
    }
}

/// A `DIR` of libc, closed when dropped (also by a panic of `each`).
struct Stream(*mut libc::DIR);

impl Drop for Stream {
    fn drop(&mut self) {
        // SAFETY: the pointer came from `fdopendir` and is closed only
        // here.
        unsafe { libc::closedir(self.0) };
    }
}

/// Forget an earlier error of this thread, so that [`read_error`] tells
/// the end of a folder from a failure.
fn clear_error() {
    // SAFETY: both return the address of the calling thread's `errno`,
    // always valid to write an integer to.
    #[cfg(target_os = "macos")]
    unsafe {
        *libc::__error() = 0;
    }
    // SAFETY: as above.
    #[cfg(target_os = "linux")]
    unsafe {
        *libc::__errno_location() = 0;
    }
}

/// Why `readdir` gave nothing, if not because the folder ended.
fn read_error() -> Option<io::Error> {
    let known = cfg!(any(target_os = "macos", target_os = "linux"));
    let e = io::Error::last_os_error();
    (known && e.raw_os_error().is_some_and(|n| n != 0)).then_some(e)
}

impl Folder for Opened {
    fn look(&self) -> io::Result<Look> {
        use std::os::unix::fs::MetadataExt;
        let meta = self.0.metadata()?;
        Ok(Look {
            dev: meta.dev(),
            ino: meta.ino(),
            away: is_away(&meta),
        })
    }

    fn enter(&self, name: &OsStr) -> io::Result<Box<dyn Folder>> {
        // One step down, nothing else.
        if name.as_bytes().contains(&b'/') || name == ".." || name == "." {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let name = c_name(name)?;
        // SAFETY: the fd is open and `name` is a NUL-terminated string
        // that outlives the call.
        opened(unsafe { libc::openat(self.0.as_raw_fd(), name.as_ptr(), OPEN) })
    }

    fn holds(&self, name: &OsStr) -> bool {
        let Ok(name) = c_name(name) else {
            return false;
        };
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: the fd is open, `name` is NUL-terminated and `stat` is
        // room for one `stat`, which is all the call writes.
        let got = unsafe {
            libc::fstatat(
                self.0.as_raw_fd(),
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        got == 0
    }

    fn list(&self, each: &mut dyn FnMut(io::Result<(OsString, bool)>) -> bool) -> io::Result<()> {
        // The stream closes its fd: it gets one of its own.
        let fd = self.0.try_clone()?.into_raw_fd();
        // SAFETY: `fd` is an open folder that the stream owns from here.
        let dir = unsafe { libc::fdopendir(fd) };
        if dir.is_null() {
            let e = io::Error::last_os_error();
            // SAFETY: the stream was not made, so `fd` is still ours.
            drop(unsafe { OwnedFd::from_raw_fd(fd) });
            return Err(e);
        }
        let stream = Stream(dir);
        // The two fds share where they are in the folder.
        // SAFETY: `stream.0` is the open stream.
        unsafe { libc::rewinddir(stream.0) };
        loop {
            clear_error();
            // SAFETY: `stream.0` is the open stream; no other thread uses
            // it.
            let entry = unsafe { libc::readdir(stream.0) };
            if entry.is_null() {
                return read_error().map_or(Ok(()), Err);
            }
            // SAFETY: `entry` points to an entry that is valid until the
            // next `readdir`, and its name is NUL-terminated; both are
            // copied here.
            let (name, kind) =
                unsafe { (CStr::from_ptr((*entry).d_name.as_ptr()), (*entry).d_type) };
            let bytes = name.to_bytes();
            if bytes == b"." || bytes == b".." {
                continue;
            }
            let is_dir = match kind {
                libc::DT_DIR => true,
                // A filesystem that does not say.
                libc::DT_UNKNOWN => self.is_dir_at(name),
                _ => false,
            };
            if !each(Ok((OsString::from_vec(bytes.to_vec()), is_dir))) {
                return Ok(());
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn is_away(meta: &std::fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    /// `SF_DATALESS` of `<sys/stat.h>`.
    const DATALESS: u32 = 0x4000_0000;
    meta.st_flags() & DATALESS != 0
}

#[cfg(not(target_os = "macos"))]
fn is_away(_: &std::fs::Metadata) -> bool {
    false
}

/// From now on, what this thread reads is never fetched from iCloud (or
/// another file provider): the read fails instead ([`fetch_refused`]).
#[cfg(target_os = "macos")]
fn fetch_nothing() {
    extern "C" {
        fn setiopolicy_np(
            iotype: libc::c_int,
            scope: libc::c_int,
            policy: libc::c_int,
        ) -> libc::c_int;
    }
    // `<sys/resource.h>`; the `libc` crate does not have them.
    const VFS_MATERIALIZE_DATALESS_FILES: libc::c_int = 3;
    const SCOPE_THREAD: libc::c_int = 1;
    const OFF: libc::c_int = 1;
    // SAFETY: the function takes three integers and no pointers, and only
    // changes a setting of the calling thread. Should it fail, folders
    // that are away are still seen by their flag ([`is_away`]).
    let _ = unsafe { setiopolicy_np(VFS_MATERIALIZE_DATALESS_FILES, SCOPE_THREAD, OFF) };
}

#[cfg(not(target_os = "macos"))]
fn fetch_nothing() {}

/// Whether a read failed because it would have fetched the folder
/// ([`fetch_nothing`]).
fn fetch_refused(e: &io::Error) -> bool {
    cfg!(target_os = "macos") && e.raw_os_error() == Some(libc::EDEADLK)
}

/// What is searched and what is not, as asked for by the UI: nothing here
/// was looked up on the disk yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wanted {
    /// The folder searched, as the pane spells it.
    pub root: PathBuf,
    /// Leave out names starting with `.` (the pane hides them).
    pub hide_dots: bool,
    /// Leave out these names (`[startup] hide`, as in the pane).
    pub hide: Vec<Pattern>,
    pub ignore_case: bool,
    /// Julia's depots.
    pub depots: Vec<PathBuf>,
    /// The home folders whose `Library` is left out (macOS).
    pub libraries: Vec<PathBuf>,
}

/// Julia's depots: those of `JULIA_DEPOT_PATH` (an empty entry stands for
/// the default one, as for Julia), else `~/.julia`.
pub fn depots(variable: Option<&OsStr>, home: Option<&Path>) -> Vec<PathBuf> {
    let default = home.map(|h| h.join(".julia"));
    let Some(list) = variable.filter(|v| !v.is_empty()) else {
        return default.into_iter().collect();
    };
    let mut out: Vec<PathBuf> = Vec::new();
    for entry in std::env::split_paths(list) {
        let depot = if entry.as_os_str().is_empty() {
            default.clone()
        } else if let Ok(rest) = entry.strip_prefix("~") {
            home.map(|h| h.join(rest))
        } else {
            Some(entry).filter(|e| e.is_absolute())
        };
        out.extend(depot.filter(|d| !out.contains(d)));
    }
    out
}

/// What a walk leaves out, worked out on its own thread.
struct Rules {
    /// Names of [`LEFT_OUT`] the folder searched is not inside of.
    names: Vec<&'static str>,
    venvs: bool,
    /// Folders by their real path.
    paths: Vec<PathBuf>,
    hide_dots: bool,
    hide: Vec<Pattern>,
    ignore_case: bool,
}

/// Why an entry is left out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Left {
    /// The pane hides it too.
    Hidden,
    Excluded,
}

impl Rules {
    /// The rules for the folder `real`. One it lies in itself does not
    /// hold: in `node_modules`, the `node_modules` further in are
    /// searched too.
    fn new(wanted: &Wanted, real: &Path) -> Rules {
        let inside = |name: &str| real.components().any(|c| c.as_os_str() == name);
        let real_of = |p: &Path| p.canonicalize().ok();
        let mut paths: Vec<PathBuf> = Vec::new();
        for depot in wanted.depots.iter().filter_map(|d| real_of(d)) {
            paths.extend(DEPOT_FOLDERS.iter().map(|f| depot.join(f)));
        }
        for home in wanted.libraries.iter().filter_map(|h| real_of(h)) {
            paths.push(home.join("Library"));
        }
        Rules {
            names: LEFT_OUT.iter().copied().filter(|n| !inside(n)).collect(),
            venvs: !VENVS.iter().any(|n| inside(n)),
            paths,
            hide_dots: wanted.hide_dots,
            hide: wanted.hide.clone(),
            ignore_case: wanted.ignore_case,
        }
    }

    /// Whether (and why) the entry `name` of `folder`, which is at `dir`,
    /// is left out.
    fn leaves_out(
        &self,
        folder: &dyn Folder,
        dir: &Path,
        name: &OsStr,
        is_dir: bool,
    ) -> Option<Left> {
        if self.hide_dots && name.as_bytes().starts_with(b".") {
            return Some(Left::Hidden);
        }
        if !self.hide.is_empty() {
            let name = name.to_string_lossy();
            let hidden = |p: &Pattern| p.matches(&name, is_dir, self.ignore_case);
            if self.hide.iter().any(hidden) {
                return Some(Left::Hidden);
            }
        }
        if !is_dir {
            return None;
        }
        let is = |n: &&str| name == *n;
        let excluded = self.names.iter().any(is)
            || (self.venvs
                && VENVS.iter().any(is)
                && folder
                    .enter(name)
                    .is_ok_and(|f| f.holds(OsStr::new(VENV_MARK))))
            || self
                .paths
                .iter()
                .any(|p| p.file_name() == Some(name) && p.parent() == Some(dir));
        excluded.then_some(Left::Excluded)
    }
}

/// One entry found.
#[derive(Clone, Copy)]
struct Rec {
    /// Where its name starts in [`Names::bytes`].
    at: u32,
    /// The folder it is in ([`TOP`]: the one searched).
    parent: u32,
    len: u16,
    /// Folders between it and the one searched.
    depth: u16,
    is_dir: bool,
}

/// The names found, in the order they came. Only ever added to: an
/// entry's number stays the same.
#[derive(Default)]
pub struct Names {
    bytes: Vec<u8>,
    recs: Vec<Rec>,
    /// A name did not fit any more: none is added after it.
    full: bool,
}

impl Names {
    pub fn len(&self) -> usize {
        self.recs.len()
    }

    pub fn name(&self, i: usize) -> &OsStr {
        let r = &self.recs[i];
        let at = r.at as usize;
        OsStr::from_bytes(&self.bytes[at..at + usize::from(r.len)])
    }

    pub fn is_dir(&self, i: usize) -> bool {
        self.recs[i].is_dir
    }

    pub fn depth(&self, i: usize) -> u16 {
        self.recs[i].depth
    }

    /// The number of the folder entry `i` is in (`None`: the one
    /// searched).
    pub fn parent(&self, i: usize) -> Option<usize> {
        let parent = self.recs[i].parent;
        (parent != TOP).then_some(parent as usize)
    }

    /// The path of entry `i` from the folder searched.
    pub fn path(&self, i: usize) -> PathBuf {
        let mut parts = vec![self.name(i)];
        let mut at = i;
        while let Some(parent) = self.parent(at) {
            parts.push(self.name(parent));
            at = parent;
        }
        parts.iter().rev().collect()
    }

    /// Add an entry; its number, or `None` when it does not fit in
    /// `limits`.
    fn push(&mut self, parent: u32, name: &OsStr, is_dir: bool, limits: Limits) -> Option<u32> {
        let name = name.as_bytes();
        let fits = !self.full
            && self.recs.len() < limits.entries
            && name.len() <= limits.bytes.saturating_sub(self.bytes.len());
        let number = u32::try_from(self.recs.len()).ok().filter(|n| *n != TOP);
        let at = u32::try_from(self.bytes.len()).ok();
        let len = u16::try_from(name.len()).ok();
        let (true, Some(number), Some(at), Some(len)) = (fits, number, at, len) else {
            self.full = true;
            return None;
        };
        let depth = match self.recs.get(parent as usize) {
            Some(p) if parent != TOP => p.depth.saturating_add(1),
            _ => 0,
        };
        self.bytes.extend_from_slice(name);
        self.recs.push(Rec {
            at,
            parent,
            len,
            depth,
            is_dir,
        });
        Some(number)
    }

    /// Give back the room kept for more.
    fn settle(&mut self) {
        self.bytes.shrink_to_fit();
        self.recs.shrink_to_fit();
    }
}

/// The folders still to be read.
struct Queue {
    dirs: VecDeque<u32>,
    /// Threads reading one (or preparing the walk): more may come.
    busy: usize,
}

/// What [`prepare`] found out about the folder searched.
struct Ground {
    real: PathBuf,
    dev: u64,
    rules: Rules,
}

/// How far a walk got; what its threads and the others share.
pub struct Progress {
    queue: Mutex<Queue>,
    /// A folder was queued, or the walk ended.
    wake: Condvar,
    ground: OnceLock<Ground>,
    limits: Limits,
    /// Stop now ([`Scan::stop`], or a limit was reached).
    stop: AtomicBool,
    /// No entry comes any more: all were read, or a limit was reached.
    ended: AtomicBool,
    full: AtomicBool,
    /// Entries found.
    pub found: AtomicUsize,
    /// Folders read, to see that the walk goes on.
    pub read: AtomicUsize,
    /// Folders [`Rules`] left out.
    pub excluded: AtomicUsize,
    /// Folders on another disk, not entered.
    pub other_disks: AtomicUsize,
    /// Folders whose contents are not on this machine, not entered.
    pub away: AtomicUsize,
    /// Folders (and entries) that could not be read.
    pub unreadable: AtomicUsize,
    /// Something the pane hides was left out.
    pub hidden: AtomicBool,
    /// A name is not ASCII: romaji may find it.
    pub japanese: AtomicBool,
    /// Why the folder searched could not be read.
    failed: Mutex<Option<io::Error>>,
    /// The folders read (disk and number), to read none twice.
    seen: Mutex<HashSet<(u64, u64)>>,
}

/// Lock `m`, also after a panic of another thread: what is in it is whole
/// after every step.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn add(counter: &AtomicUsize) {
    counter.fetch_add(1, Ordering::Relaxed);
}

impl Progress {
    fn new(limits: Limits) -> Self {
        Progress {
            // The first thread prepares the walk.
            queue: Mutex::new(Queue {
                dirs: VecDeque::new(),
                busy: 1,
            }),
            wake: Condvar::new(),
            ground: OnceLock::new(),
            limits,
            stop: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            full: AtomicBool::new(false),
            found: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
            excluded: AtomicUsize::new(0),
            other_disks: AtomicUsize::new(0),
            away: AtomicUsize::new(0),
            unreadable: AtomicUsize::new(0),
            hidden: AtomicBool::new(false),
            japanese: AtomicBool::new(false),
            failed: Mutex::new(None),
            seen: Mutex::default(),
        }
    }

    /// Whether the folder `look` is of was not read before.
    fn first_time(&self, look: Look) -> bool {
        let mut seen = lock(&self.seen);
        let folder = (look.dev, look.ino);
        if seen.len() >= SEEN {
            return !seen.contains(&folder);
        }
        seen.insert(folder)
    }

    /// No entry comes any more: tell so, and let go of what only the walk
    /// needed.
    fn end(&self) {
        *lock(&self.seen) = HashSet::new();
        self.ended.store(true, Ordering::Release);
        self.wake.notify_all();
    }

    /// Whether no entry comes any more. Once it is true, every entry is
    /// in [`Names`].
    pub fn ended(&self) -> bool {
        self.ended.load(Ordering::Acquire)
    }

    /// Whether a limit ended the walk.
    pub fn full(&self) -> bool {
        self.full.load(Ordering::Relaxed)
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    /// Why the folder searched could not be read (once).
    pub fn take_failure(&self) -> Option<io::Error> {
        lock(&self.failed).take()
    }

    fn fail(&self, e: io::Error) {
        *lock(&self.failed) = Some(e);
        self.stop.store(true, Ordering::Relaxed);
    }

    /// The next folder to read; `None` once the walk is over. `last` is
    /// run by the thread that finds that nothing is left.
    fn next(&self, last: impl FnOnce()) -> Option<u32> {
        let mut queue = lock(&self.queue);
        loop {
            if self.stopped() || self.ended() {
                return None;
            }
            if let Some(dir) = queue.dirs.pop_front() {
                queue.busy += 1;
                return Some(dir);
            }
            if queue.busy == 0 {
                last();
                self.end();
                return None;
            }
            queue = self
                .wake
                .wait_timeout(queue, IDLE)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// A thread is done with what it took.
    fn done(&self) {
        let mut queue = lock(&self.queue);
        queue.busy = queue.busy.saturating_sub(1);
        if queue.busy == 0 {
            self.wake.notify_all();
        }
    }

    fn enqueue(&self, dirs: impl IntoIterator<Item = u32>) {
        lock(&self.queue).dirs.extend(dirs);
        self.wake.notify_all();
    }
}

/// A walk, running or done, with the names it found.
pub struct Scan {
    pub wanted: Wanted,
    pub progress: Arc<Progress>,
    pub names: Arc<RwLock<Names>>,
}

/// Counts a thread for as long as it lives, stuck ones included.
struct Alive(Arc<AtomicUsize>);

impl Alive {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Alive(Arc::clone(count))
    }
}

impl Drop for Alive {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Scan {
    /// Walk what is `wanted` on `threads` threads, counted in `alive`.
    pub fn start(
        wanted: Wanted,
        disk: &Arc<dyn Disk>,
        limits: Limits,
        threads: usize,
        alive: &Arc<AtomicUsize>,
    ) -> io::Result<Scan> {
        let scan = Scan {
            wanted,
            progress: Arc::new(Progress::new(limits)),
            names: Arc::default(),
        };
        for i in 0..threads.max(1) {
            let progress = Arc::clone(&scan.progress);
            let names = Arc::downgrade(&scan.names);
            let disk = Arc::clone(disk);
            let first = (i == 0).then(|| scan.wanted.clone());
            let counted = Alive::new(alive);
            let spawned = std::thread::Builder::new()
                .name("kura-find".into())
                .spawn(move || {
                    let _counted = counted;
                    work(&progress, &names, &*disk, first.as_ref());
                });
            match spawned {
                // Fewer threads do as well, but not none.
                Err(e) if i == 0 => return Err(e),
                Err(_) => break,
                Ok(_) => {}
            }
        }
        Ok(scan)
    }

    /// Stop the walk. Does not wait: its threads end at their next entry.
    pub fn stop(&self) {
        self.progress.stop.store(true, Ordering::Relaxed);
        self.progress.wake.notify_all();
    }
}

/// One thread of a walk. The `first` prepares it.
fn work(progress: &Progress, names: &Weak<RwLock<Names>>, disk: &dyn Disk, first: Option<&Wanted>) {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    fetch_nothing();
    if let Some(wanted) = first {
        match catch_unwind(AssertUnwindSafe(|| prepare(wanted, disk))) {
            Ok(Ok(ground)) => {
                let _ = progress.ground.set(ground);
                progress.enqueue([TOP]);
            }
            Ok(Err(e)) => progress.fail(e),
            Err(_) => progress.fail(io::Error::other("the search stopped unexpectedly")),
        }
        progress.done();
    }
    let settle = || {
        if let Some(names) = names.upgrade() {
            names
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .settle();
        }
    };
    let mut trail = Trail::default();
    while let Some(dir) = progress.next(settle) {
        // A panic (a bug) leaves one folder out, not the rest.
        let read = || read_folder(progress, names, disk, &mut trail, dir);
        if catch_unwind(AssertUnwindSafe(read)).is_err() {
            add(&progress.unreadable);
            trail = Trail::default();
        }
        add(&progress.read);
        progress.done();
    }
}

/// Look up the folder searched and what to leave out.
fn prepare(wanted: &Wanted, disk: &dyn Disk) -> io::Result<Ground> {
    let real = wanted.root.canonicalize()?;
    let dev = disk.open(&real)?.look()?.dev;
    let rules = Rules::new(wanted, &real);
    Ok(Ground { real, dev, rules })
}

/// The folders a thread has open: the one searched, and the one it read
/// last with those above it (the next one is mostly near). A folder is
/// only ever opened from the one it is in, so a link put in the place of
/// one of them meanwhile is not followed.
#[derive(Default)]
struct Trail {
    root: Option<Rc<dyn Folder>>,
    /// From the folder searched down, by number.
    open: Vec<(u32, Rc<dyn Folder>)>,
}

impl Trail {
    /// Open the folder `steps` (numbers and names, from the one searched
    /// at `real` down) lead to.
    fn reach(
        &mut self,
        disk: &dyn Disk,
        real: &Path,
        steps: &[(u32, OsString)],
    ) -> io::Result<Rc<dyn Folder>> {
        let root = match &self.root {
            Some(root) => Rc::clone(root),
            None => {
                let root: Rc<dyn Folder> = Rc::from(disk.open(real)?);
                self.root = Some(Rc::clone(&root));
                root
            }
        };
        let open = self.open.iter().zip(steps);
        let same = open.take_while(|((a, _), (b, _))| a == b).count();
        self.open.truncate(same);
        let mut at = self.open.last().map_or(root, |(_, f)| Rc::clone(f));
        for (number, name) in steps.iter().skip(same) {
            at = Rc::from(at.enter(name)?);
            // Deeper ones are opened each time: the fds are bounded.
            if self.open.len() < TRAIL {
                self.open.push((*number, Rc::clone(&at)));
            }
        }
        Ok(at)
    }
}

/// Whether a folder could not be opened because it is none any more (a
/// link or a file took its place).
fn no_folder(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::ELOOP | libc::ENOTDIR))
}

/// Read folder `dir`: its entries go to `names`, its folders to the queue.
fn read_folder(
    progress: &Progress,
    names: &Weak<RwLock<Names>>,
    disk: &dyn Disk,
    trail: &mut Trail,
    dir: u32,
) {
    let Some(ground) = progress.ground.get() else {
        return;
    };
    let mut steps: Vec<(u32, OsString)> = Vec::new();
    if dir != TOP {
        let Some(names) = names.upgrade() else {
            return;
        };
        let names = names.read().unwrap_or_else(PoisonError::into_inner);
        let mut at = Some(dir as usize);
        while let Some(i) = at {
            let number = u32::try_from(i).unwrap_or(TOP);
            steps.push((number, names.name(i).to_os_string()));
            at = names.parent(i);
        }
        steps.reverse();
    }
    let path: PathBuf = std::iter::once(ground.real.as_os_str())
        .chain(steps.iter().map(|(_, name)| name.as_os_str()))
        .collect();
    let trouble = |e: io::Error| {
        if fetch_refused(&e) {
            add(&progress.away);
        } else if dir == TOP {
            progress.fail(e);
        } else if !no_folder(&e) {
            add(&progress.unreadable);
        }
    };
    let folder = match trail.reach(disk, &ground.real, &steps) {
        Ok(folder) => folder,
        Err(e) => return trouble(e),
    };
    match folder.look() {
        Err(e) => return trouble(e),
        Ok(look) if look.dev != ground.dev => return add(&progress.other_disks),
        Ok(look) if look.away => return add(&progress.away),
        // Reached another way already (a firmlink, a bind mount).
        Ok(look) if !progress.first_time(look) => return,
        Ok(_) => {}
    }
    let mut batch: Vec<(OsString, bool)> = Vec::new();
    let listed = folder.list(&mut |item| {
        if progress.stopped() {
            return false;
        }
        // A `/` in a name (a broken or hostile filesystem) would lead
        // elsewhere.
        let Some((name, is_dir)) = item.ok().filter(|(n, _)| !n.as_bytes().contains(&b'/')) else {
            add(&progress.unreadable);
            return true;
        };
        match ground.rules.leaves_out(&*folder, &path, &name, is_dir) {
            Some(Left::Hidden) => progress.hidden.store(true, Ordering::Relaxed),
            Some(Left::Excluded) => add(&progress.excluded),
            None => batch.push((name, is_dir)),
        }
        batch.len() < BATCH || hand_over(progress, names, dir, &mut batch)
    });
    hand_over(progress, names, dir, &mut batch);
    if let Err(e) = listed {
        trouble(e);
    }
}

/// Add the `batch` read from folder `dir`; whether to read on.
fn hand_over(
    progress: &Progress,
    names: &Weak<RwLock<Names>>,
    dir: u32,
    batch: &mut Vec<(OsString, bool)>,
) -> bool {
    let batch = std::mem::take(batch);
    if batch.is_empty() {
        return true;
    }
    let Some(names) = names.upgrade() else {
        return false;
    };
    if batch.iter().any(|(name, _)| !name.is_ascii()) {
        progress.japanese.store(true, Ordering::Relaxed);
    }
    let mut dirs = Vec::new();
    let mut full = false;
    let mut kept = names.write().unwrap_or_else(PoisonError::into_inner);
    for (name, is_dir) in batch {
        match kept.push(dir, &name, is_dir, progress.limits) {
            Some(number) if is_dir => dirs.push(number),
            Some(_) => {}
            None => {
                full = true;
                break;
            }
        }
    }
    progress.found.store(kept.len(), Ordering::Relaxed);
    if full {
        // Kept maybe (`f` again): not with the room for more.
        kept.settle();
        drop(kept);
        progress.full.store(true, Ordering::Relaxed);
        progress.stop.store(true, Ordering::Relaxed);
        progress.end();
        return false;
    }
    drop(kept);
    if !dirs.is_empty() {
        progress.enqueue(dirs);
    }
    true
}

/// A name as text, its kana composed (macOS gives names decomposed), to
/// be matched.
pub fn text_of(name: &OsStr) -> String {
    match name.to_str() {
        Some(s) if s.is_ascii() => s.to_owned(),
        Some(s) => crate::migemo::compose(s),
        None => name.to_string_lossy().into_owned(),
    }
}
