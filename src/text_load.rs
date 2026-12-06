//! Reading text for the `P` pane preview and the `Enter` viewer off the
//! event loop (#200), like images and documents ([`crate::preview`]).
//! Only reading the file and rendering it (decoding, highlighting) move
//! off; looking the entry up (its modification time for the preview,
//! whether it is a folder for `Enter`) is still done on the event loop.
//!
//! A [`TextLoader`] has one worker thread (started at the first request)
//! and keeps only the latest request: [`TextLoader::start`] replaces one
//! that has not started yet, and one being read stops at its next read
//! (the generation it was asked for is no longer the current one): every
//! 64 KiB, and on an ssh host every round trip, 64 KiB for the preview and
//! up to 512 KiB for the viewer ([`crate::vfs::Fs::open_read_by`]). So
//! moving the cursor quickly over files on a slow file system (an ssh
//! host, NFS) reads the last one, and a late result never replaces what
//! was asked for after it.
//!
//! A worker that panics answers with an error; one that has read a
//! request for longer than [`STUCK`] (a frozen file system) is left to
//! itself and the next request gets a new thread (at most [`MAX_LEFT`]
//! are left at a time). FIFOs and devices are not read at all
//! ([`is_special`]).
//!
//! The worker reads, decodes and highlights ([`TextDoc::for_file`]); the
//! event loop takes the result with [`TextLoader::poll`]. A file read
//! within [`GRACE`] is shown at once, without "Loading…" in between.
//!
//! Tests read on the spot ([`TextLoader::threaded`] off) unless a test
//! turns it on.

use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::i18n::Tr;
use crate::text_view::{decode_prefix, TextDoc};
use crate::vfs::Fs;

/// How long a new request is waited for before "Loading…" is shown, so
/// that a small local file does not flicker.
pub const GRACE: Duration = Duration::from_millis(40);
/// Read at most this much at a time; a request no longer wanted stops
/// between reads.
const CHUNK: usize = 64 * 1024;
/// Shown while the file is read.
pub const LOADING: Tr = Tr::new("Loading…", "読み込み中…");
/// Shown instead of reading a FIFO, a device or a socket.
pub const NOT_REGULAR: Tr = Tr::new("Not a regular file", "通常のファイルではない");

/// Whether `meta` (followed links) is neither a file nor a folder: a FIFO,
/// a device, a socket, whose reading may never end.
pub fn is_special(meta: &std::fs::Metadata) -> bool {
    let kind = meta.file_type();
    !kind.is_file() && !kind.is_dir()
}

/// What to read.
pub struct Request {
    pub fs: Arc<dyn Fs>,
    pub path: PathBuf,
    /// Bytes read at most, and the start of a file is shown even when cut
    /// in a character or binary (the pane preview). `None`: the whole file,
    /// which must be UTF-8 (the viewer).
    pub limit: Option<usize>,
    /// A Markdown file is shown as its source (`T` / `m`).
    pub markdown_source: bool,
    /// Largest archive read from start to end to list it (a tar on an
    /// ssh host, `[preview] remote_max_size`); `None`: any.
    pub stream_max: Option<u64>,
}

/// What was read.
pub enum Loaded {
    Text(TextDoc),
    /// Not shown as text: a folder or a binary file.
    Message(String),
    /// Could not be read.
    Failed(io::Error),
}

/// Read and render `request`; `None` when `cancelled` said so meanwhile.
pub fn load(request: &Request, cancelled: &dyn Fn() -> bool) -> Option<Loaded> {
    let path = &request.path;
    let title = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if request.limit.is_some() && request.fs.is_dir(path) {
        let text = Tr::new("Directory", "フォルダ");
        return Some(Loaded::Message(text.get().to_string()));
    }
    // A folder named like an archive was caught above (the preview) or
    // entered (`Enter`).
    if let Some(kind) = crate::archive::kind(path) {
        // Inside an archive each part of it would be unpacked again.
        if request.fs.archive_base().is_some() {
            let text = crate::archive_fs::NESTED.get().to_string();
            return Some(Loaded::Message(text));
        }
        return load_archive(request, kind, title, cancelled);
    }
    let bytes = match request
        .fs
        .open_read_by(path, step(request.limit))
        .and_then(|mut r| read_up_to(&mut r, request.limit, cancelled))
    {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return None,
        Err(e) => return Some(Loaded::Failed(e)),
    };
    if cancelled() {
        return None;
    }
    let text = match request.limit {
        Some(_) => match decode_prefix(&bytes) {
            Some(text) => text,
            None => {
                let text = Tr::new("Binary file", "バイナリファイル");
                return Some(Loaded::Message(text.get().to_string()));
            }
        },
        None => match std::str::from_utf8(&bytes) {
            Ok(text) => text,
            // As `read_to_string` says it.
            Err(_) => {
                let e = io::Error::new(
                    io::ErrorKind::InvalidData,
                    "stream did not contain valid UTF-8",
                );
                return Some(Loaded::Failed(e));
            }
        },
    };
    let mut doc = TextDoc::for_file(title, path, text);
    doc.show_markdown_source(request.markdown_source);
    Some(Loaded::Text(doc))
}

/// The table of contents of an archive ([`crate::archive`]), in place
/// of its bytes.
fn load_archive(
    request: &Request,
    kind: crate::archive::Kind,
    title: String,
    cancelled: &dyn Fn() -> bool,
) -> Option<Loaded> {
    use crate::archive::{self, Error, Limits};
    let limits = Limits {
        stream_max: request.stream_max,
        ..Limits::default()
    };
    match archive::list(&request.fs, &request.path, kind, limits, cancelled)? {
        Ok(listing) => Some(Loaded::Text(TextDoc::plain(
            title,
            &archive::render(&listing),
        ))),
        Err(Error::Io(e)) => Some(Loaded::Failed(e)),
        Err(e) => Some(Loaded::Message(e.message())),
    }
}

/// Bytes fetched per round trip from an ssh host ([`Fs::open_read_by`]):
/// [`CHUNK`] for the preview, so that it reads no more than its limit and
/// stops soon when no longer wanted; the most for the viewer, which reads
/// the whole file (up to 512 KiB at a time, stopping between them).
fn step(limit: Option<usize>) -> usize {
    match limit {
        Some(_) => CHUNK,
        None => usize::MAX,
    }
}

/// Read `r` to its end, or `limit` bytes. `None` when `cancelled`.
fn read_up_to(
    r: &mut dyn Read,
    limit: Option<usize>,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    let mut chunk = vec![0; CHUNK];
    loop {
        if cancelled() {
            return Ok(None);
        }
        let want = limit.map_or(CHUNK, |l| CHUNK.min(l - bytes.len()));
        if want == 0 {
            return Ok(Some(bytes));
        }
        match r.read(&mut chunk[..want]) {
            Ok(0) => return Ok(Some(bytes)),
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

struct Done {
    generation: u64,
    loaded: Loaded,
}

#[derive(Default)]
struct Slot {
    request: Option<(u64, Request)>,
    closed: bool,
}

/// One worker thread: its request slot and what it is doing.
struct Worker {
    slot: Mutex<Slot>,
    ready: Condvar,
    /// Since when it reads a request (`None`: waiting for one).
    since: Mutex<Option<Instant>>,
    /// Cleared when the thread ends (also by a panic).
    alive: std::sync::atomic::AtomicBool,
}

impl Worker {
    fn new() -> Arc<Self> {
        Arc::new(Worker {
            slot: Mutex::default(),
            ready: Condvar::new(),
            since: Mutex::new(None),
            alive: std::sync::atomic::AtomicBool::new(true),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Whether it has been reading one request for `stuck` or longer.
    fn stuck(&self, stuck: Duration) -> bool {
        let since = *self
            .since
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        since.is_some_and(|t| t.elapsed() >= stuck)
    }

    /// Let it end after what it reads now.
    fn close(&self) {
        self.lock().closed = true;
        self.ready.notify_all();
    }
}

/// Clears [`Worker::alive`] when the thread ends, however it ends.
struct Ending(Arc<Worker>);

impl Drop for Ending {
    fn drop(&mut self) {
        self.0.alive.store(false, Ordering::SeqCst);
    }
}

/// A worker reading one request for this long is left to itself (a read
/// stuck on a frozen file system or a FIFO); the next request gets a new
/// thread. Its late result has an old generation and is dropped.
const STUCK: Duration = Duration::from_secs(3);
/// At most this many workers left to themselves run at a time; past it a
/// request waits for the current worker instead of starting another.
const MAX_LEFT: usize = 4;

/// Why there is no result: the worker panicked or ended.
fn stopped() -> io::Error {
    io::Error::other("the text could not be read (the reader stopped)")
}

fn worker(me: Arc<Worker>, current: Arc<AtomicU64>, tx: mpsc::Sender<Done>) {
    let _ending = Ending(Arc::clone(&me));
    loop {
        let (generation, request) = {
            let mut slot = me.lock();
            loop {
                if slot.closed {
                    return;
                }
                if let Some(next) = slot.request.take() {
                    break next;
                }
                slot = me
                    .ready
                    .wait(slot)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        };
        *me.since
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now());
        let cancelled = || current.load(Ordering::SeqCst) != generation;
        // Reading on in a compressed tar to a member stops too (#204).
        let now = Arc::clone(&current);
        let _stop =
            crate::progress::watch_stop(Box::new(move || now.load(Ordering::SeqCst) != generation));
        // A panic (a bug, or in the highlighter) answers the request
        // instead of leaving it "Loading…" for good (like `crate::task`).
        let loaded =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| load(&request, &cancelled)))
                .unwrap_or_else(|_| Some(Loaded::Failed(stopped())));
        *me.since
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        if let Some(loaded) = loaded {
            if !cancelled() && tx.send(Done { generation, loaded }).is_err() {
                return;
            }
        }
    }
}

/// See the module.
pub struct TextLoader {
    /// The worker taking requests (`None` before the first).
    worker: Option<Arc<Worker>>,
    /// Workers left to themselves ([`STUCK`]), until they end.
    left: Vec<Arc<Worker>>,
    /// The generation wanted now; a load of another one stops.
    current: Arc<AtomicU64>,
    tx: mpsc::Sender<Done>,
    results: mpsc::Receiver<Done>,
    /// Generation of the request whose result is awaited.
    pending: Option<u64>,
    next: u64,
    /// Read on the worker thread (off in tests unless turned on).
    pub threaded: bool,
    /// See [`GRACE`].
    pub grace: Duration,
    /// See [`STUCK`].
    pub stuck: Duration,
}

impl TextLoader {
    pub fn new() -> Self {
        let (tx, results) = mpsc::channel();
        TextLoader {
            worker: None,
            left: Vec::new(),
            current: Arc::new(AtomicU64::new(0)),
            tx,
            results,
            pending: None,
            next: 0,
            threaded: !cfg!(test),
            grace: GRACE,
            stuck: STUCK,
        }
    }

    /// Read `request` instead of what is pending. Its result when it was
    /// read within [`TextLoader::grace`] (always without
    /// [`TextLoader::threaded`]); else it comes from [`TextLoader::poll`].
    /// The grace is not waited for while another request was pending: the
    /// cursor moves over slow files then.
    pub fn start(&mut self, request: Request) -> Option<Loaded> {
        let was_idle = self.pending.is_none();
        let generation = self.bump();
        if !self.threaded {
            self.pending = None;
            return load(&request, &|| false);
        }
        self.pending = Some(generation);
        let worker = self.worker();
        worker.lock().request = Some((generation, request));
        worker.ready.notify_one();
        if !was_idle {
            return None;
        }
        let deadline = Instant::now() + self.grace;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.results.recv_timeout(left) {
                Ok(done) if done.generation == generation => {
                    self.pending = None;
                    return Some(done.loaded);
                }
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    }

    /// The worker to give a request to: a new one when there is none, it
    /// ended, or it is stuck (and not too many are stuck already).
    #[expect(
        clippy::expect_used,
        reason = "a worker was kept or started just above"
    )]
    fn worker(&mut self) -> Arc<Worker> {
        self.left.retain(|w| w.alive());
        let replace = match &self.worker {
            None => true,
            Some(w) if !w.alive() => true,
            Some(w) => w.stuck(self.stuck) && self.left.len() < MAX_LEFT,
        };
        if replace {
            if let Some(old) = self.worker.take() {
                old.close();
                if old.alive() {
                    self.left.push(old);
                }
            }
            let w = Worker::new();
            let (me, current, tx) = (Arc::clone(&w), Arc::clone(&self.current), self.tx.clone());
            std::thread::spawn(move || worker(me, current, tx));
            self.worker = Some(w);
        }
        self.worker.clone().expect("a worker")
    }

    /// Forget the pending request; a read of it stops at its next chunk.
    pub fn cancel(&mut self) {
        if self.pending.take().is_some() {
            self.bump();
            if let Some(w) = &self.worker {
                w.lock().request = None;
            }
        }
    }

    /// The result of the pending request, once it is read.
    pub fn poll(&mut self) -> Option<Loaded> {
        while let Ok(done) = self.results.try_recv() {
            if Some(done.generation) == self.pending {
                self.pending = None;
                return Some(done.loaded);
            }
        }
        // Its worker ended without answering.
        if self.pending.is_some() && self.worker.as_ref().is_some_and(|w| !w.alive()) {
            self.pending = None;
            return Some(Loaded::Failed(stopped()));
        }
        None
    }

    /// Whether a result is awaited (the event loop then polls often).
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    fn bump(&mut self) -> u64 {
        self.next += 1;
        self.current.store(self.next, Ordering::SeqCst);
        self.next
    }
}

impl Drop for TextLoader {
    /// The workers end after what they read now (a read stuck on a host
    /// is not waited for).
    fn drop(&mut self) {
        self.current.store(u64::MAX, Ordering::SeqCst);
        for w in self.worker.iter().chain(&self.left) {
            w.close();
        }
    }
}

/// A slow file system for tests.
#[cfg(test)]
pub mod slow {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use crate::vfs::{Entry, Fs, LocalFs, Metadata};

    /// [`LocalFs`], but opening a file whose name starts with `slow`
    /// waits until `open` is set (at most 20 s), and reading one whose
    /// name starts with `drip` gives 1 KiB per read, 2 ms apart, counted
    /// in `reads`. With `busy`, opening any file is
    /// [`crate::sftp::BUSY`]. Files opened are counted in `opens`.
    #[derive(Default)]
    pub struct SlowFs {
        pub open: Arc<AtomicBool>,
        pub reads: Arc<AtomicUsize>,
        pub opens: Arc<AtomicUsize>,
        pub busy: bool,
        /// Opening a file named `panic…` panics.
        pub panics: bool,
    }

    struct Drip {
        inner: Box<dyn io::Read + Send>,
        reads: Arc<AtomicUsize>,
    }

    impl io::Read for Drip {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            std::thread::sleep(Duration::from_millis(2));
            self.reads.fetch_add(1, Ordering::SeqCst);
            let n = buf.len().min(1024);
            self.inner.read(&mut buf[..n])
        }
    }

    fn starts(p: &Path, prefix: &str) -> bool {
        p.file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with(prefix))
    }

    impl Fs for SlowFs {
        fn read_dir_all(&self, dir: &Path) -> io::Result<Vec<io::Result<Entry>>> {
            LocalFs.read_dir_all(dir)
        }
        fn metadata(&self, p: &Path) -> io::Result<Metadata> {
            LocalFs.metadata(p)
        }
        fn symlink_metadata(&self, p: &Path) -> io::Result<Metadata> {
            LocalFs.symlink_metadata(p)
        }
        fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
            LocalFs.canonicalize(p)
        }
        fn read_link(&self, p: &Path) -> io::Result<PathBuf> {
            LocalFs.read_link(p)
        }
        fn symlink(&self, t: &Path, l: &Path) -> io::Result<()> {
            LocalFs.symlink(t, l)
        }
        fn create_dir(&self, p: &Path) -> io::Result<()> {
            LocalFs.create_dir(p)
        }
        fn remove_file(&self, p: &Path) -> io::Result<()> {
            LocalFs.remove_file(p)
        }
        fn remove_dir(&self, p: &Path) -> io::Result<()> {
            LocalFs.remove_dir(p)
        }
        fn remove_dir_all(&self, p: &Path) -> io::Result<()> {
            LocalFs.remove_dir_all(p)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            LocalFs.rename(from, to)
        }
        fn open_read(&self, p: &Path) -> io::Result<Box<dyn io::Read + Send>> {
            self.opens.fetch_add(1, Ordering::SeqCst);
            assert!(!(self.panics && starts(p, "panic")), "a bug while reading");
            if self.busy {
                return Err(crate::sftp::busy());
            }
            if starts(p, "slow") {
                let start = Instant::now();
                while !self.open.load(Ordering::SeqCst) {
                    if start.elapsed() > Duration::from_secs(20) {
                        return Err(io::Error::other("never opened"));
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
            let inner = LocalFs.open_read(p)?;
            if starts(p, "drip") {
                return Ok(Box::new(Drip {
                    inner,
                    reads: Arc::clone(&self.reads),
                }));
            }
            Ok(inner)
        }
        fn open_write(&self, p: &Path) -> io::Result<Box<dyn io::Write + Send>> {
            LocalFs.open_write(p)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::slow::SlowFs;
    use super::*;
    use crate::text_view::Renderer;
    use crate::vfs::LocalFs;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    fn request(fs: Arc<dyn Fs>, path: &Path, limit: Option<usize>) -> Request {
        Request {
            fs,
            stream_max: None,
            path: path.to_path_buf(),
            limit,
            markdown_source: false,
        }
    }

    fn title(loaded: &Loaded) -> String {
        match loaded {
            Loaded::Text(doc) => doc.title.clone(),
            Loaded::Message(m) => format!("message: {m}"),
            Loaded::Failed(e) => format!("failed: {e}"),
        }
    }

    /// Poll until a result comes (at most 10 s).
    fn wait(loader: &mut TextLoader) -> Loaded {
        let start = Instant::now();
        loop {
            if let Some(loaded) = loader.poll() {
                return loaded;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "no result");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn the_preview_reads_the_start_and_the_viewer_all_of_it() {
        let dir = tempfile::tempdir().unwrap();
        let fs: Arc<dyn Fs> = Arc::new(LocalFs);
        let big = dir.path().join("big.txt");
        std::fs::write(&big, "x\n".repeat(300 * 1024)).unwrap();
        let never = || false;
        let lines = |l: Option<Loaded>| match l {
            Some(Loaded::Text(doc)) => doc.lines.len(),
            _ => panic!("not text"),
        };
        let cut = load(&request(Arc::clone(&fs), &big, Some(256 * 1024)), &never);
        assert_eq!(lines(cut), 128 * 1024);
        assert_eq!(
            lines(load(&request(Arc::clone(&fs), &big, None), &never)),
            300 * 1024
        );

        let bin = dir.path().join("x.bin");
        std::fs::write(&bin, [0u8, 159, 146, 150]).unwrap();
        let shown = load(&request(Arc::clone(&fs), &bin, Some(1024)), &never).unwrap();
        assert_eq!(title(&shown), "message: Binary file");
        let viewed = load(&request(Arc::clone(&fs), &bin, None), &never).unwrap();
        assert_eq!(title(&viewed), "failed: stream did not contain valid UTF-8");
        let folder = load(&request(Arc::clone(&fs), dir.path(), Some(1024)), &never).unwrap();
        assert_eq!(title(&folder), "message: Directory");
        let missing = load(
            &request(Arc::clone(&fs), &dir.path().join("no"), Some(1)),
            &never,
        );
        assert!(matches!(missing, Some(Loaded::Failed(_))));

        let py = dir.path().join("tool");
        std::fs::write(&py, "#!/usr/bin/env python3\nprint(1)\n").unwrap();
        let Some(Loaded::Text(doc)) = load(&request(Arc::clone(&fs), &py, Some(1024)), &never)
        else {
            panic!("not text");
        };
        assert_eq!(doc.renderer, Renderer::Syntax("Python".into()));

        // Markdown as asked for, built on the worker.
        let md = dir.path().join("a.md");
        std::fs::write(&md, "# A\n").unwrap();
        let mut req = request(fs, &md, Some(1024));
        req.markdown_source = true;
        let Some(Loaded::Text(doc)) = load(&req, &never) else {
            panic!("not text");
        };
        assert!(doc.shows_markdown_source());
    }

    #[test]
    fn a_cancelled_read_stops_between_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let drip = dir.path().join("drip.txt");
        std::fs::write(&drip, "y".repeat(512 * 1024)).unwrap();
        let slow = SlowFs::default();
        let reads = Arc::clone(&slow.reads);
        let fs: Arc<dyn Fs> = Arc::new(slow);
        let stop = AtomicBool::new(false);
        let cancelled = || {
            // Asked for something else after a few reads.
            if reads.load(Ordering::SeqCst) >= 3 {
                stop.store(true, Ordering::SeqCst);
            }
            stop.load(Ordering::SeqCst)
        };
        assert!(load(&request(fs, &drip, None), &cancelled).is_none());
        assert!(reads.load(Ordering::SeqCst) < 10, "stopped early");
    }

    #[test]
    fn only_the_latest_request_is_shown() {
        let dir = tempfile::tempdir().unwrap();
        let slow_file = dir.path().join("slow.txt");
        let fast_file = dir.path().join("fast.txt");
        std::fs::write(&slow_file, "slow\n").unwrap();
        std::fs::write(&fast_file, "fast\n").unwrap();
        let slow = SlowFs::default();
        let open = Arc::clone(&slow.open);
        let fs: Arc<dyn Fs> = Arc::new(slow);
        let mut loader = TextLoader::new();
        loader.threaded = true;

        // The event loop is not held up by the slow file beyond the grace.
        let start = Instant::now();
        assert!(loader
            .start(request(Arc::clone(&fs), &slow_file, Some(1024)))
            .is_none());
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(loader.busy());
        // Long, so that waiting for it would show (not timing-sensitive).
        loader.grace = Duration::from_secs(10);
        // Asked for another file meanwhile: no grace waited for.
        let start = Instant::now();
        assert!(loader
            .start(request(Arc::clone(&fs), &fast_file, Some(1024)))
            .is_none());
        assert!(start.elapsed() < Duration::from_secs(5));
        open.store(true, Ordering::SeqCst);
        assert_eq!(title(&wait(&mut loader)), "fast.txt");
        assert!(!loader.busy());
        // The slow one never comes, also later.
        std::thread::sleep(Duration::from_millis(50));
        assert!(loader.poll().is_none());
    }

    #[test]
    fn a_cancelled_request_is_never_shown() {
        let dir = tempfile::tempdir().unwrap();
        let slow_file = dir.path().join("slow.txt");
        std::fs::write(&slow_file, "slow\n").unwrap();
        let slow = SlowFs::default();
        let open = Arc::clone(&slow.open);
        let fs: Arc<dyn Fs> = Arc::new(slow);
        let mut loader = TextLoader::new();
        loader.threaded = true;
        assert!(loader.start(request(fs, &slow_file, Some(1024))).is_none());
        loader.cancel();
        assert!(!loader.busy());
        open.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(50));
        assert!(loader.poll().is_none());
    }

    #[test]
    fn a_panic_while_reading_is_an_error_and_the_next_file_still_loads() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("panic.txt");
        let good = dir.path().join("good.txt");
        std::fs::write(&bad, "x\n").unwrap();
        std::fs::write(&good, "good\n").unwrap();
        let fs: Arc<dyn Fs> = Arc::new(SlowFs {
            panics: true,
            ..Default::default()
        });
        let mut loader = TextLoader::new();
        loader.threaded = true;
        loader.grace = Duration::ZERO;
        let _ = loader.start(request(Arc::clone(&fs), &bad, Some(1024)));
        assert!(title(&wait(&mut loader)).starts_with("failed: "));
        assert!(!loader.busy());
        let _ = loader.start(request(fs, &good, Some(1024)));
        assert_eq!(title(&wait(&mut loader)), "good.txt");
    }

    #[test]
    fn a_stuck_read_is_left_and_the_next_file_gets_a_new_thread() {
        let dir = tempfile::tempdir().unwrap();
        let slow_file = dir.path().join("slow.txt");
        let fast_file = dir.path().join("fast.txt");
        std::fs::write(&slow_file, "slow\n").unwrap();
        std::fs::write(&fast_file, "fast\n").unwrap();
        let slow = SlowFs::default();
        let open = Arc::clone(&slow.open);
        let fs: Arc<dyn Fs> = Arc::new(slow);
        let mut loader = TextLoader::new();
        loader.threaded = true;
        loader.grace = Duration::ZERO;
        loader.stuck = Duration::from_millis(20);
        // Stuck ones pile up only to the limit.
        for _ in 0..MAX_LEFT + 3 {
            let _ = loader.start(request(Arc::clone(&fs), &slow_file, Some(1024)));
            std::thread::sleep(Duration::from_millis(60));
        }
        assert_eq!(loader.left.len(), MAX_LEFT);
        open.store(true, Ordering::SeqCst);
        let _ = loader.start(request(Arc::clone(&fs), &fast_file, Some(1024)));
        assert_eq!(title(&wait(&mut loader)), "fast.txt");
        // Once they end, they are let go of.
        let start = Instant::now();
        while loader.left.iter().any(|w| w.alive()) {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        open.store(false, Ordering::SeqCst);
        let _ = loader.start(request(Arc::clone(&fs), &slow_file, Some(1024)));
        std::thread::sleep(Duration::from_millis(60));
        let _ = loader.start(request(fs, &fast_file, Some(1024)));
        assert_eq!(loader.left.len(), 1, "the ended ones are gone");
        assert_eq!(title(&wait(&mut loader)), "fast.txt");
        open.store(true, Ordering::SeqCst);
    }

    #[test]
    fn a_file_read_within_the_grace_is_shown_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("small.rs");
        std::fs::write(&small, "fn main() {}\n").unwrap();
        let mut loader = TextLoader::new();
        loader.threaded = true;
        // Generous here: a busy test machine is slow to start the thread.
        loader.grace = Duration::from_secs(10);
        let fs: Arc<dyn Fs> = Arc::new(LocalFs);
        let loaded = loader.start(request(fs, &small, Some(1024)));
        assert_eq!(title(&loaded.expect("at once")), "small.rs");
        assert!(!loader.busy());
    }
}
