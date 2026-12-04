//! Reading text for the `P` pane preview and the `Enter` viewer off the
//! event loop (#200), like images and documents ([`crate::preview`]).
//!
//! A [`TextLoader`] has one worker thread (started at the first request)
//! and keeps only the latest request: [`TextLoader::start`] replaces one
//! that has not started yet, and one being read stops at its next chunk
//! (the generation it was asked for is no longer the current one). So
//! moving the cursor quickly over files on a slow file system (an ssh
//! host, NFS) reads the last one, and a late result never replaces what
//! was asked for after it.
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
    let bytes = match request
        .fs
        .open_read(path)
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

struct Shared {
    slot: Mutex<Slot>,
    ready: Condvar,
    /// The generation wanted now; a load of another one stops.
    current: AtomicU64,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn worker(shared: Arc<Shared>, tx: mpsc::Sender<Done>) {
    loop {
        let (generation, request) = {
            let mut slot = shared.lock();
            loop {
                if slot.closed {
                    return;
                }
                if let Some(next) = slot.request.take() {
                    break next;
                }
                slot = shared.ready.wait(slot).unwrap_or_else(|e| e.into_inner());
            }
        };
        let cancelled = || shared.current.load(Ordering::SeqCst) != generation;
        if let Some(loaded) = load(&request, &cancelled) {
            if !cancelled() && tx.send(Done { generation, loaded }).is_err() {
                return;
            }
        }
    }
}

/// See the module.
pub struct TextLoader {
    shared: Arc<Shared>,
    tx: mpsc::Sender<Done>,
    results: mpsc::Receiver<Done>,
    started: bool,
    /// Generation of the request whose result is awaited.
    pending: Option<u64>,
    next: u64,
    /// Read on the worker thread (off in tests unless turned on).
    pub threaded: bool,
    /// See [`GRACE`].
    pub grace: Duration,
}

impl TextLoader {
    pub fn new() -> Self {
        let (tx, results) = mpsc::channel();
        TextLoader {
            shared: Arc::new(Shared {
                slot: Mutex::default(),
                ready: Condvar::new(),
                current: AtomicU64::new(0),
            }),
            tx,
            results,
            started: false,
            pending: None,
            next: 0,
            threaded: !cfg!(test),
            grace: GRACE,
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
        self.shared.lock().request = Some((generation, request));
        self.shared.ready.notify_one();
        if !self.started {
            self.started = true;
            let (shared, tx) = (self.shared.clone(), self.tx.clone());
            std::thread::spawn(move || worker(shared, tx));
        }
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

    /// Forget the pending request; a read of it stops at its next chunk.
    pub fn cancel(&mut self) {
        if self.pending.take().is_some() {
            self.bump();
            self.shared.lock().request = None;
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
        None
    }

    /// Whether a result is awaited (the event loop then polls often).
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    fn bump(&mut self) -> u64 {
        self.next += 1;
        self.shared.current.store(self.next, Ordering::SeqCst);
        self.next
    }
}

impl Drop for TextLoader {
    /// The worker ends after what it reads now (a read stuck on a host is
    /// not waited for).
    fn drop(&mut self) {
        self.shared.current.store(u64::MAX, Ordering::SeqCst);
        self.shared.lock().closed = true;
        self.shared.ready.notify_all();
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
                    reads: self.reads.clone(),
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
        let cut = load(&request(fs.clone(), &big, Some(256 * 1024)), &never);
        assert_eq!(lines(cut), 128 * 1024);
        assert_eq!(
            lines(load(&request(fs.clone(), &big, None), &never)),
            300 * 1024
        );

        let bin = dir.path().join("x.bin");
        std::fs::write(&bin, [0u8, 159, 146, 150]).unwrap();
        let shown = load(&request(fs.clone(), &bin, Some(1024)), &never).unwrap();
        assert_eq!(title(&shown), "message: Binary file");
        let viewed = load(&request(fs.clone(), &bin, None), &never).unwrap();
        assert_eq!(title(&viewed), "failed: stream did not contain valid UTF-8");
        let folder = load(&request(fs.clone(), dir.path(), Some(1024)), &never).unwrap();
        assert_eq!(title(&folder), "message: Directory");
        let missing = load(
            &request(fs.clone(), &dir.path().join("no"), Some(1)),
            &never,
        );
        assert!(matches!(missing, Some(Loaded::Failed(_))));

        let py = dir.path().join("tool");
        std::fs::write(&py, "#!/usr/bin/env python3\nprint(1)\n").unwrap();
        let Some(Loaded::Text(doc)) = load(&request(fs.clone(), &py, Some(1024)), &never) else {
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
        let reads = slow.reads.clone();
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
        let open = slow.open.clone();
        let fs: Arc<dyn Fs> = Arc::new(slow);
        let mut loader = TextLoader::new();
        loader.threaded = true;

        // The event loop is not held up by the slow file beyond the grace.
        let start = Instant::now();
        assert!(loader
            .start(request(fs.clone(), &slow_file, Some(1024)))
            .is_none());
        assert!(start.elapsed() < Duration::from_secs(5));
        assert!(loader.busy());
        // Long, so that waiting for it would show (not timing-sensitive).
        loader.grace = Duration::from_secs(10);
        // Asked for another file meanwhile: no grace waited for.
        let start = Instant::now();
        assert!(loader
            .start(request(fs.clone(), &fast_file, Some(1024)))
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
        let open = slow.open.clone();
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
