//! Image / video preview: background loading, prefetch and cache.
//!
//! Decoding (image crate, ffmpeg) and encoding for the terminal graphics
//! protocol (ratatui-image's `resize_encode`) both run on worker threads, so
//! keys keep working while a large image or a video thumbnail loads. The UI
//! shows Tr::new("Loading…", "読み込み中…") meanwhile.
//!
//! - Only the latest request matters: [`Previewer::show`] replaces every load
//!   that has not started yet, so pressing `j` repeatedly loads the last
//!   image (plus its neighbours), not every image passed on the way.
//! - The previous / next media entries are prefetched ([`PREFETCH`] in each
//!   direction) and encoded for the last known pane size, so stepping to them
//!   is usually instant.
//! - Office documents not converted yet go to a worker of their own
//!   ([`Lane::Convert`]): LibreOffice may take up to
//!   [`document::CONVERT_TIMEOUT`], and images, videos and PDF pages keep
//!   loading meanwhile (#107). Only one conversion runs at a time, and one
//!   the cursor left before it started is dropped from the queue.
//! - Loaded previews are cached, bounded by [`CACHE_ENTRIES`] and
//!   [`CACHE_BYTES`]; the cache is dropped when the preview is closed.
//! - The encoding depends on the pane size. When it changes, the decoded image
//!   kept in the protocol is re-encoded on a worker (no decoding again).
//!
//! [`Previewer`] does not depend on the app mode or the file list, so any
//! view can own one (the `Enter` gallery uses `App::preview`):
//!
//! 1. [`Previewer::show`] with the path to show and the paths to prefetch
//!    ([`prefetch_around`] picks them from a list).
//! 2. In the event loop, [`Previewer::poll`] takes finished work (redraw when
//!    it returns true); poll more often while [`Previewer::busy`].
//! 3. [`Previewer::draw`] draws it with a titled border, or
//!    [`Previewer::draw_body`] draws only the image and info lines into an
//!    area. The size drawn into is what the workers encode for.
//! 4. [`Previewer::close`] when it is no longer shown, or
//!    [`Previewer::hide`] to stop showing but keep the cache (the `P` pane
//!    preview, while the cursor is on a non-media entry).
//!
//! Files on an ssh host ([`Origin::Remote`], shown with
//! [`Previewer::show_from`]) are first fetched over SFTP by the worker into
//! the session directory (up to `[preview] remote_max_size`, by default
//! [`REMOTE_PREVIEW_MAX`]), then decoded or
//! converted like local ones. The fetched copies are keyed by host, path,
//! modification time and size, and removed with the directory when kura
//! exits. Cached previews are keyed by host and path too, so a file on a
//! host is never mistaken for a local file at the same path.

use crate::i18n::{tf, Tr};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use image::DynamicImage;
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect, Size},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};
use ratatui_image::picker::Picker;

use crate::pic::{self, Pic, ViewKey};
use crate::vfs::Fs;
use crate::zoom::{Crop, Pan, Zoom};
use crate::{document, html, html_serve, media};

/// Largest file fetched from an ssh host for a preview, unless the config
/// file sets `[preview] remote_max_size`. Local files have no limit; over
/// ssh the whole file is copied first.
pub const REMOTE_PREVIEW_MAX: u64 = 64 << 20;

/// Media entries prefetched on each side of the shown one.
pub const PREFETCH: usize = 1;
/// Most previews kept in memory (the shown one plus its neighbours, and a
/// little room for stepping back and forth).
pub const CACHE_ENTRIES: usize = 5;
/// Rough memory bound for the cache. A decoded image is at most
/// 2048 x 2048 RGBA = 16 MiB; the encoded data is counted as the same size
/// again (see [`Entry::bytes`]).
pub const CACHE_BYTES: usize = 128 << 20;
/// Worker threads for images, videos and document pages: one can run a
/// slow ffmpeg prefetch while the other loads the entry the user is waiting
/// for. Office conversions have one more worker of their own (see
/// [`Lane`]).
const WORKERS: usize = 2;

/// How long the view must stay put after `+` `-` `=` `H` `J` `K` `L`
/// before the image is made for it: keys pressed in a row send one image,
/// not one each (#227).
const SETTLE: Duration = Duration::from_millis(120);

/// Which workers take a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lane {
    /// Encodes, images, videos, PDFs and converted Office documents.
    Load,
    /// Office documents still to be converted (LibreOffice, up to a
    /// minute): one worker, so one conversion at a time.
    Convert,
}

/// The lane loading `target` takes: a file on a host is fetched first, so
/// whether it was converted is not known yet. HTML files a browser has
/// to draw take it too, so only one browser runs at a time.
fn lane_of(target: &Target, cache: &Path, tools: &document::Tools) -> Lane {
    let slow = match target.host {
        Some(_) => {
            document::kind(&target.path) == Some(document::DocKind::Office)
                || html::is_html(&target.path)
        }
        None if html::is_html(&target.path) => {
            html::needs_render(&target.path, target.page, cache, tools)
        }
        None => document::needs_conversion(&target.path, cache),
    };
    if slow {
        Lane::Convert
    } else {
        Lane::Load
    }
}

/// Index of the `n`-th media entry after (`forward`) or before `from`, and
/// how many steps were actually taken. Fewer than `n` steps means the end of
/// the list was reached; with 0 steps the index is `from`.
///
/// `is_media[i]` tells whether entry `i` is an image or a video (folders and
/// other files are skipped).
pub fn step_media(is_media: &[bool], from: usize, n: usize, forward: bool) -> (usize, usize) {
    let len = is_media.len();
    let hits: Vec<usize> = if forward {
        (from.saturating_add(1)..len)
            .filter(|&i| is_media[i])
            .take(n)
            .collect()
    } else {
        (0..from.min(len))
            .rev()
            .filter(|&i| is_media[i])
            .take(n)
            .collect()
    };
    (hits.last().copied().unwrap_or(from), hits.len())
}

/// Media entries to prefetch around `idx`: the ones in the direction of
/// travel first.
pub fn prefetch_around(is_media: &[bool], idx: usize, forward: bool) -> Vec<usize> {
    let side = |dir: bool| {
        let mut out = Vec::new();
        let mut at = idx;
        for _ in 0..PREFETCH {
            let (next, steps) = step_media(is_media, at, 1, dir);
            if steps == 0 {
                break;
            }
            out.push(next);
            at = next;
        }
        out
    };
    let mut out = side(forward);
    out.extend(side(!forward));
    out
}

/// Area of the image inside the preview block: everything above the info lines.
pub fn image_area(inner: Rect, info_lines: usize) -> Rect {
    let info_height = u16::try_from(info_lines)
        .unwrap_or(u16::MAX)
        .min(inner.height);
    Rect {
        height: inner.height - info_height,
        ..inner
    }
}

/// Modification time and size, to notice files changed since they were cached.
type Stamp = Option<(Option<SystemTime>, u64)>;

fn stamp(path: &Path) -> Stamp {
    let m = std::fs::metadata(path).ok()?;
    Some((m.modified().ok(), m.len()))
}

/// Where the previewed files are.
#[derive(Clone)]
pub enum Origin {
    Local,
    /// On the ssh host `host`, read through `fs`.
    Remote {
        host: String,
        fs: Arc<dyn Fs>,
    },
}

impl Origin {
    fn host(&self) -> Option<&str> {
        match self {
            Origin::Local => None,
            Origin::Remote { host, .. } => Some(host),
        }
    }
}

/// A file to show or prefetch, with the modification time and size of
/// the listing. Files on a host are checked against these (instead of a
/// round trip on every draw).
#[derive(Clone, Debug)]
pub struct Listed {
    pub path: PathBuf,
    pub modified: Option<SystemTime>,
    pub len: u64,
}

/// What a preview shows: a file (on `host`, or local when None) and, for a
/// document, a page (0-based; always 0 for images and videos).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Target {
    host: Option<String>,
    path: PathBuf,
    page: usize,
    /// Quarter turns clockwise an image is shown turned by (`r` / `R`,
    /// 0–3; always 0 for videos and documents). A turned image is cached
    /// as an entry of its own, decoded again from the file (or from the
    /// copy fetched from a host), so the cache limits hold.
    turns: u8,
}

impl Target {
    fn first(host: Option<&str>, path: PathBuf) -> Self {
        Target {
            host: host.map(str::to_string),
            path,
            page: 0,
            turns: 0,
        }
    }

    /// Whether `other` is (a page of) the same file in the same place.
    fn same_file(&self, other: &Target) -> bool {
        self.host == other.host && self.path == other.path
    }
}

/// Fetches a file from an ssh host before it is loaded.
#[derive(Clone)]
struct Fetch {
    fs: Arc<dyn Fs>,
    /// From the listing (see [`Listed`]); None: ask the host.
    stamp: Stamp,
    /// Largest size fetched.
    max: u64,
}

/// Name of the directory a fetched file is kept in, under the session
/// directory: a hash of the host, the path, the modification time and the
/// size, so a changed file is fetched again.
fn fetch_key(host: &str, path: &Path, modified: Option<SystemTime>, len: u64) -> String {
    let mut h = DefaultHasher::new();
    host.hash(&mut h);
    path.hash(&mut h);
    modified.hash(&mut h);
    len.hash(&mut h);
    format!("ssh-{:016x}", h.finish())
}

/// `bytes` in binary units, as the limit is usually given: `64.0 MiB`.
fn binary_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64 / 1024.0;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    format!("{v:.1} {}", UNITS[i])
}

fn too_large(len: u64, max: u64, archive: bool) -> String {
    if archive {
        return tf!(
            "Too large to preview inside an archive ({}; limit {})",
            "圧縮ファイルの中でプレビューするには大きすぎる ({}; 上限 {})",
            binary_size(len),
            binary_size(max)
        );
    }
    tf!(
        "Too large to preview over ssh ({}; limit {})",
        "ssh 越しにプレビューするには大きすぎる ({}; 上限 {})",
        binary_size(len),
        binary_size(max)
    )
}

/// Copy `path` from the host into the session directory `cache` (once per
/// host, path, modification time and size) and return the local copy. It
/// keeps the file name, so its type is still told by its extension. The
/// error is the line shown in the preview.
fn fetch(fetch: &Fetch, host: &str, path: &Path, cache: &Path) -> Result<PathBuf, String> {
    // Out of an archive ([`crate::app::media_origin`]) rather than a host.
    let archive = host.starts_with("archive:");
    let failed = |e: io::Error| {
        let reason = e.to_string();
        let e = crate::archive_fs::localized(&reason).unwrap_or(&reason);
        if archive {
            return tf!(
                "Cannot read out of the archive: {e}",
                "圧縮ファイルから読めない: {e}"
            );
        }
        tf!(
            "Cannot fetch over ssh: {e}",
            "ssh 越しに取ってこられない: {e}"
        )
    };
    let (modified, len) = match fetch.stamp {
        Some(s) => s,
        None => {
            let m = fetch.fs.metadata(path).map_err(failed)?;
            (m.modified, m.len)
        }
    };
    if len > fetch.max {
        return Err(too_large(len, fetch.max, archive));
    }
    let name = path
        .file_name()
        .ok_or_else(|| failed(io::Error::other("no file name")))?;
    let dir = cache.join(fetch_key(host, path, modified, len));
    // Not `create_dir_all`: once the session directory is removed (kura
    // exiting), late workers must not create it again.
    match std::fs::create_dir(&dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(failed(e)),
        _ => {}
    }
    let local = dir.join(name);
    if local.exists() {
        return Ok(local);
    }
    // Two pages of one document may be fetched at once: each into its own
    // part file, renamed when complete.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let part = dir.join(format!(".part-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
    let copied = (|| {
        let reader = fetch.fs.open_read(path)?;
        let mut out = std::fs::File::create(&part)?;
        let n = io::copy(&mut reader.take(fetch.max.saturating_add(1)), &mut out)?;
        out.flush()?;
        Ok(n)
    })();
    let result = match copied {
        // Grew past the limit since it was listed.
        Ok(n) if n > fetch.max => Err(too_large(n, fetch.max, archive)),
        Ok(_) => std::fs::rename(&part, &local).map_err(failed),
        Err(e) => Err(failed(e)),
    };
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result.map(|()| local)
}

/// Session directory for converted documents, removed when dropped (when
/// kura exits). Workers get only its path.
struct SessionCache {
    dir: PathBuf,
    _removed_if_killed: crate::cleanup::Registered,
}

impl SessionCache {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("kura-{}-{n}", std::process::id()));
        // Created now: the converter never creates it (see
        // `document::Converter::render`), so it is not left behind.
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        // Removed also when kura is killed (SIGHUP, SIGTERM, a panic).
        let registered = crate::cleanup::remove_on_kill(&dir);
        SessionCache {
            dir,
            _removed_if_killed: registered,
        }
    }
}

impl Drop for SessionCache {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

enum Image {
    /// No image could be produced (the info lines say why).
    None,
    /// Decoded, not made for the terminal yet (the pane size was not
    /// known when it loaded).
    Unbuilt,
    /// Made for this area and zoom.
    Ready(Box<Pic>, ViewKey),
    /// Being made again on a worker for `key`; the result carries this
    /// token. The image made before is shown meanwhile, when it can be
    /// drawn without encoding on the UI thread.
    Encoding {
        token: u64,
        key: ViewKey,
        old: Option<Box<Pic>>,
    },
}

impl Image {
    /// The image made last, to show while it is made again.
    fn take_pic(&mut self) -> Option<Box<Pic>> {
        match std::mem::replace(self, Image::None) {
            Image::Ready(pic, _) | Image::Encoding { old: Some(pic), .. } => Some(pic),
            _ => None,
        }
    }
}

/// Where the shown part of an image can be drawn again with more pixels
/// than the decoded image has (#227).
#[derive(Clone, Debug)]
enum Finer {
    /// A photo with more pixels than its preview image: decoded again.
    Image { path: PathBuf, turns: u8 },
    /// A page of a PDF (or of an Office document's PDF) poppler draws:
    /// drawn again.
    Page { path: PathBuf, page: usize },
}

impl Finer {
    /// For `target` decoded from the local file `source` into `base`
    /// pixels. None when nothing finer can be drawn: a photo no larger
    /// than that (or one only ffmpeg reads, HEIC), a page MuPDF or Quick
    /// Look draws, a video, an HTML file. Reads the image file's header:
    /// call it off the UI thread.
    fn of(
        target: &Target,
        source: Option<&Path>,
        base: (u32, u32),
        tools: &document::Tools,
    ) -> Option<Finer> {
        let path = source?.to_path_buf();
        if media::is_image(&target.path) {
            media::has_more_pixels(&path, base).then_some(Finer::Image {
                path,
                turns: target.turns,
            })
        } else if document::draws_finer(&path, tools) {
            Some(Finer::Page {
                path,
                page: target.page,
            })
        } else {
            None
        }
    }

    /// Whether to draw finer for `zoom`: a page also when it is shown
    /// whole (it was drawn at [`media::MAX_PREVIEW_EDGE`], fewer pixels than
    /// a large pane with `image_scale` wants), a photo only when zoomed (it
    /// would be decoded twice on every load).
    fn wanted(&self, zoom: Zoom) -> Option<&Finer> {
        match self {
            Finer::Image { .. } if zoom.is_whole() => None,
            f => Some(f),
        }
    }

    /// `crop` of the decoded image of `base` pixels, drawn again `size`
    /// pixels large (about); None once `cancelled` turns true.
    fn draw(
        &self,
        base: (u32, u32),
        crop: Crop,
        size: (u32, u32),
        cache: &Path,
        tools: &document::Tools,
        cancelled: &dyn Fn() -> bool,
    ) -> Option<DynamicImage> {
        match self {
            Finer::Image { path, turns } => {
                media::decode_finer(path, *turns, base, crop, cancelled)
            }
            Finer::Page { path, page } => {
                document::draw_finer(path, *page, cache, tools, base, crop, size, cancelled)
            }
        }
    }
}

struct Entry {
    target: Target,
    stamp: Stamp,
    title: String,
    /// As they came: made harmless where they are drawn
    /// ([`Previewer::draw_body`]).
    info: Vec<String>,
    /// Number of pages of a document (see [`media::Loaded::pages`]).
    pages: Option<usize>,
    /// Why the file could not be fetched from its host (also in `info`),
    /// as it came (the status line makes it harmless).
    fetch_error: Option<String>,
    /// The local file it was loaded from (the fetched copy of a file on a
    /// host), to decode again for the red pen.
    source: Option<PathBuf>,
    /// The decoded image, made again from for another size or zoom.
    picture: Option<Arc<DynamicImage>>,
    /// Where its parts can be drawn finer (see [`Finer::of`]).
    finer: Option<Finer>,
    /// Kitty image id: kept when the image is made again, so the terminal
    /// replaces it rather than keeping every version.
    id: u32,
    image: Image,
    /// Estimated memory: decoded pixels plus about as much for the encoding.
    bytes: usize,
    /// [`Queue::picker`] generation the image was made with.
    generation: u64,
}

impl Drop for Entry {
    /// Out of the cache (or the preview closed): its image leaves the
    /// terminal too.
    fn drop(&mut self) {
        crate::kitty::forget(self.id);
    }
}

impl Entry {
    /// Estimated memory: [`Entry::bytes`] plus a Kitty transmission not
    /// sent yet.
    fn held(&self) -> usize {
        let pic = match &self.image {
            Image::Ready(pic, _) | Image::Encoding { old: Some(pic), .. } => pic.bytes(),
            _ => 0,
        };
        self.bytes.saturating_add(pic)
    }
}

enum Job {
    /// Load a target; files on a host are fetched first.
    Load(Target, Option<Fetch>),
    /// Make the decoded image of `target` for `key` again.
    Encode {
        target: Target,
        token: u64,
        picture: Arc<DynamicImage>,
        key: ViewKey,
        id: u32,
        finer: Option<Finer>,
        /// Set when it is not wanted any more (a newer one was asked
        /// for, another file is shown): drawing finer stops.
        stop: Arc<AtomicBool>,
    },
}

enum Done {
    Loaded(Box<Entry>),
    Encoded {
        target: Target,
        token: u64,
        key: ViewKey,
        /// The image made, or why it could not be; None when it was
        /// stopped.
        result: Option<Result<Box<Pic>, String>>,
    },
}

#[derive(Default)]
struct Jobs {
    /// The image to make again (only the latest one asked for is kept).
    encodes: VecDeque<Job>,
    /// The encode running (one at a time: decoding a large photo again
    /// takes a lot of memory), and its stop flag.
    encoding: Option<(Target, Arc<AtomicBool>)>,
    /// The target shown: its load goes before encodes, and encodes of
    /// other targets are stopped.
    shown: Option<Target>,
    loads: VecDeque<Job>,
    /// Loads that convert an Office document first ([`Lane::Convert`]).
    converts: VecDeque<Job>,
    /// Targets being loaded right now (until the result is received).
    running: HashSet<Target>,
    /// Set to stop drawing a running target nobody wants any more (an
    /// HTML file's browser is killed, see [`html::Drawer`]).
    cancels: HashMap<Target, Arc<AtomicBool>>,
    /// Jobs taken by a worker whose result has not been received yet.
    busy: usize,
    /// Inner area of the preview block at the last draw; loads encode for
    /// it right away (read when decoding is done, so the first draw after
    /// opening the preview is already taken into account).
    area: Option<Size>,
    closed: bool,
}

struct Queue {
    jobs: Mutex<Jobs>,
    ready: Condvar,
    /// The picker loads use, and its generation (bumped by
    /// [`Previewer::set_picker`]).
    picker: Mutex<(Picker, u64)>,
    /// The document commands (stand-ins in tests).
    tools: document::Tools,
    /// The AI guard: what it denies is not shown to a browser drawing an
    /// HTML file ([`crate::html_serve`]).
    guard: Mutex<Arc<crate::guard::Sensitive>>,
}

impl Queue {
    fn new(picker: Picker, tools: document::Tools) -> Self {
        Queue {
            jobs: Mutex::default(),
            ready: Condvar::new(),
            picker: Mutex::new((picker, 0)),
            tools,
            guard: Mutex::default(),
        }
    }

    fn picker(&self) -> (Picker, u64) {
        self.picker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn generation(&self) -> u64 {
        self.picker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .1
    }

    /// The cell size images are made for.
    fn cell(&self) -> (u16, u16) {
        pic::cell(
            &self
                .picker
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0,
        )
    }

    fn set_picker(&self, picker: Picker) {
        let mut current = self
            .picker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *current = (picker, current.1 + 1);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Jobs> {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Replace the pending loads and conversions (in priority order),
    /// skipping targets that are being loaded already. `cache` is where
    /// converted documents are (to tell which still need converting).
    /// `shown` is the target shown: encodes of others are stopped.
    fn set_loads(&self, loads: Vec<(Target, Option<Fetch>)>, shown: Option<&Target>, cache: &Path) {
        let mut jobs = self.lock();
        jobs.shown = shown.cloned();
        let other = |t: &Target| Some(t) != shown;
        jobs.encodes
            .retain(|j| !matches!(j, Job::Encode { target, .. } if other(target)));
        if let Some((target, stop)) = &jobs.encoding {
            if other(target) {
                stop.store(true, Ordering::Relaxed);
            }
        }
        // Running targets no longer asked for are stopped.
        for (target, flag) in &jobs.cancels {
            if !loads.iter().any(|(t, _)| t == target) {
                flag.store(true, Ordering::Relaxed);
            }
        }
        let (converts, loads): (Vec<_>, Vec<_>) = loads
            .into_iter()
            .filter(|(t, _)| !jobs.running.contains(t))
            .partition(|(t, _)| lane_of(t, cache, &self.tools) == Lane::Convert);
        let job = |(t, fetch)| Job::Load(t, fetch);
        jobs.loads = loads.into_iter().map(job).collect();
        jobs.converts = converts.into_iter().map(job).collect();
        self.ready.notify_all();
    }

    /// Make an image again: only for the shown entry, so an older request
    /// (waiting or running) is not wanted any more.
    fn push_encode(&self, job: Job) {
        let mut jobs = self.lock();
        jobs.encodes.clear();
        if let Some((_, stop)) = &jobs.encoding {
            stop.store(true, Ordering::Relaxed);
        }
        jobs.encodes.push_back(job);
        drop(jobs);
        // All: the conversion worker waits on the same condition and does
        // not take encodes.
        self.ready.notify_all();
    }

    fn clear(&self) {
        let mut jobs = self.lock();
        jobs.loads.clear();
        jobs.converts.clear();
        jobs.encodes.clear();
        if let Some((_, stop)) = &jobs.encoding {
            stop.store(true, Ordering::Relaxed);
        }
        for flag in jobs.cancels.values() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// The running encode is over (its result is on its way).
    fn encode_done(&self) {
        self.lock().encoding = None;
        // A waiting encode may start now.
        self.ready.notify_all();
    }

    /// Drop the pending loads of HTML files and stop the running ones: a
    /// browser is not left drawing a file that is not shown.
    fn cancel_html(&self) {
        let mut jobs = self.lock();
        let html_load = |job: &Job| matches!(job, Job::Load(t, _) if html::is_html(&t.path));
        jobs.loads.retain(|j| !html_load(j));
        jobs.converts.retain(|j| !html_load(j));
        for (target, flag) in &jobs.cancels {
            if html::is_html(&target.path) {
                flag.store(true, Ordering::Relaxed);
            }
        }
    }

    /// The flag that stops loading `target` (see [`Jobs::cancels`]).
    fn cancel_flag(&self, target: &Target) -> Arc<AtomicBool> {
        self.lock().cancels.get(target).cloned().unwrap_or_default()
    }

    fn idle(&self) -> bool {
        let jobs = self.lock();
        jobs.busy == 0
            && jobs.loads.is_empty()
            && jobs.converts.is_empty()
            && jobs.encodes.is_empty()
    }

    /// Next job for a worker of `lane`: the shown target's load, then an
    /// encode (one at a time), then the other loads; None once closed.
    fn take(&self, lane: Lane) -> Option<Job> {
        let mut jobs = self.lock();
        loop {
            if jobs.closed {
                return None;
            }
            let next = match lane {
                Lane::Load => {
                    let shown_first = matches!(
                        jobs.loads.front(),
                        Some(Job::Load(t, _)) if jobs.shown.as_ref() == Some(t)
                    );
                    let encode = if shown_first || jobs.encoding.is_some() {
                        None
                    } else {
                        jobs.encodes.pop_front()
                    };
                    if let Some(Job::Encode { target, stop, .. }) = &encode {
                        jobs.encoding = Some((target.clone(), Arc::clone(stop)));
                    }
                    encode.or_else(|| jobs.loads.pop_front())
                }
                Lane::Convert => jobs.converts.pop_front(),
            };
            if let Some(job) = next {
                if let Job::Load(target, _) = &job {
                    jobs.running.insert(target.clone());
                    jobs.cancels.insert(target.clone(), Arc::default());
                }
                jobs.busy += 1;
                return Some(job);
            }
            jobs = self
                .ready
                .wait(jobs)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    /// A job is over: its result was received (or there was none).
    fn finish(&self, loaded: Option<&Target>) {
        let mut jobs = self.lock();
        if let Some(target) = loaded {
            jobs.running.remove(target);
            jobs.cancels.remove(target);
        }
        jobs.busy = jobs.busy.saturating_sub(1);
    }
}

/// The info line of an image turned a quarter turn: `4032x3024  JPEG …`
/// becomes `3024x4032  JPEG …`. Other lines are kept.
fn swap_size(line: &str) -> String {
    let (size, rest) = line.split_once(' ').unwrap_or((line, ""));
    match size.split_once('x') {
        Some((w, h))
            if !w.is_empty()
                && !h.is_empty()
                && w.bytes().chain(h.bytes()).all(|b| b.is_ascii_digit()) =>
        {
            format!("{h}x{w} {rest}")
        }
        _ => line.to_string(),
    }
}

fn worker(queue: Arc<Queue>, lane: Lane, cache: PathBuf, tx: mpsc::Sender<Done>) {
    while let Some(job) = queue.take(lane) {
        let asked = match &job {
            Job::Load(target, _) | Job::Encode { target, .. } => target.clone(),
        };
        let encode = matches!(job, Job::Encode { .. });
        // A panic (a bug, or in a decoder or decompressor) ends the job,
        // not the lane: the other previews of the session go on.
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_job(job, &queue, &cache)
        }));
        if encode {
            queue.encode_done();
        }
        let (target, done) = ran.unwrap_or((asked, None));
        match done {
            // Finished by the receiver, so the job counts as busy until
            // its result can be picked up.
            Some(done) => {
                if tx.send(done).is_err() {
                    return;
                }
            }
            None => queue.finish(Some(&target)),
        }
    }
}

fn run_job(job: Job, queue: &Queue, cache: &Path) -> (Target, Option<Done>) {
    match job {
        Job::Load(target, remote) => {
            let (picker, generation) = queue.picker();
            let (stamp, source) = match (&remote, &target.host) {
                (Some(f), Some(host)) => (f.stamp, fetch(f, host, &target.path, cache)),
                _ => (stamp(&target.path), Ok(target.path.clone())),
            };
            let fetch_error = source.as_ref().err().cloned();
            let local_source = source.as_ref().ok().cloned();
            let stop = queue.cancel_flag(&target);
            let cancelled = move || stop.load(Ordering::Relaxed);
            let private = queue
                .guard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let denied: html_serve::Denied = Arc::new(move |p: &Path| private.is_private_local(p));
            let copied_html = target.host.is_some() && html::is_html(&target.path);
            let loaded = match source {
                Ok(local) => media::load_with(
                    &local,
                    target.page,
                    cache,
                    &queue.tools,
                    &cancelled,
                    &denied,
                )
                .map(|mut l| {
                    if copied_html && l.image.is_some() {
                        l.info.push(html::COPIED_NOTE.get().to_string());
                    }
                    if target.turns != 0 {
                        l.image = l.image.map(|img| media::rotate(img, target.turns));
                    }
                    if target.turns % 2 == 1 {
                        if let Some(line) = l.info.first_mut() {
                            *line = swap_size(line);
                        }
                    }
                    l
                }),
                Err(reason) => Some(media::Loaded {
                    title: target
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    image: None,
                    info: vec![reason],
                    pages: None,
                }),
            };
            let done = loaded.map(|loaded| {
                let bytes = loaded.image.as_ref().map_or(0, |i| i.as_bytes().len() * 2);
                let mut info = loaded.info;
                let id = crate::kitty::new_id();
                let picture = loaded.image.map(Arc::new);
                let finer = picture.as_ref().and_then(|p| {
                    let base = (p.width(), p.height());
                    Finer::of(&target, local_source.as_deref(), base, &queue.tools)
                });
                let area = queue.lock().area;
                let image = match (&picture, area) {
                    (None, _) => Image::None,
                    (Some(_), None) => Image::Unbuilt,
                    (Some(img), Some(area)) => {
                        let inner = Rect::new(0, 0, area.width, area.height);
                        let key = ViewKey {
                            area: image_area(inner, info.len()).as_size(),
                            zoom: Zoom::default(),
                        };
                        if key.area.width == 0 || key.area.height == 0 {
                            Image::Unbuilt
                        } else {
                            let scale = crate::config::settings().image_scale();
                            let base = (img.width(), img.height());
                            let finer = finer.as_ref().and_then(|f| f.wanted(key.zoom));
                            let draw = |crop: Crop, size: (u32, u32)| {
                                finer.and_then(|f| {
                                    f.draw(base, crop, size, cache, &queue.tools, &cancelled)
                                })
                            };
                            let detail: pic::Detail = finer.is_some().then_some(&draw);
                            match pic::build(&picker, scale, img, key, id, detail) {
                                Ok(p) => Image::Ready(Box::new(p), key),
                                Err(e) => {
                                    info.push(e);
                                    Image::None
                                }
                            }
                        }
                    }
                };
                Done::Loaded(Box::new(Entry {
                    target: target.clone(),
                    stamp,
                    title: loaded.title,
                    info,
                    pages: loaded.pages,
                    fetch_error,
                    source: local_source.clone(),
                    picture,
                    finer,
                    id,
                    image,
                    bytes,
                    generation,
                }))
            });
            (target, done)
        }
        Job::Encode {
            target,
            token,
            picture,
            key,
            id,
            finer,
            stop,
        } => {
            let (picker, _) = queue.picker();
            let scale = crate::config::settings().image_scale();
            let base = (picture.width(), picture.height());
            let stopped = || stop.load(Ordering::Relaxed);
            let draw = |crop: Crop, size: (u32, u32)| {
                finer
                    .as_ref()
                    .and_then(|f| f.draw(base, crop, size, cache, &queue.tools, &stopped))
            };
            let detail: pic::Detail = finer.is_some().then_some(&draw);
            // Stopped: drawing finer gives up at once, and what was made
            // is not sent to the terminal.
            let made = pic::build(&picker, scale, &picture, key, id, detail).map(Box::new);
            let result = (!stopped()).then_some(made);
            let done = Done::Encoded {
                target: target.clone(),
                token,
                key,
                result,
            };
            (target, Some(done))
        }
    }
}

/// Why the shown image could not be zoomed or moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomStop {
    /// Nothing with an image is shown (yet).
    NoImage,
    /// Already zoomed in or out as far as it goes.
    Limit,
    /// `H` / `J` / `K` / `L` before zooming in.
    NotZoomed,
}

/// The preview shown in the pane opposite to the active one, with its
/// background loader and cache.
pub struct Previewer {
    queue: Arc<Queue>,
    results: mpsc::Receiver<Done>,
    /// Most recently used last.
    entries: Vec<Entry>,
    /// The entry to show, then the ones to prefetch.
    wanted: Vec<Target>,
    /// Nothing is shown, but `wanted` keeps loading into the cache
    /// ([`Previewer::hide`]).
    hidden: bool,
    /// Where the wanted files are (all in one place: one pane's).
    origin: Origin,
    /// Modification time and size of the wanted files from the listing
    /// (used for files on a host).
    listed: HashMap<PathBuf, Stamp>,
    /// Largest file fetched from a host (`[preview] remote_max_size`).
    remote_max: u64,
    /// The shown file whose fetch error was last reported (see
    /// [`Previewer::take_fetch_error`]).
    reported: Option<Target>,
    next_token: u64,
    /// When the zoom last changed, until the view has stayed put for
    /// [`SETTLE`]: the image is not made again meanwhile.
    settle: Option<Instant>,
    /// How far the shown image is zoomed (`+` / `-`), and where it looks.
    /// Back to the whole image when another file or page is shown.
    zoom: Zoom,
    /// The image area at the last draw, to keep a zoomed view inside the
    /// image.
    last_area: Option<Size>,
    /// Cells the image took at the last draw (`None`: no image shown), for
    /// turning a mouse position into a pixel of the image (#144, see
    /// [`crate::mouse::cell_to_image_px`]).
    image_rect: Option<Rect>,
    /// Converted documents; removed with the previewer (at exit), not by
    /// [`Previewer::close`], so opening a document again is quick.
    cache: SessionCache,
}

impl Previewer {
    pub fn new(picker: Picker) -> Self {
        let tools = document::Tools::get().clone();
        // Tests draw HTML only with the stand-in of `html::TestBrowser`.
        #[cfg(test)]
        let tools = document::Tools {
            browser: html::machine_browser(),
            ..tools
        };
        Self::with_tools(picker, tools)
    }

    /// A previewer converting documents with `tools`.
    fn with_tools(picker: Picker, tools: document::Tools) -> Self {
        let queue = Arc::new(Queue::new(picker, tools));
        let (tx, results) = mpsc::channel();
        let cache = SessionCache::new();
        let lanes = std::iter::repeat_n(Lane::Load, WORKERS).chain([Lane::Convert]);
        for lane in lanes {
            let (queue, tx) = (Arc::clone(&queue), tx.clone());
            let dir = cache.dir.clone();
            std::thread::spawn(move || worker(queue, lane, dir, tx));
        }
        Self {
            queue,
            results,
            entries: Vec::new(),
            wanted: Vec::new(),
            hidden: false,
            origin: Origin::Local,
            listed: HashMap::new(),
            remote_max: crate::config::settings().remote_preview_max(),
            reported: None,
            next_token: 0,
            settle: None,
            zoom: Zoom::default(),
            last_area: None,
            image_rect: None,
            cache,
        }
    }

    /// Path being shown, if any.
    pub fn current(&self) -> Option<&Path> {
        if self.hidden {
            return None;
        }
        self.wanted.first().map(|t| t.path.as_path())
    }

    /// Paths being shown and prefetched, in priority order.
    #[cfg(test)]
    pub fn wanted(&self) -> Vec<&Path> {
        self.wanted.iter().map(|t| t.path.as_path()).collect()
    }

    /// Info lines of the shown entry, once loaded.
    #[cfg(test)]
    pub fn shown_info(&self) -> Option<&[String]> {
        let shown = self.wanted.first().filter(|_| !self.hidden)?;
        let e = self.entries.iter().find(|e| &e.target == shown)?;
        Some(&e.info)
    }

    /// Wait (up to 30 s) until the shown entry and its prefetches are
    /// loaded and received.
    #[cfg(test)]
    pub fn wait_idle(&mut self) {
        let start = std::time::Instant::now();
        while self.poll() || !self.queue.idle() {
            assert!(start.elapsed().as_secs() < 30, "preview load timed out");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    /// Show the local file `path` (the first page of a document; loading
    /// it in the background if needed) and prefetch `prefetch`. Loads
    /// requested earlier that have not started are dropped.
    #[cfg(test)]
    pub fn show(&mut self, path: PathBuf, prefetch: Vec<PathBuf>) {
        let listed = |path| Listed {
            path,
            modified: None,
            len: 0,
        };
        let prefetch = prefetch.into_iter().map(listed).collect();
        self.show_from(Origin::Local, listed(path), prefetch);
    }

    /// Show `shown` from `origin` and prefetch `prefetch`, like
    /// [`Previewer::show`]. Local files are checked for changes on disk;
    /// files on a host by the listing's modification time and size. On a
    /// host only images are prefetched: a video or a document may be large
    /// and is fetched only when shown.
    pub fn show_from(&mut self, origin: Origin, shown: Listed, mut prefetch: Vec<Listed>) {
        let was_hidden = std::mem::replace(&mut self.hidden, false);
        if matches!(origin, Origin::Remote { .. }) {
            prefetch.retain(|f| media::is_image(&f.path));
        }
        let files: Vec<Listed> = std::iter::once(shown).chain(prefetch).collect();
        self.listed = files
            .iter()
            .map(|f| (f.path.clone(), Some((f.modified, f.len))))
            .collect();
        let host = origin.host().map(str::to_string);
        self.origin = origin;
        let mut wanted: Vec<Target> = files
            .into_iter()
            .map(|f| Target::first(host.as_deref(), f.path))
            .collect();
        // Shown again (the `P` pane asks on every draw): it stays turned
        // until another file is shown or the preview is closed.
        if let (Some(old), Some(new)) = (
            self.wanted.first().filter(|_| !was_hidden),
            wanted.first_mut(),
        ) {
            if old.same_file(new) {
                new.turns = old.turns;
            }
        }
        self.set_wanted(wanted);
    }

    /// What an HTML file's browser must not be shown from now on: the
    /// places `private` covers (denied to AI, `[log] private`, the usual
    /// key folders; everything when the guard's rules cannot be read).
    pub fn set_guard(&mut self, private: &crate::guard::Sensitive) {
        *self
            .queue
            .guard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Arc::new(private.clone());
    }

    /// Turn the shown image a quarter turn clockwise (`clockwise`) or
    /// counterclockwise, for the eyes only: the file is not changed. False
    /// if no image is shown (videos and documents are not turned).
    pub fn rotate(&mut self, clockwise: bool) -> bool {
        let Some(shown) = self.wanted.first().filter(|_| !self.hidden) else {
            return false;
        };
        if !media::is_image(&shown.path) {
            return false;
        }
        let turned = Target {
            turns: (shown.turns + if clockwise { 1 } else { 3 }) % 4,
            ..shown.clone()
        };
        let mut wanted = vec![turned];
        wanted.extend(self.wanted.iter().filter(|t| !t.same_file(shown)).cloned());
        self.set_wanted(wanted);
        true
    }

    /// Show the shown image as it is again (the `Enter` preview closed
    /// with the `P` pane on, which goes on showing the same file).
    pub fn unrotate(&mut self) {
        if self.turns() != 0 {
            let mut wanted = self.wanted.clone();
            wanted[0].turns = 0;
            self.set_wanted(wanted);
        }
    }

    /// The decoded size of the shown image, once it is shown (None for a
    /// file without an image, or while it loads).
    fn shown_dims(&self) -> Option<(u32, u32)> {
        let shown = self.wanted.first().filter(|_| !self.hidden)?;
        let e = self.entries.iter().find(|e| &e.target == shown)?;
        if matches!(e.image, Image::None) {
            return None;
        }
        e.picture.as_ref().map(|p| (p.width(), p.height()))
    }

    /// How far the shown image is zoomed.
    pub fn zoom(&self) -> Zoom {
        self.zoom
    }

    /// `+`: zoom the shown image in a step.
    pub fn zoom_in(&mut self) -> Result<Zoom, ZoomStop> {
        self.shown_dims().ok_or(ZoomStop::NoImage)?;
        self.zoom = self.zoom.zoomed_in().ok_or(ZoomStop::Limit)?;
        self.moved();
        Ok(self.zoom)
    }

    /// The view just changed: made for it once it stays put.
    fn moved(&mut self) {
        self.settle = Some(Instant::now());
    }

    /// `-`: zoom the shown image out a step (back to the whole image at
    /// the last), keeping the view inside it.
    pub fn zoom_out(&mut self) -> Result<Zoom, ZoomStop> {
        let dims = self.shown_dims().ok_or(ZoomStop::NoImage)?;
        let out = self.zoom.zoomed_out().ok_or(ZoomStop::Limit)?;
        self.zoom = match self.last_area {
            Some(area) => out.clamped(dims, area, self.queue.cell()),
            None => out,
        };
        self.moved();
        Ok(self.zoom)
    }

    /// `=`: the whole image again. False if it was not zoomed.
    pub fn zoom_reset(&mut self) -> bool {
        let was = !std::mem::take(&mut self.zoom).is_whole();
        if was {
            self.moved();
        }
        was
    }

    /// `H` / `J` / `K` / `L`: move the zoomed view a quarter of what is
    /// shown. Ok(false) at the edge of the image.
    pub fn pan(&mut self, dir: Pan) -> Result<bool, ZoomStop> {
        let dims = self.shown_dims().ok_or(ZoomStop::NoImage)?;
        if self.zoom.is_whole() {
            return Err(ZoomStop::NotZoomed);
        }
        let Some(area) = self.last_area else {
            return Ok(false);
        };
        let moved = self.zoom.panned(dir, dims, area, self.queue.cell());
        let changed = moved != self.zoom;
        self.zoom = moved;
        if changed {
            self.moved();
        }
        Ok(changed)
    }

    /// The `Enter` preview closed with the `P` pane on, which goes on
    /// showing the same file: not zoomed there.
    pub fn unzoom(&mut self) {
        self.zoom = Zoom::default();
    }

    /// Quarter turns clockwise the shown image is turned by (0–3).
    pub fn turns(&self) -> u8 {
        self.wanted
            .first()
            .filter(|_| !self.hidden)
            .map_or(0, |t| t.turns)
    }

    /// Fetch files up to `max` bytes from hosts (as if set in the config).
    #[cfg(test)]
    pub fn set_remote_max(&mut self, max: u64) {
        self.remote_max = max;
    }

    /// Largest file fetched from a host (`[preview] remote_max_size`).
    pub fn remote_max(&self) -> u64 {
        self.remote_max
    }

    /// Why the shown file could not be fetched from its host, once per
    /// file shown: None again until another file has been shown, so that
    /// the status line is not told the same thing on every draw.
    pub fn take_fetch_error(&mut self) -> Option<String> {
        let Some(shown) = self.wanted.first().filter(|_| !self.hidden) else {
            self.reported = None;
            return None;
        };
        if self.reported.as_ref().is_some_and(|r| r.same_file(shown)) {
            return None;
        }
        self.reported = None;
        let reason = self
            .entries
            .iter()
            .find(|e| e.target.same_file(shown))?
            .fetch_error
            .clone()?;
        self.reported = Some(shown.clone());
        Some(reason)
    }

    /// The current modification time and size of `target`'s file.
    fn stamp_of(&self, target: &Target) -> Stamp {
        match target.host {
            None => stamp(&target.path),
            Some(_) => self.listed.get(&target.path).copied().flatten(),
        }
    }

    fn set_wanted(&mut self, wanted: Vec<Target>) {
        // Another file, page or turn: the whole image again.
        if self.wanted.first() != wanted.first() {
            self.zoom = Zoom::default();
            self.settle = None;
        }
        self.wanted = wanted;
        // Forget cached entries whose file changed since.
        let stale: Vec<Target> = self
            .entries
            .iter()
            .filter(|e| self.wanted.iter().any(|t| t.same_file(&e.target)))
            .filter(|e| self.stamp_of(&e.target) != e.stamp)
            .map(|e| e.target.clone())
            .collect();
        self.entries.retain(|e| !stale.contains(&e.target));
        // Most recently used: the shown entry, then its neighbours.
        for t in self.wanted.iter().rev() {
            if let Some(i) = self.entries.iter().position(|e| &e.target == t) {
                let e = self.entries.remove(i);
                self.entries.push(e);
            }
        }
        let missing: Vec<(Target, Option<Fetch>)> = self
            .wanted
            .iter()
            .filter(|t| !self.entries.iter().any(|e| &e.target == *t))
            .map(|t| {
                let fetch = match (&self.origin, &t.host) {
                    (Origin::Remote { fs, .. }, Some(_)) => Some(Fetch {
                        fs: Arc::clone(fs),
                        stamp: self.stamp_of(t),
                        max: self.remote_max,
                    }),
                    _ => None,
                };
                (t.clone(), fetch)
            })
            .collect();
        let shown = self.wanted.first().filter(|_| !self.hidden);
        self.queue.set_loads(missing, shown, &self.cache.dir);
    }

    /// The shown page (0-based) and the number of pages, once known, of
    /// the shown document; None for images and videos.
    pub fn page(&self) -> Option<(usize, usize)> {
        let shown = self.wanted.first().filter(|_| !self.hidden)?;
        let total = self
            .entries
            .iter()
            .filter(|e| e.target.same_file(shown))
            .find_map(|e| e.pages)?;
        Some((shown.page, total))
    }

    /// Show the `n`-th next (`forward`) or previous page of the shown
    /// document, prefetching the one after it. Returns the pages actually
    /// moved, or None if nothing with pages is shown (yet).
    pub fn step_page(&mut self, n: usize, forward: bool) -> Option<usize> {
        let (page, total) = self.page()?;
        let (to, steps) = document::step_page(page, total, n, forward);
        if steps > 0 {
            let shown = self.wanted[0].clone();
            let mut wanted = vec![Target {
                page: to,
                ..shown.clone()
            }];
            let (next, more) = document::step_page(to, total, 1, forward);
            if more > 0 {
                wanted.push(Target {
                    page: next,
                    ..shown.clone()
                });
            }
            // Keep prefetching the neighbouring files.
            wanted.extend(self.wanted.iter().filter(|t| !t.same_file(&shown)).cloned());
            self.set_wanted(wanted);
        }
        Some(steps)
    }

    /// Stop showing, but keep the cache and let the requested loads
    /// (prefetches included) finish into it, so coming back to them is
    /// instant. The next [`Previewer::show`] replaces what is still pending.
    pub fn hide(&mut self) {
        self.hidden = true;
        // Except HTML files: their browser stops when they are not shown.
        self.queue.cancel_html();
    }

    /// Make images with `picker` from now on (the cell size became known
    /// after startup, see [`crate::graphics::Retry`]): the cached images are
    /// dropped and the wanted ones load again.
    pub fn set_picker(&mut self, picker: Picker) {
        self.queue.set_picker(picker);
        self.entries.clear();
        self.queue.clear();
        self.set_wanted(self.wanted.clone());
    }

    /// Stop showing and drop the cache and pending work.
    pub fn close(&mut self) {
        self.hidden = false;
        self.zoom = Zoom::default();
        self.settle = None;
        self.wanted.clear();
        self.entries.clear();
        self.queue.clear();
    }

    /// True while the shown preview waits for a worker (the event loop then
    /// checks for results more often).
    pub fn busy(&self) -> bool {
        self.current().is_some() && (self.settle.is_some() || !self.queue.idle())
    }

    /// Take finished work from the workers; true if anything arrived.
    pub fn poll(&mut self) -> bool {
        // The view stayed put: drawn (and made) for it now.
        let mut any = self.settle.take_if(|t| t.elapsed() >= SETTLE).is_some();
        let mut stale = false;
        while let Ok(done) = self.results.try_recv() {
            any = true;
            match &done {
                Done::Loaded(entry) => self.queue.finish(Some(&entry.target)),
                Done::Encoded { .. } => self.queue.finish(None),
            }
            match done {
                // Made with a picker replaced since: load it again.
                Done::Loaded(entry) if entry.generation != self.queue.generation() => {
                    stale = true;
                }
                Done::Loaded(entry) => {
                    // Results nobody waits for any more are dropped.
                    if self.wanted.contains(&entry.target) {
                        let shown = self.wanted.first() == Some(&entry.target);
                        let pages = entry.pages;
                        self.entries.retain(|e| e.target != entry.target);
                        self.entries.push(*entry);
                        self.evict();
                        if shown && pages.is_some_and(|n| n > 1) {
                            self.prefetch_next_page();
                        }
                    }
                }
                Done::Encoded {
                    target,
                    token,
                    key,
                    result,
                } => {
                    if let Some(e) = self.entries.iter_mut().find(|e| {
                        e.target == target
                            && matches!(e.image, Image::Encoding { token: t, .. } if t == token)
                    }) {
                        e.image = match result {
                            Some(Ok(pic)) => Image::Ready(pic, key),
                            Some(Err(msg)) => {
                                e.info.push(msg);
                                Image::None
                            }
                            // Stopped while still asked for (the preview
                            // closed): made again when shown.
                            None => Image::Unbuilt,
                        };
                        // A Kitty image waiting to be sent counts too.
                        self.evict();
                    }
                }
            }
        }
        if stale {
            self.set_wanted(self.wanted.clone());
        }
        any
    }

    /// The shown document's page count just became known: also load the
    /// page after the shown one, so the first `]` is instant.
    fn prefetch_next_page(&mut self) {
        let Some((page, total)) = self.page() else {
            return;
        };
        let (next, steps) = document::step_page(page, total, 1, true);
        let next = Target {
            page: next,
            ..self.wanted[0].clone()
        };
        if steps > 0 && !self.wanted.contains(&next) {
            let mut wanted = self.wanted.clone();
            wanted.insert(1, next);
            self.set_wanted(wanted);
        }
    }

    /// Drop least recently used entries beyond the limits, never the shown one.
    fn evict(&mut self) {
        loop {
            let total: usize = self.entries.iter().map(Entry::held).sum();
            if self.entries.len() <= CACHE_ENTRIES && total <= CACHE_BYTES {
                return;
            }
            let current = self.wanted.first();
            match self.entries.iter().position(|e| Some(&e.target) != current) {
                Some(i) => {
                    self.entries.remove(i);
                }
                None => return,
            }
        }
    }

    /// Title of the shown preview (the file name until it is loaded),
    /// with the page of a document (`3/12`).
    pub fn title(&self) -> Option<String> {
        let shown = self.wanted.first().filter(|_| !self.hidden)?;
        let path = &shown.path;
        let mut title = match self.entries.iter().find(|e| e.target.same_file(shown)) {
            Some(e) => e.title.clone(),
            None => path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
        };
        // The name of a file, or a title from inside it.
        title = crate::archive::shown(&title);
        if let Some((page, total)) = self.page().filter(|&(_, total)| total > 1) {
            title.push_str(&format!("  {}/{total}", page + 1));
        }
        if shown.turns != 0 {
            title.push_str(&format!("  ↻{}°", u16::from(shown.turns) * 90));
        }
        if !self.zoom.is_whole() {
            title.push_str(&format!("  {}", self.zoom.label()));
        }
        Some(title)
    }

    /// Draw the shown preview into `area`.
    pub fn draw(&mut self, f: &mut Frame, area: Rect) {
        let Some(title) = self.title() else {
            return;
        };
        let block = Block::default().borders(Borders::ALL).title(Span::styled(
            format!(" {title} "),
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        ));
        let inner = block.inner(area);
        f.render_widget(block, area);
        self.draw_body(f, inner);
    }

    /// Where the image was drawn at the last draw, in cells.
    #[expect(dead_code, reason = "the red pen keeps its own (see `annotate`)")]
    pub fn image_rect(&self) -> Option<Rect> {
        self.image_rect
    }

    /// The local file, page and quarter turns of the shown image or
    /// document page, once it is shown (for the red pen, which decodes it
    /// again); None while it loads or when there is no image.
    pub fn annotation_source(&self) -> Option<(PathBuf, usize, u8)> {
        let shown = self.wanted.first().filter(|_| !self.hidden)?;
        let entry = self.entries.iter().find(|e| &e.target == shown)?;
        if matches!(entry.image, Image::None) {
            return None;
        }
        Some((entry.source.clone()?, shown.page, shown.turns))
    }

    /// Whether page `page` of the HTML file `source` is not drawn yet (with
    /// the renderer the preview uses), so that taking it would mean
    /// running the browser now.
    pub fn html_needs_drawing(&self, source: &Path, page: usize) -> bool {
        html::is_html(source)
            && html::needs_render(source, page, &self.cache.dir, &self.queue.tools)
    }

    /// The picker images are made with.
    pub fn picker(&self) -> Picker {
        self.queue.picker().0
    }

    /// Where converted documents are kept (for [`media::load`]).
    pub fn cache_dir(&self) -> &Path {
        &self.cache.dir
    }

    /// Draw the shown preview's image (Tr::new("Loading…", "読み込み中…") until it is ready) and
    /// info lines into `inner`, without a border or title.
    pub fn draw_body(&mut self, f: &mut Frame, inner: Rect) {
        self.image_rect = None;
        let Some(target) = self.wanted.first().filter(|_| !self.hidden).cloned() else {
            return;
        };
        // External commands convert documents; images just load (and
        // files on a host are fetched first).
        let waiting = if html::is_html(&target.path) {
            Tr::new("Drawing…", "描画中…")
        } else if document::is_document(&target.path) && target.host.is_none() {
            Tr::new("Converting…", "変換中…")
        } else {
            Tr::new("Loading…", "読み込み中…")
        };
        self.queue.lock().area = Some(inner.as_size());
        let entry = self.entries.iter_mut().find(|e| e.target == target);
        let Some(entry) = entry else {
            draw_loading(f, inner, waiting.get());
            return;
        };
        let img_area = image_area(inner, entry.info.len());
        // No room for the image (e.g. a low pane filled by video info).
        let room = img_area.width > 0 && img_area.height > 0;
        let key = ViewKey {
            area: img_area.as_size(),
            zoom: self.zoom,
        };
        if room {
            // Kitty: what a placement can take (pan and zoom-out keep the
            // view inside what is shown).
            self.last_area = Some(pic::layout_area(&self.queue.picker().0, key.area));
            let cell = self.queue.cell();
            let dims = entry
                .picture
                .as_ref()
                .map_or((0, 0), |p| (p.width(), p.height()));
            let rebuild = match &mut entry.image {
                Image::Unbuilt => true,
                Image::Ready(pic, built) => {
                    let again = pic.needs_build(*built, key, dims, cell);
                    if !again {
                        // The same image: compared quickly next time.
                        *built = key;
                    }
                    again
                }
                Image::Encoding { key: asked, .. } => *asked != key,
                Image::None => false,
            };
            // While keys move the view, the image shown stays (one image
            // is sent once they stop, not one per key).
            let settling = self.settle.is_some_and(|t| t.elapsed() < SETTLE)
                && !matches!(entry.image, Image::Unbuilt);
            // Made again on a worker instead of in the widget (which would
            // block the UI thread).
            if let (true, false, Some(picture)) = (rebuild, settling, entry.picture.clone()) {
                self.next_token += 1;
                let token = self.next_token;
                let old = entry.image.take_pic();
                entry.image = Image::Encoding { token, key, old };
                self.queue.push_encode(Job::Encode {
                    target: target.clone(),
                    token,
                    picture,
                    key,
                    id: entry.id,
                    finer: entry
                        .finer
                        .as_ref()
                        .and_then(|f| f.wanted(key.zoom))
                        .cloned(),
                    stop: Arc::default(),
                });
            }
        }
        let area = img_area.as_size();
        let shown = match &mut entry.image {
            // Possibly made for the view before the keys moved it.
            Image::Ready(pic, _) if room => Some(pic),
            Image::Encoding { old: Some(pic), .. } if room && !pic.needs_resize(area) => Some(pic),
            Image::Encoding { .. } | Image::Unbuilt => {
                draw_loading(f, img_area, Tr::new("Loading…", "読み込み中…").get());
                None
            }
            Image::Ready(..) | Image::None => None,
        };
        if let Some(pic) = shown {
            // Center the fitted image inside the available area.
            let fitted = pic.fitted(area);
            let x = img_area.x + img_area.width.saturating_sub(fitted.width) / 2;
            let y = img_area.y + img_area.height.saturating_sub(fitted.height) / 2;
            let centered = Rect::new(x, y, fitted.width, fitted.height);
            self.image_rect = Some(centered);
            pic.render(centered, f.buffer_mut());
        }

        // They carry what came from outside (an error from the host, the
        // first line a converter wrote to stderr, a document's metadata).
        let lines: Vec<Line> = entry
            .info
            .iter()
            .map(|l| {
                let l = crate::archive::shown(l);
                Line::from(Span::styled(l, Style::default().fg(Color::Gray)))
            })
            .collect();
        let parts = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(img_area.height), Constraint::Min(0)])
            .split(inner);
        f.render_widget(Paragraph::new(lines), parts[1]);
    }
}

impl Drop for Previewer {
    fn drop(&mut self) {
        self.queue.clear();
        self.queue.lock().closed = true;
        self.queue.ready.notify_all();
        // A browser still drawing (a page that never ends its script) is
        // killed now, not when its time is up: kura may be exiting.
        crate::cleanup::kill_under(&self.cache.dir);
    }
}

fn draw_loading(f: &mut Frame, area: Rect, text: &str) {
    if area.height == 0 {
        return;
    }
    let y = area.y + area.height / 2;
    let line = Rect::new(area.x, y, area.width, 1);
    f.render_widget(
        Paragraph::new(text)
            .style(Style::default().fg(Color::Gray))
            .alignment(ratatui::layout::Alignment::Center),
        line,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pic::{encode_for, RESIZE};
    use ratatui_image::ResizeEncodeRender;

    const T: bool = true;
    const F: bool = false;

    #[test]
    fn steps_over_non_media() {
        // 0:img 1:dir 2:txt 3:img 4:video
        let m = [T, F, F, T, T];
        assert_eq!(step_media(&m, 0, 1, true), (3, 1));
        assert_eq!(step_media(&m, 3, 1, true), (4, 1));
        assert_eq!(step_media(&m, 4, 1, false), (3, 1));
        assert_eq!(step_media(&m, 3, 1, false), (0, 1));
    }

    #[test]
    fn count_stops_at_the_end() {
        let m = [T, F, T, T, F];
        assert_eq!(step_media(&m, 0, 2, true), (3, 2));
        assert_eq!(step_media(&m, 0, 5, true), (3, 2));
        assert_eq!(step_media(&m, 3, 5, false), (0, 2));
    }

    #[test]
    fn no_step_at_either_end() {
        let m = [F, T, F, T, F];
        assert_eq!(step_media(&m, 3, 1, true), (3, 0));
        assert_eq!(step_media(&m, 1, 1, false), (1, 0));
        assert_eq!(step_media(&[T], 0, 1, true), (0, 0));
        assert_eq!(step_media(&[T], 0, 1, false), (0, 0));
        assert_eq!(step_media(&[], 0, 1, true), (0, 0));
        assert_eq!(step_media(&[], 0, 1, false), (0, 0));
    }

    #[test]
    fn cursor_past_the_list_is_safe() {
        let m = [T, T];
        assert_eq!(step_media(&m, 5, 1, true), (5, 0));
        assert_eq!(step_media(&m, 5, 1, false), (1, 1));
    }

    #[test]
    fn prefetch_direction_of_travel_first() {
        let m = [T, F, T, T, F, T];
        assert_eq!(prefetch_around(&m, 2, true), vec![3, 0]);
        assert_eq!(prefetch_around(&m, 2, false), vec![0, 3]);
        assert_eq!(prefetch_around(&m, 5, true), vec![3]);
        assert_eq!(prefetch_around(&[T], 0, true), Vec::<usize>::new());
    }

    #[test]
    fn image_area_leaves_room_for_info() {
        let inner = Rect::new(2, 3, 40, 20);
        assert_eq!(image_area(inner, 4), Rect::new(2, 3, 40, 16));
        assert_eq!(image_area(inner, 30), Rect::new(2, 3, 40, 0));
    }

    /// The worker must encode for exactly the size the widget asks for, or
    /// the draw encodes again on the UI thread.
    #[test]
    fn worker_encoding_matches_the_draw() {
        let picker = Picker::halfblocks();
        let img = image::DynamicImage::new_rgb8(300, 200);
        let mut protocol = picker.new_resize_protocol(img);
        let area = Size::new(37, 21);
        assert!(protocol
            .needs_resize(&RESIZE, protocol.size_for(RESIZE, area))
            .is_some());
        encode_for(&mut protocol, area).unwrap();
        let fitted = protocol.size_for(RESIZE, area);
        assert_eq!(protocol.needs_resize(&RESIZE, fitted), None);
    }

    #[test]
    fn empty_area_is_not_encoded() {
        let picker = Picker::halfblocks();
        let mut protocol = picker.new_resize_protocol(image::DynamicImage::new_rgb8(30, 20));
        encode_for(&mut protocol, Size::new(40, 0)).unwrap();
        assert!(protocol.last_encoding_result().is_none());
    }

    /// Whether `e` has an image (made for the terminal or not yet).
    fn has_image(e: &Entry) -> bool {
        !matches!(e.image, Image::None) && e.picture.is_some()
    }

    fn write_png(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        image::DynamicImage::new_rgb8(16, 8).save(&path).unwrap();
        path
    }

    fn wait_loaded(p: &mut Previewer, path: &Path) {
        let start = Instant::now();
        while !p.entries.iter().any(|e| e.target.path == path) {
            assert!(start.elapsed() < Duration::from_secs(10), "load timed out");
            p.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn loads_in_the_background_and_prefetches() {
        let dir = tempfile::tempdir().unwrap();
        let a = write_png(dir.path(), "a.png");
        let b = write_png(dir.path(), "b.png");
        let mut p = Previewer::new(Picker::halfblocks());
        p.show(a.clone(), vec![b.clone()]);
        assert_eq!(p.current(), Some(a.as_path()));
        wait_loaded(&mut p, &a);
        wait_loaded(&mut p, &b);
        let e = p.entries.iter().find(|e| e.target.path == a).unwrap();
        assert!(has_image(e));
        assert_eq!(e.info.len(), 1);

        // Stepping to the prefetched one needs no new load.
        p.show(b.clone(), vec![a.clone()]);
        assert_eq!(p.queue.lock().loads.len(), 0);

        p.close();
        assert_eq!(p.current(), None);
        assert!(p.entries.is_empty());
    }

    #[test]
    fn a_new_picker_reloads_the_wanted_images_with_it() {
        use ratatui_image::picker::ProtocolType;
        let dir = tempfile::tempdir().unwrap();
        let a = write_png(dir.path(), "a.png");
        let b = write_png(dir.path(), "b.png");
        let mut p = Previewer::new(Picker::halfblocks());
        // The pane size is known: loads make the image for it.
        p.queue.lock().area = Some(Size::new(40, 20));
        p.show(a.clone(), vec![b.clone()]);
        wait_loaded(&mut p, &a);

        #[expect(deprecated, reason = "a test: the font size is given")]
        let mut kitty = Picker::from_fontsize(ratatui_image::FontSize::new(12, 32));
        kitty.set_protocol_type(ProtocolType::Kitty);
        p.set_picker(kitty);
        // Images made with the old picker are gone, and both load again.
        assert!(p.entries.is_empty());
        assert_eq!(p.current(), Some(a.as_path()));
        p.wait_idle();
        for path in [&a, &b] {
            let e = p.entries.iter().find(|e| &e.target.path == path).unwrap();
            assert_eq!(e.generation, 1);
            let Image::Ready(pic, _) = &e.image else {
                panic!("no image");
            };
            assert!(matches!(**pic, Pic::Kitty(_)));
        }
    }

    #[test]
    fn the_title_makes_the_name_harmless() {
        let dir = tempfile::tempdir().unwrap();
        let a = write_png(dir.path(), "a\u{1b}[2Jb\u{202e}c.png");
        let mut p = Previewer::new(Picker::halfblocks());
        // Before it is loaded (the file name), and after (its title).
        p.show(a.clone(), vec![]);
        for _ in 0..2 {
            let title = p.title().unwrap();
            assert!(!title.contains(['\u{1b}', '\u{202e}']), "{title:?}");
            assert!(title.starts_with("a?[2Jb?c.png"), "{title:?}");
            wait_loaded(&mut p, &a);
        }
    }

    #[test]
    fn hidden_loads_finish_into_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let a = write_png(dir.path(), "a.png");
        let b = write_png(dir.path(), "b.png");
        let mut p = Previewer::new(Picker::halfblocks());
        p.show(a.clone(), vec![b.clone()]);
        p.hide();
        assert_eq!(p.current(), None);
        assert_eq!(p.title(), None);
        assert!(!p.busy());
        wait_loaded(&mut p, &a);
        wait_loaded(&mut p, &b);
        // Showing them again needs no new load.
        p.show(b.clone(), vec![a.clone()]);
        assert_eq!(p.title().as_deref(), Some("b.png"));
        assert!(p.queue.lock().loads.is_empty());
    }

    #[test]
    fn a_changed_file_is_loaded_again() {
        let dir = tempfile::tempdir().unwrap();
        let a = write_png(dir.path(), "a.png");
        let mut p = Previewer::new(Picker::halfblocks());
        p.show(a.clone(), vec![]);
        wait_loaded(&mut p, &a);
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&a)
            .unwrap()
            .set_modified(later)
            .unwrap();
        p.show(a.clone(), vec![]);
        assert!(p.entries.iter().all(|e| e.target.path != a));
        assert!(p.busy());
    }

    #[test]
    fn busy_until_results_are_received_and_encoded_for_the_drawn_area() {
        let dir = tempfile::tempdir().unwrap();
        let a = write_png(dir.path(), "a.png");
        let mut p = Previewer::new(Picker::halfblocks());
        let inner = Size::new(30, 12);
        p.queue.lock().area = Some(inner);
        p.show(a.clone(), vec![]);
        assert!(p.busy());
        wait_loaded(&mut p, &a);
        assert!(!p.busy());
        let e = p.entries.iter().find(|e| e.target.path == a).unwrap();
        let Image::Ready(pic, _) = &e.image else {
            panic!("no image");
        };
        // Already encoded for the area the draw will use.
        let img = image_area(Rect::new(0, 0, inner.width, inner.height), e.info.len());
        assert!(!pic.needs_resize(img.as_size()));
    }

    #[test]
    fn undecodable_image_shows_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.png");
        std::fs::write(&bad, b"not a png").unwrap();
        let mut p = Previewer::new(Picker::halfblocks());
        p.show(bad.clone(), vec![]);
        wait_loaded(&mut p, &bad);
        let e = &p.entries[0];
        assert!(matches!(e.image, Image::None));
        assert!(e.info[0].starts_with("Cannot decode image"));
    }

    /// Office documents not converted yet go to the conversion worker;
    /// images, PDFs and converted documents to the others. On a host an
    /// Office file is not known to be converted before it is fetched.
    #[test]
    fn office_documents_to_convert_take_their_own_lane() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        std::fs::create_dir(&cache).unwrap();
        let pptx = dir.path().join("a.pptx");
        std::fs::write(&pptx, b"x").unwrap();
        let local = |p: &Path| Target::first(None, p.to_path_buf());
        assert_eq!(
            lane_of(&local(&pptx), &cache, &document::Tools::default()),
            Lane::Convert
        );
        assert_eq!(
            lane_of(
                &local(Path::new("/d/a.png")),
                &cache,
                &document::Tools::default()
            ),
            Lane::Load
        );
        assert_eq!(
            lane_of(
                &local(Path::new("/d/a.pdf")),
                &cache,
                &document::Tools::default()
            ),
            Lane::Load
        );
        let host = |p: &str| Target::first(Some("web"), PathBuf::from(p));
        assert_eq!(
            lane_of(&host("/srv/a.docx"), &cache, &document::Tools::default()),
            Lane::Convert
        );
        assert_eq!(
            lane_of(&host("/srv/a.pdf"), &cache, &document::Tools::default()),
            Lane::Load
        );
        // Converted already: turning its pages does not wait for others.
        let meta = std::fs::metadata(&pptx).unwrap();
        let key = cache.join(document::cache_key(&pptx, meta.modified().ok(), meta.len()));
        std::fs::create_dir(&key).unwrap();
        std::fs::write(key.join("document.pdf"), b"%PDF").unwrap();
        assert_eq!(
            lane_of(&local(&pptx), &cache, &document::Tools::default()),
            Lane::Load
        );
    }

    /// #107: while LibreOffice converts one document (played by a script
    /// that waits for the file `go`), an image still loads, the document
    /// the cursor passed is not converted, and LibreOffice never runs
    /// twice at once.
    #[cfg(unix)]
    #[test]
    fn images_load_while_a_document_converts() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let soffice = d.join("soffice");
        let (lock, started, runs, overlap, go) = (
            d.join("lock"),
            d.join("started"),
            d.join("runs"),
            d.join("overlap"),
            d.join("go"),
        );
        // Converts until `go` exists (20 seconds at most).
        document::tests::write_script(
            &soffice,
            &format!(
                "mkdir '{lock}' 2>/dev/null || echo overlap >> '{overlap}'
touch '{started}'
i=0
while [ ! -e '{go}' ] && [ $i -lt 2000 ]; do sleep 0.01; i=$((i+1)); done
echo run >> '{runs}'
rmdir '{lock}'
echo 'Error: fake LibreOffice' >&2
exit 1",
                lock = lock.display(),
                started = started.display(),
                runs = runs.display(),
                overlap = overlap.display(),
                go = go.display()
            ),
        );
        // Never run: the conversion fails first.
        let tools = document::Tools {
            soffice: Some(soffice.clone()),
            pdftoppm: Some(soffice.clone()),
            pdfinfo: Some(soffice.clone()),
            ..Default::default()
        };
        let a = d.join("a.pptx");
        let b = d.join("b.pptx");
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        let png = write_png(d, "c.png");
        let mut p = Previewer::with_tools(Picker::halfblocks(), tools);

        p.show(a.clone(), vec![]);
        let start = Instant::now();
        while !started.exists() {
            assert!(start.elapsed() < Duration::from_secs(10), "soffice not run");
            std::thread::sleep(Duration::from_millis(5));
        }
        // `j` to the next document, then to an image.
        p.show(b.clone(), vec![]);
        std::thread::sleep(Duration::from_millis(100));
        p.show(png.clone(), vec![]);
        // The conversion goes on until `go`: an image shown meanwhile did
        // not wait for it.
        let start = Instant::now();
        while p.shown_info().is_none() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "the image waited for the conversion"
            );
            p.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!runs.exists(), "the conversion is still running");
        assert!(p.busy() || !p.queue.idle());

        std::fs::write(&go, "").unwrap();
        p.wait_idle();
        let runs = std::fs::read_to_string(&runs).unwrap();
        assert_eq!(runs.lines().count(), 1, "b.pptx was not converted");
        assert!(!overlap.exists(), "LibreOffice ran twice at once");
    }

    fn poppler() -> bool {
        let tools = document::Tools::detect();
        tools.pdftoppm.is_some() && tools.pdfinfo.is_some()
    }

    /// A PDF on a host is fetched once and converted here; its pages turn
    /// like a local one's. Needs poppler; skipped without it.
    #[test]
    fn turns_the_pages_of_a_document_on_a_host() {
        if !poppler() {
            eprintln!("skipped: pdftoppm / pdfinfo not found");
            return;
        }
        let path = Path::new("/srv/doc.pdf");
        let fs = host_fs(&[(path, &document::tests::tiny_pdf(3))]);
        let mut p = Previewer::new(Picker::halfblocks());
        p.show_from(on("web", &fs), listed(&fs, path), vec![]);
        p.wait_idle();
        assert_eq!(p.page(), Some((0, 3)));
        assert_eq!(p.step_page(1, true), Some(1));
        p.wait_idle();
        assert_eq!(p.title().as_deref(), Some("doc.pdf  2/3"));
        assert!(p.shown_info().unwrap()[0].starts_with("PDF  "));
        assert!(p.wanted.iter().all(|t| t.host.as_deref() == Some("web")));
        // Fetched once for all pages.
        let fetched: Vec<PathBuf> = std::fs::read_dir(&p.cache.dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|d| d.file_name().unwrap().to_string_lossy().starts_with("ssh-"))
            .collect();
        assert_eq!(fetched.len(), 1);
        let names: Vec<_> = std::fs::read_dir(&fetched[0])
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from("doc.pdf")]);
    }

    /// A Kitty picker with 8x16 cells.
    fn kitty_picker() -> Picker {
        use ratatui_image::picker::ProtocolType;
        #[expect(deprecated, reason = "a test: the font size is given")]
        let mut kitty = Picker::from_fontsize(ratatui_image::FontSize::new(8, 16));
        kitty.set_protocol_type(ProtocolType::Kitty);
        kitty
    }

    /// Draw `p` into a `w` x `h` screen; the cells drawn.
    fn draw(p: &mut Previewer, w: u16, h: u16) -> ratatui::buffer::Buffer {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        term.draw(|f| p.draw_body(f, f.area())).unwrap();
        term.backend().buffer().clone()
    }

    /// Draw until the shown image is made for what is drawn.
    fn draw_until_ready(p: &mut Previewer, w: u16, h: u16) -> ratatui::buffer::Buffer {
        let start = Instant::now();
        loop {
            let buf = draw(p, w, h);
            let shown = p.wanted[0].clone();
            let e = p.entries.iter().find(|e| e.target == shown);
            if let Some(Image::Ready(_, key)) = e.map(|e| &e.image) {
                if key.zoom == p.zoom {
                    return buf;
                }
            }
            assert!(start.elapsed() < Duration::from_secs(10), "not made");
            p.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The value of `key` (`c`, `r`, `s`, `v`) of the Kitty transmission
    /// drawn into `buf`.
    fn stated(buf: &ratatui::buffer::Buffer, key: &str) -> Option<u32> {
        let all: String = buf
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        let first = all.split("\x1b_G").nth(1)?;
        let keys = first.split(';').next()?;
        keys.split(',')
            .find_map(|kv| kv.strip_prefix(&format!("{key}=")))
            .and_then(|v| v.parse().ok())
    }

    /// The `c=` and `r=` of the Kitty transmission drawn into `buf`.
    fn stated_cells(buf: &ratatui::buffer::Buffer) -> Option<(u16, u16)> {
        let n = |k| stated(buf, k).and_then(|v| u16::try_from(v).ok());
        Some((n("c")?, n("r")?))
    }

    /// Placeholder cells in `buf`: (columns of the widest row, rows).
    fn placeholder_grid(buf: &ratatui::buffer::Buffer) -> (u16, u16) {
        let area = buf.area;
        let mut rows = 0;
        let mut widest = 0;
        for y in 0..area.height {
            let n = (0..area.width)
                .filter(|&x| buf[(x, y)].symbol().contains('\u{10EEEE}'))
                .count();
            if n > 0 {
                rows += 1;
                widest = widest.max(u16::try_from(n).unwrap());
            }
        }
        (widest, rows)
    }

    #[test]
    fn kitty_draws_the_cells_it_states_zoomed_or_not() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.png");
        std::fs::write(&a, png_bytes(800, 400)).unwrap();
        let mut p = Previewer::new(kitty_picker());
        p.show(a.clone(), vec![]);
        p.wait_idle();
        // 40x21 cells, one line of info: 40x20 for the image (320x320
        // px): 320x160 px, 40x10 cells.
        let buf = draw_until_ready(&mut p, 40, 21);
        assert_eq!(stated_cells(&buf), Some((40, 10)));
        assert_eq!(placeholder_grid(&buf), (40, 10));

        // Zoomed ×2: 640x320 px, 320x320 of it shown, the whole area.
        p.zoom_in().unwrap();
        p.zoom_in().unwrap();
        let buf = draw_until_ready(&mut p, 40, 21);
        assert_eq!(stated_cells(&buf), Some((40, 20)));
        assert_eq!(placeholder_grid(&buf), (40, 20));
        assert_eq!(p.title().as_deref(), Some("a.png  ×2"));
    }

    #[test]
    fn the_old_image_stays_while_the_zoomed_one_is_made() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.png");
        std::fs::write(&a, png_bytes(800, 400)).unwrap();
        let mut p = Previewer::new(kitty_picker());
        p.show(a.clone(), vec![]);
        p.wait_idle();
        draw_until_ready(&mut p, 40, 21);
        p.zoom_in().unwrap();
        std::thread::sleep(SETTLE);
        // Asked for but not received: the image made before is drawn.
        let buf = draw(&mut p, 40, 21);
        assert!(matches!(p.entries[0].image, Image::Encoding { .. }));
        assert_eq!(placeholder_grid(&buf), (40, 10));
    }

    #[test]
    fn panning_keeps_the_view_inside_the_image() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.png");
        std::fs::write(&a, png_bytes(800, 400)).unwrap();
        let mut p = Previewer::new(kitty_picker());
        p.show(a.clone(), vec![]);
        p.wait_idle();
        draw_until_ready(&mut p, 40, 21);
        assert_eq!(p.pan(Pan::Left), Err(ZoomStop::NotZoomed));
        for _ in 0..3 {
            p.zoom_in().unwrap();
        }
        let area = p.last_area.unwrap();
        let mut moved = 0;
        while p.pan(Pan::Right).unwrap() {
            moved += 1;
            assert!(moved < 100, "never stops");
        }
        assert!(moved > 0);
        let l = crate::zoom::layout((800, 400), area, (8, 16), p.zoom).unwrap();
        assert_eq!(l.crop.x + l.crop.w, 800, "at the right edge, not past it");
        // Zoomed out from the edge: still inside.
        p.zoom_out().unwrap();
        let l = crate::zoom::layout((800, 400), area, (8, 16), p.zoom).unwrap();
        assert!(l.crop.x + l.crop.w <= 800);
        // And it is drawn so.
        let buf = draw_until_ready(&mut p, 40, 21);
        assert!(stated_cells(&buf).is_some());
    }

    #[test]
    fn showing_the_same_file_again_keeps_the_zoom() {
        let dir = tempfile::tempdir().unwrap();
        let a = write_png(dir.path(), "a.png");
        let b = write_png(dir.path(), "b.png");
        let mut p = Previewer::new(Picker::halfblocks());
        p.show(a.clone(), vec![b.clone()]);
        assert_eq!(p.zoom_in(), Err(ZoomStop::NoImage), "not loaded yet");
        p.wait_idle();
        p.zoom_in().unwrap();
        // The `P` pane asks again on every draw.
        p.show(a.clone(), vec![b.clone()]);
        assert!(!p.zoom().is_whole());
        p.show(b.clone(), vec![a.clone()]);
        assert!(p.zoom().is_whole());
    }

    #[test]
    fn a_large_photo_is_decoded_again_when_zoomed() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("big.png");
        // Wider than the preview keeps it (2048): 4096x64, a gradient.
        let mut img = image::RgbImage::new(4096, 64);
        for (x, _, px) in img.enumerate_pixels_mut() {
            *px = image::Rgb([(x / 16 % 256) as u8, 0, 0]);
        }
        img.save(&a).unwrap();
        let base = (2048, 32);
        let crop = Crop {
            x: 1024,
            y: 0,
            w: 512,
            h: 32,
        };
        let finer = media::decode_finer(&a, 0, base, crop, &|| false).unwrap();
        assert_eq!((finer.width(), finer.height()), (1024, 64));
        // The same part: it starts at x = 2048 of the file.
        assert_eq!(
            finer.to_rgb8().get_pixel(0, 0)[0],
            128,
            "x = 2048: 2048 / 16"
        );
        // A file no larger than the preview has nothing finer.
        assert!(media::decode_finer(&a, 0, (4096, 64), crop, &|| false).is_none());
        // Not wanted any more: not decoded.
        assert!(media::decode_finer(&a, 0, base, crop, &|| true).is_none());
    }

    /// Turned, the part asked for is the same as cut out of the turned
    /// image (cut out before turning, so only the part is turned).
    #[test]
    fn a_turned_photo_is_cut_out_where_it_is_shown() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("big.png");
        // Wider than tall, so that a quarter turn shows; the part asked
        // for lies inside the preview whichever way it is turned.
        let mut img = image::RgbImage::new(1000, 800);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = image::Rgb([
                (x % 251) as u8,
                (y % 241) as u8,
                ((x / 7 + y / 5) % 256) as u8,
            ]);
        }
        img.save(&a).unwrap();
        let full = DynamicImage::ImageRgb8(img);
        for turns in 0..4u8 {
            let turned = media::rotate(full.clone(), turns);
            // The preview image: half the size.
            let base = (turned.width() / 2, turned.height() / 2);
            let crop = Crop {
                x: 100,
                y: 300,
                w: 200,
                h: 50,
            };
            let got = media::decode_finer(&a, turns, base, crop, &|| false).unwrap();
            let want = turned.crop_imm(200, 600, 400, 100);
            assert_eq!(got.to_rgb8(), want.to_rgb8(), "turns {turns}");
        }
    }

    /// Kept only where more can be drawn: not for an image no larger than
    /// its preview, nor for one whose header kura cannot read (HEIC).
    #[test]
    fn finer_is_kept_only_where_more_can_be_drawn() {
        let dir = tempfile::tempdir().unwrap();
        let small = write_png(dir.path(), "small.png");
        let big = dir.path().join("big.png");
        image::DynamicImage::new_rgb8(4096, 64).save(&big).unwrap();
        let heic = dir.path().join("photo.heic");
        std::fs::write(&heic, b"not an image kura reads").unwrap();
        let tools = document::Tools::default();
        let of = |path: &Path, base| {
            Finer::of(
                &Target::first(None, path.to_path_buf()),
                Some(path),
                base,
                &tools,
            )
        };
        assert!(of(&small, (16, 8)).is_none());
        assert!(matches!(of(&big, (2048, 32)), Some(Finer::Image { .. })));
        assert!(of(&big, (4096, 64)).is_none());
        assert!(of(&heic, (16, 8)).is_none());
        // A page MuPDF draws: whole pages only.
        let pdf = dir.path().join("a.pdf");
        std::fs::write(&pdf, b"%PDF").unwrap();
        let mutool = document::Tools {
            mutool: Some(PathBuf::from("/bin/true")),
            ..Default::default()
        };
        assert!(Finer::of(
            &Target::first(None, pdf.clone()),
            Some(&pdf),
            (16, 8),
            &mutool
        )
        .is_none());
        let poppler = document::Tools {
            pdftoppm: Some(PathBuf::from("/bin/true")),
            pdfinfo: Some(PathBuf::from("/bin/true")),
            ..Default::default()
        };
        assert!(matches!(
            Finer::of(
                &Target::first(None, pdf.clone()),
                Some(&pdf),
                (16, 8),
                &poppler
            ),
            Some(Finer::Page { .. })
        ));
    }

    /// An encode job for `target`, and its stop flag.
    fn encode_job(target: &Target, token: u64) -> (Job, Arc<AtomicBool>) {
        let stop = Arc::new(AtomicBool::new(false));
        let job = Job::Encode {
            target: target.clone(),
            token,
            picture: Arc::new(DynamicImage::new_rgb8(16, 8)),
            key: ViewKey {
                area: Size::new(10, 5),
                zoom: Zoom::default(),
            },
            id: 7,
            finer: None,
            stop: Arc::clone(&stop),
        };
        (job, stop)
    }

    #[test]
    fn only_the_latest_encode_is_made_one_at_a_time() {
        let q = Queue::new(Picker::halfblocks(), document::Tools::default());
        let t = Target::first(None, PathBuf::from("/a.png"));
        let (first, first_stop) = encode_job(&t, 1);
        q.push_encode(first);
        assert!(matches!(
            q.take(Lane::Load),
            Some(Job::Encode { token: 1, .. })
        ));
        // Asked again twice while it runs: it stops, the middle one is
        // dropped, and the last one waits for it.
        let (second, second_stop) = encode_job(&t, 2);
        q.push_encode(second);
        let (third, _) = encode_job(&t, 3);
        q.push_encode(third);
        assert!(first_stop.load(Ordering::Relaxed));
        assert!(!second_stop.load(Ordering::Relaxed));
        assert_eq!(q.lock().encodes.len(), 1);
        // One at a time: a load goes first meanwhile.
        let other = Target::first(None, PathBuf::from("/b.png"));
        let dir = tempfile::tempdir().unwrap();
        q.set_loads(vec![(other.clone(), None)], Some(&t), dir.path());
        assert!(matches!(q.take(Lane::Load), Some(Job::Load(l, _)) if l == other));
        q.encode_done();
        assert!(matches!(
            q.take(Lane::Load),
            Some(Job::Encode { token: 3, .. })
        ));
    }

    #[test]
    fn the_shown_load_goes_before_an_encode_and_stops_it() {
        let q = Queue::new(Picker::halfblocks(), document::Tools::default());
        let dir = tempfile::tempdir().unwrap();
        let page1 = Target::first(None, PathBuf::from("/d.pdf"));
        let page2 = Target {
            page: 1,
            ..page1.clone()
        };
        let (old, old_stop) = encode_job(&page1, 1);
        q.push_encode(old);
        assert!(matches!(q.take(Lane::Load), Some(Job::Encode { .. })));
        // `]`: page 2 is shown; page 1's encode is not wanted.
        q.set_loads(vec![(page2.clone(), None)], Some(&page2), dir.path());
        assert!(old_stop.load(Ordering::Relaxed));
        // One waiting for page 1 is dropped too.
        let (waiting, _) = encode_job(&page1, 2);
        q.lock().encodes.push_back(waiting);
        q.set_loads(vec![(page2.clone(), None)], Some(&page2), dir.path());
        assert!(q.lock().encodes.is_empty());
        assert!(matches!(q.take(Lane::Load), Some(Job::Load(t, _)) if t == page2));
        // An encode of the shown page waits for the shown page's load.
        q.encode_done();
        let page3 = Target {
            page: 2,
            ..page1.clone()
        };
        let (e2, _) = encode_job(&page2, 3);
        q.push_encode(e2);
        q.set_loads(vec![(page3.clone(), None)], Some(&page3), dir.path());
        assert!(q.lock().encodes.is_empty(), "page 2 is not shown");
        let (e3, _) = encode_job(&page3, 4);
        q.push_encode(e3);
        assert!(matches!(q.take(Lane::Load), Some(Job::Load(t, _)) if t == page3));
    }

    #[test]
    fn a_stopped_encode_gives_no_image() {
        let q = Queue::new(kitty_picker(), document::Tools::default());
        let dir = tempfile::tempdir().unwrap();
        let t = Target::first(None, PathBuf::from("/a.png"));
        let (job, stop) = encode_job(&t, 1);
        stop.store(true, Ordering::Relaxed);
        let (_, done) = run_job(job, &q, dir.path());
        assert!(matches!(done, Some(Done::Encoded { result: None, .. })));
        let (job, _) = encode_job(&t, 2);
        let (_, done) = run_job(job, &q, dir.path());
        assert!(matches!(
            done,
            Some(Done::Encoded {
                result: Some(Ok(_)),
                ..
            })
        ));
    }

    /// Keys pressed in a row: the image is made once they stop.
    #[test]
    fn zoom_keys_in_a_row_make_one_image() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.png");
        image::DynamicImage::new_rgb8(400, 200).save(&a).unwrap();
        let mut p = Previewer::new(kitty_picker());
        p.show(a.clone(), vec![]);
        p.wait_idle();
        draw_until_ready(&mut p, 40, 21);
        let first = p.next_token;
        p.zoom_in().unwrap();
        draw(&mut p, 40, 21);
        p.pan(Pan::Right).unwrap();
        draw(&mut p, 40, 21);
        p.zoom_in().unwrap();
        draw(&mut p, 40, 21);
        assert_eq!(p.next_token, first, "nothing made while the keys move it");
        assert!(
            matches!(p.entries[0].image, Image::Ready(..)),
            "the old image stays"
        );
        assert!(p.busy(), "polled soon");
        std::thread::sleep(SETTLE);
        assert!(p.poll(), "drawn again once it stays put");
        draw_until_ready(&mut p, 40, 21);
        assert_eq!(p.next_token, first + 1, "one image for the three keys");
    }

    /// Back from a program kura handed the terminal to (an editor): the
    /// cached images are sent again, not drawn as empty cells.
    #[test]
    fn images_are_sent_again_after_the_terminal_comes_back() {
        let dir = tempfile::tempdir().unwrap();
        let a = write_png(dir.path(), "a.png");
        let b = dir.path().join("b.txt");
        std::fs::write(&b, "text").unwrap();
        let mut p = Previewer::new(kitty_picker());
        p.show(a.clone(), vec![]);
        p.wait_idle();
        let buf = draw_until_ready(&mut p, 40, 21);
        assert!(stated_cells(&buf).is_some(), "sent");
        // Drawn again as it is: not sent twice.
        assert!(stated_cells(&draw(&mut p, 40, 21)).is_none());
        // To the text file, the editor runs, back to the image.
        p.show(b.clone(), vec![]);
        p.wait_idle();
        draw(&mut p, 40, 21);
        crate::kitty::screen_changed();
        p.show(a.clone(), vec![]);
        let start = Instant::now();
        loop {
            let buf = draw(&mut p, 40, 21);
            if stated_cells(&buf).is_some() {
                break;
            }
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "never sent again"
            );
            p.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A Kitty image leaves the terminal when the preview closes.
    #[test]
    fn closing_forgets_the_kitty_image() {
        let dir = tempfile::tempdir().unwrap();
        let a = write_png(dir.path(), "a.png");
        let mut p = Previewer::new(kitty_picker());
        p.show(a.clone(), vec![]);
        p.wait_idle();
        draw_until_ready(&mut p, 40, 21);
        draw(&mut p, 40, 21);
        let id = p.entries[0].id;
        assert!(crate::kitty::is_live(id));
        p.close();
        assert!(!crate::kitty::is_live(id));
    }

    #[test]
    fn a_pdf_page_is_drawn_again_when_zoomed() {
        if !poppler() {
            eprintln!("skipped: pdftoppm / pdfinfo not found");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("doc.pdf");
        std::fs::write(&pdf, document::tests::tiny_pdf(1)).unwrap();
        let mut p = Previewer::new(kitty_picker());
        p.show(pdf.clone(), vec![]);
        p.wait_idle();
        draw_until_ready(&mut p, 40, 21);
        let e = &p.entries[0];
        let base = e.picture.as_ref().map(|i| (i.width(), i.height())).unwrap();
        let crop = Crop {
            x: base.0 / 4,
            y: base.1 / 4,
            w: base.0 / 8,
            h: base.1 / 8,
        };
        let size = (crop.w * 3, crop.h * 3);
        let finer = e.finer.clone().expect("a page");
        let img = finer
            .draw(base, crop, size, &p.cache.dir, &p.queue.tools, &|| false)
            .expect("drawn again");
        // About the size asked for, from the crop only.
        assert!(img.width().abs_diff(size.0) <= 2, "{}", img.width());
        assert!(img.height().abs_diff(size.1) <= 2, "{}", img.height());
        // Its working file is gone.
        let left: Vec<_> = std::fs::read_dir(&p.cache.dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with("finer-"))
            .collect();
        assert!(left.is_empty());
        // Zoomed, the preview asks for it and gets an image.
        for _ in 0..4 {
            p.zoom_in().unwrap();
        }
        let buf = draw_until_ready(&mut p, 40, 21);
        assert!(stated_cells(&buf).is_some());
    }

    /// A whole page in a large pane: drawn again with the pixels the
    /// scale asks for, more than the 2048 it was first drawn at.
    #[test]
    fn a_whole_pdf_page_gets_the_pixels_the_scale_asks_for() {
        if !poppler() {
            eprintln!("skipped: pdftoppm / pdfinfo not found");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("doc.pdf");
        std::fs::write(&pdf, document::tests::tiny_pdf(1)).unwrap();
        let mut p = Previewer::new(kitty_picker());
        p.show(pdf.clone(), vec![]);
        p.wait_idle();
        let buf = draw_until_ready(&mut p, 250, 141);
        let page = p.entries[0].picture.as_ref().unwrap();
        assert_eq!(page.width().max(page.height()), 2048);
        let (w, h) = (stated(&buf, "s").unwrap(), stated(&buf, "v").unwrap());
        assert!(w.max(h) > 2048, "{w}x{h}");
        assert!(u64::from(w) * u64::from(h) <= crate::kitty::MAX_PIXELS);
    }

    /// Needs poppler (`pdftoppm`, `pdfinfo`); skipped without it.
    #[test]
    fn turns_document_pages_and_prefetches_the_next_one() {
        if !poppler() {
            eprintln!("skipped: pdftoppm / pdfinfo not found");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("doc.pdf");
        std::fs::write(&pdf, document::tests::tiny_pdf(3)).unwrap();
        let png = write_png(dir.path(), "z.png");
        let mut p = Previewer::new(Picker::halfblocks());
        let cache = p.cache.dir.clone();
        assert!(cache.is_dir());
        p.show(pdf.clone(), vec![png.clone()]);
        // Nothing to turn before the page count is known.
        assert_eq!(p.page(), None);
        assert_eq!(p.step_page(1, true), None);
        p.wait_idle();
        assert_eq!(p.page(), Some((0, 3)));
        assert_eq!(p.title().as_deref(), Some("doc.pdf  1/3"));
        // Once the page count is known, the second page is prefetched.
        let pages: Vec<usize> = p.wanted.iter().map(|t| t.page).collect();
        assert_eq!(pages, [0, 1, 0]);
        assert!(p.entries.iter().any(|e| e.target.page == 1));
        let e = p.entries.iter().find(|e| e.target.path == pdf).unwrap();
        assert!(has_image(e));
        assert!(e.info[0].starts_with("PDF  "), "{:?}", e.info);

        p.zoom_in().unwrap();
        assert_eq!(p.step_page(1, true), Some(1));
        assert!(p.zoom().is_whole(), "another page: the whole page");
        // Page 2 was prefetched: only page 3 is left to load.
        let loads: Vec<usize> = p
            .queue
            .lock()
            .loads
            .iter()
            .filter_map(|j| match j {
                Job::Load(t, _) => Some(t.page),
                Job::Encode { .. } => None,
            })
            .collect();
        assert!(loads.iter().all(|&page| page == 2), "{loads:?}");
        assert_eq!(p.page(), Some((1, 3)));
        // The next page and the neighbouring file are still wanted.
        let pages: Vec<usize> = p.wanted.iter().map(|t| t.page).collect();
        assert_eq!(pages, [1, 2, 0]);
        assert_eq!(p.wanted[2].path, png);
        assert_eq!(p.current(), Some(pdf.as_path()));
        p.wait_idle();
        assert_eq!(p.title().as_deref(), Some("doc.pdf  2/3"));
        // Page 3 was prefetched: no load needed.
        assert_eq!(p.step_page(5, true), Some(1));
        assert!(p.queue.lock().loads.is_empty());
        assert_eq!(p.step_page(1, true), Some(0));
        assert_eq!(p.step_page(usize::MAX, false), Some(2));
        assert_eq!(p.page(), Some((0, 3)));
        // Images have no pages.
        p.show(png.clone(), vec![]);
        assert_eq!(p.page(), None);
        assert_eq!(p.step_page(1, true), None);

        // `close` keeps the converted pages on disk; dropping (kura
        // exiting) removes them.
        p.close();
        assert!(std::fs::read_dir(&cache).unwrap().next().is_some());
        drop(p);
        assert!(!cache.exists());
    }

    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(w, h)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    /// An in-memory "host" with `files` (path, bytes).
    fn host_fs(files: &[(&Path, &[u8])]) -> Arc<crate::vfs::mem::MemFs> {
        let fs = crate::vfs::mem::MemFs::with(&[], &[]);
        for (path, bytes) in files {
            for dir in path
                .ancestors()
                .skip(1)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
            {
                let _ = fs.create_dir(dir);
            }
            let mut w = fs.open_write(path).unwrap();
            w.write_all(bytes).unwrap();
            w.flush().unwrap();
        }
        fs
    }

    fn on(host: &str, fs: &Arc<crate::vfs::mem::MemFs>) -> Origin {
        Origin::Remote {
            host: host.into(),
            fs: Arc::<crate::vfs::mem::MemFs>::clone(fs),
        }
    }

    fn listed(fs: &crate::vfs::mem::MemFs, path: &Path) -> Listed {
        let m = fs.metadata(path).unwrap();
        Listed {
            path: path.to_path_buf(),
            modified: m.modified,
            len: m.len,
        }
    }

    fn info_of(p: &Previewer, host: Option<&str>, path: &Path) -> Vec<String> {
        let target = Target::first(host, path.to_path_buf());
        let e = p.entries.iter().find(|e| e.target == target);
        e.map(|e| e.info.clone()).unwrap_or_default()
    }

    fn wait_for(p: &mut Previewer, host: Option<&str>, path: &Path) {
        let target = Target::first(host, path.to_path_buf());
        let start = Instant::now();
        while !p.entries.iter().any(|e| e.target == target) {
            assert!(start.elapsed() < Duration::from_secs(10), "load timed out");
            p.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The decoded size of the entry of `target`, once loaded.
    fn cells(p: &Previewer, target: &Target) -> Size {
        let e = p.entries.iter().find(|e| &e.target == target).unwrap();
        assert!(has_image(e), "no image");
        let pic = e.picture.as_ref().expect("decoded");
        Size::new(
            u16::try_from(pic.width()).unwrap(),
            u16::try_from(pic.height()).unwrap(),
        )
    }

    #[test]
    fn r_and_capital_r_turn_the_shown_image_until_another_file_is_shown() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.png");
        std::fs::write(&a, png_bytes(32, 8)).unwrap();
        let b = write_png(dir.path(), "b.png");
        let mut p = Previewer::new(Picker::halfblocks());
        p.show(a.clone(), vec![b.clone()]);
        p.wait_idle();
        let upright = Target::first(None, a.clone());
        let wide = cells(&p, &upright);

        assert!(p.rotate(true));
        assert_eq!(p.turns(), 1);
        assert_eq!(p.title().as_deref(), Some("a.png  ↻90°"));
        // Still prefetching the neighbour.
        assert_eq!(p.wanted(), [a.as_path(), b.as_path()]);
        p.wait_idle();
        let turned = Target {
            turns: 1,
            ..upright.clone()
        };
        let tall = cells(&p, &turned);
        assert!(wide.width > wide.height && tall.width < tall.height);
        assert!(p.shown_info().unwrap()[0].starts_with("8x32  PNG"));
        // Turned for the red pen too.
        assert_eq!(p.annotation_source().map(|s| s.2), Some(1));
        // The file is not changed.
        assert_eq!(std::fs::read(&a).unwrap(), png_bytes(32, 8));

        // Shown again (the `P` pane, on every draw): still turned.
        p.show(a.clone(), vec![b.clone()]);
        assert_eq!(p.turns(), 1);
        // Counterclockwise: back where it was, from the cache.
        assert!(p.rotate(false));
        assert_eq!(p.turns(), 0);
        assert!(p.queue.lock().loads.is_empty());
        assert!(p.rotate(false));
        assert_eq!(p.turns(), 3);
        assert_eq!(p.title().as_deref(), Some("a.png  ↻270°"));
        assert!(p.rotate(true));
        assert!(p.rotate(true));
        assert_eq!(p.turns(), 1);

        // Another file shows upright, and so does coming back.
        p.show(b.clone(), vec![a.clone()]);
        assert_eq!(p.turns(), 0);
        p.show(a.clone(), vec![b.clone()]);
        assert_eq!(p.turns(), 0);

        // Hidden (the cursor of the `P` pane went to a text file) and
        // shown again: upright.
        assert!(p.rotate(true));
        p.hide();
        assert!(!p.rotate(true));
        p.show(a.clone(), vec![]);
        assert_eq!(p.turns(), 0);

        // `unrotate`: the `Enter` preview closed with `P` on.
        assert!(p.rotate(true));
        p.unrotate();
        assert_eq!(p.turns(), 0);
        assert_eq!(p.current(), Some(a.as_path()));
    }

    #[test]
    fn the_size_of_a_quarter_turned_image_is_swapped() {
        assert_eq!(
            swap_size("4032x3024  JPEG  2.1 MB"),
            "3024x4032  JPEG  2.1 MB"
        );
        assert_eq!(
            swap_size("Cannot decode image: x"),
            "Cannot decode image: x"
        );
        assert_eq!(swap_size("12x"), "12x");
    }

    #[test]
    fn only_images_are_turned() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = Previewer::new(Picker::halfblocks());
        assert!(!p.rotate(true));
        for name in ["v.mp4", "d.pdf"] {
            let path = dir.path().join(name);
            std::fs::write(&path, b"").unwrap();
            p.show(path, vec![]);
            assert!(!p.rotate(true));
            assert!(!p.rotate(false));
            assert_eq!(p.turns(), 0);
        }
    }

    #[test]
    fn an_image_on_a_host_turns_without_fetching_it_again() {
        let path = Path::new("/srv/pics/p.png");
        let fs = host_fs(&[(path, &png_bytes(32, 8))]);
        let mut p = Previewer::new(Picker::halfblocks());
        p.show_from(on("web", &fs), listed(&fs, path), vec![]);
        wait_for(&mut p, Some("web"), path);
        // The host's copy goes away: the turned image comes from the
        // copy fetched before.
        fs.remove_file(path).unwrap();
        assert!(p.rotate(true));
        p.wait_idle();
        let turned = Target {
            turns: 1,
            ..Target::first(Some("web"), path.to_path_buf())
        };
        let tall = cells(&p, &turned);
        assert!(tall.width < tall.height);
        assert_eq!(p.annotation_source().map(|s| s.2), Some(1));
    }

    #[test]
    fn files_on_a_host_are_fetched_into_the_session_directory() {
        let path = Path::new("/srv/pics/p.png");
        let fs = host_fs(&[(path, &png_bytes(32, 8))]);
        let mut p = Previewer::new(Picker::halfblocks());
        p.show_from(on("web", &fs), listed(&fs, path), vec![]);
        assert_eq!(p.current(), Some(path));
        assert_eq!(p.title().as_deref(), Some("p.png"));
        assert!(p.busy());
        wait_for(&mut p, Some("web"), path);
        assert!(info_of(&p, Some("web"), path)[0].starts_with("32x8  PNG"));
        let e = p.entries.iter().find(|e| e.target.path == path).unwrap();
        assert!(has_image(e));

        // The copy keeps its name, under a directory keyed by the file.
        let cache = p.cache.dir.clone();
        let m = fs.metadata(path).unwrap();
        let copy = cache
            .join(fetch_key("web", path, m.modified, m.len))
            .join("p.png");
        assert_eq!(std::fs::read(&copy).unwrap(), png_bytes(32, 8));
        // Removed when kura exits.
        drop(p);
        assert!(!cache.exists());
    }

    #[test]
    fn a_file_on_a_host_is_not_mistaken_for_a_local_file_at_the_same_path() {
        let dir = tempfile::tempdir().unwrap();
        let local = write_png(dir.path(), "a.png"); // 16x8
        let fs = host_fs(&[(&local, &png_bytes(32, 8))]);
        let other = host_fs(&[(&local, &png_bytes(10, 4))]);
        let mut p = Previewer::new(Picker::halfblocks());
        p.show(local.clone(), vec![]);
        wait_for(&mut p, None, &local);

        // Same path on a host: loaded again, not taken from the cache.
        p.show_from(on("web", &fs), listed(&fs, &local), vec![]);
        assert!(p.busy());
        wait_for(&mut p, Some("web"), &local);
        // Same path on another host, with the same name and time.
        p.show_from(on("db", &other), listed(&other, &local), vec![]);
        wait_for(&mut p, Some("db"), &local);

        assert!(info_of(&p, None, &local)[0].starts_with("16x8  PNG"));
        assert!(info_of(&p, Some("web"), &local)[0].starts_with("32x8  PNG"));
        assert!(info_of(&p, Some("db"), &local)[0].starts_with("10x4  PNG"));
        assert!(p.shown_info().unwrap()[0].starts_with("10x4  PNG"));
        // Back to the local file: still the local one.
        p.show(local.clone(), vec![]);
        assert!(p.shown_info().unwrap()[0].starts_with("16x8  PNG"));
    }

    #[test]
    fn fetch_keys_tell_hosts_paths_times_and_sizes_apart() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(100);
        let a = Path::new("/x/a.png");
        let key = fetch_key("web", a, Some(t), 10);
        assert_eq!(key, fetch_key("web", a, Some(t), 10));
        for other in [
            fetch_key("db", a, Some(t), 10),
            fetch_key("web", Path::new("/x/b.png"), Some(t), 10),
            fetch_key("web", a, Some(t + Duration::from_secs(1)), 10),
            fetch_key("web", a, None, 10),
            fetch_key("web", a, Some(t), 11),
        ] {
            assert_ne!(key, other);
        }
    }

    #[test]
    fn a_fetched_file_is_reused_until_the_listing_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = Path::new("/srv/a.png");
        let fs = host_fs(&[(path, &png_bytes(32, 8))]);
        let f = Fetch {
            fs: Arc::<crate::vfs::mem::MemFs>::clone(&fs),
            stamp: None,
            max: REMOTE_PREVIEW_MAX,
        };
        let copy = fetch(&f, "web", path, dir.path()).unwrap();
        // Fetched once: no need to read the host again.
        fs.make_unreadable("/srv/a.png");
        let f = Fetch {
            fs: Arc::<crate::vfs::mem::MemFs>::clone(&fs),
            stamp: Some((None, png_bytes(32, 8).len() as u64)),
            max: REMOTE_PREVIEW_MAX,
        };
        assert_eq!(fetch(&f, "web", path, dir.path()).unwrap(), copy);
        // A new size in the listing means a new file: fetched again.
        let changed = Fetch {
            stamp: Some((None, 7)),
            ..f.clone()
        };
        let e = fetch(&changed, "web", path, dir.path()).unwrap_err();
        assert!(e.starts_with("Cannot fetch over ssh: "), "{e}");
        // A failed fetch leaves no part file behind.
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flat_map(|d| std::fs::read_dir(d.unwrap().path()).unwrap())
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, [std::ffi::OsString::from("a.png")]);
    }

    #[test]
    fn a_changed_file_on_a_host_is_fetched_again() {
        let path = Path::new("/srv/a.png");
        let fs = host_fs(&[(path, &png_bytes(32, 8))]);
        let mut p = Previewer::new(Picker::halfblocks());
        p.show_from(on("web", &fs), listed(&fs, path), vec![]);
        wait_for(&mut p, Some("web"), path);
        // Same listing: cached, nothing to load.
        p.show_from(on("web", &fs), listed(&fs, path), vec![]);
        assert!(!p.busy());
        // Rewritten (the listing shows another size): loaded again.
        let mut w = fs.open_write(path).unwrap();
        w.write_all(&png_bytes(400, 300)).unwrap();
        drop(w);
        p.show_from(on("web", &fs), listed(&fs, path), vec![]);
        assert!(p.busy());
        p.wait_idle();
        assert!(p.shown_info().unwrap()[0].starts_with("400x300  PNG"));
    }

    #[test]
    fn files_on_a_host_over_the_limit_are_not_fetched() {
        let path = Path::new("/srv/huge.png");
        let fs = host_fs(&[(path, b"x")]);
        // Unreadable: a fetch would fail with another message.
        fs.make_unreadable("/srv/huge.png");
        let mut p = Previewer::new(Picker::halfblocks());
        let huge = Listed {
            path: path.to_path_buf(),
            modified: None,
            len: 100 << 20,
        };
        p.show_from(on("web", &fs), huge.clone(), vec![]);
        p.wait_idle();
        assert_eq!(
            p.shown_info().unwrap(),
            ["Too large to preview over ssh (100.0 MiB; limit 64.0 MiB)"]
        );
        // Also for the status line, once while the file is shown.
        assert_eq!(
            p.take_fetch_error().as_deref(),
            Some("Too large to preview over ssh (100.0 MiB; limit 64.0 MiB)")
        );
        assert_eq!(p.take_fetch_error(), None);
        p.show_from(on("web", &fs), huge.clone(), vec![]);
        assert_eq!(p.take_fetch_error(), None);
        assert_eq!(p.title().as_deref(), Some("huge.png"));
        let e = p.entries.iter().find(|e| e.target.path == path).unwrap();
        assert!(matches!(e.image, Image::None));
    }

    #[test]
    fn the_limit_comes_from_the_config_and_applies_while_fetching() {
        let small = Path::new("/srv/small.png");
        let big = Path::new("/srv/big.png");
        let fs = host_fs(&[(small, &png_bytes(4, 4)), (big, &[7u8; 2000])]);
        let mut p = Previewer::new(Picker::halfblocks());
        p.set_remote_max(1000);
        p.show_from(on("web", &fs), listed(&fs, small), vec![]);
        p.wait_idle();
        assert!(p.shown_info().unwrap()[0].starts_with("4x4  PNG"));
        assert_eq!(p.take_fetch_error(), None);
        // The listing said it was small, but it grew: stopped at the limit.
        let grown = Listed {
            len: 10,
            ..listed(&fs, big)
        };
        p.show_from(on("web", &fs), grown, vec![]);
        p.wait_idle();
        let reason = "Too large to preview over ssh (1001 B; limit 1000 B)";
        assert_eq!(p.shown_info().unwrap(), [reason]);
        assert_eq!(p.take_fetch_error().as_deref(), Some(reason));
        // Another file in between: told again when it is shown again.
        p.show_from(on("web", &fs), listed(&fs, small), vec![]);
        assert_eq!(p.take_fetch_error(), None);
        p.show_from(on("web", &fs), listed(&fs, big), vec![]);
        p.wait_idle();
        assert_eq!(
            p.take_fetch_error().as_deref(),
            Some("Too large to preview over ssh (2.0 KiB; limit 1000 B)")
        );
    }

    #[test]
    fn sizes_are_shown_in_binary_units() {
        assert_eq!(binary_size(0), "0 B");
        assert_eq!(binary_size(1023), "1023 B");
        assert_eq!(binary_size(1536), "1.5 KiB");
        assert_eq!(binary_size(64 << 20), "64.0 MiB");
        assert_eq!(binary_size(200_000_000), "190.7 MiB");
        assert_eq!(binary_size(3 << 30), "3.0 GiB");
    }

    #[test]
    fn only_images_are_prefetched_from_a_host() {
        let fs = host_fs(&[]);
        let mut p = Previewer::new(Picker::halfblocks());
        let file = |name: &str| Listed {
            path: PathBuf::from(name),
            modified: None,
            len: 1,
        };
        p.hide();
        p.show_from(
            on("web", &fs),
            file("/a.mp4"),
            vec![file("/b.png"), file("/c.mp4"), file("/d.pdf")],
        );
        assert_eq!(p.wanted(), [Path::new("/a.mp4"), Path::new("/b.png")]);
        // Locally everything given is prefetched.
        p.show_from(
            Origin::Local,
            file("/a.mp4"),
            vec![file("/b.png"), file("/c.mp4")],
        );
        assert_eq!(p.wanted().len(), 3);
    }

    #[test]
    fn new_request_replaces_pending_loads() {
        let q = Queue::new(Picker::halfblocks(), document::Tools::default());
        let cache = Path::new("/nonexistent-kura-cache");
        let paths: Vec<Target> = ["a", "b.pptx", "c", "d.docx"]
            .iter()
            .map(|p| Target::first(Some("web"), PathBuf::from(p)))
            .collect();
        let loads = |t: &[Target]| t.iter().map(|t| (t.clone(), None)).collect();
        q.set_loads(loads(&paths), None, cache);
        {
            let jobs = q.lock();
            assert_eq!((jobs.loads.len(), jobs.converts.len()), (2, 2));
        };
        // The cursor left b.pptx before its conversion started.
        q.set_loads(loads(&paths[2..]), None, cache);
        let jobs = q.lock();
        assert_eq!(jobs.loads.len(), 1);
        assert!(matches!(&jobs.loads[0], Job::Load(t, _) if t == &paths[2]));
        assert_eq!(jobs.converts.len(), 1);
        assert!(matches!(&jobs.converts[0], Job::Load(t, _) if t == &paths[3]));
    }

    #[test]
    fn an_html_page_not_drawn_yet_needs_drawing() {
        let dir = tempfile::tempdir().unwrap();
        let page = dir.path().join("a.html");
        std::fs::write(&page, "a").unwrap();
        let browser = document::Tools {
            browser: Some(html::Browser {
                program: PathBuf::from("/nonexistent/chrome"),
            }),
            ..document::Tools::default()
        };
        let p = Previewer::with_tools(Picker::halfblocks(), browser);
        assert!(p.html_needs_drawing(&page, 0));
        assert!(!p.html_needs_drawing(&dir.path().join("a.png"), 0));
        // Without a browser nothing is drawn.
        let p = Previewer::with_tools(Picker::halfblocks(), document::Tools::default());
        assert!(!p.html_needs_drawing(&page, 0));
    }

    #[test]
    fn html_loads_take_the_conversion_lane_and_stop_when_not_wanted() {
        let tools = document::Tools {
            browser: Some(html::Browser {
                program: PathBuf::from("/nonexistent/chrome"),
            }),
            ..document::Tools::default()
        };
        let q = Queue::new(Picker::halfblocks(), tools.clone());
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.html"), dir.path().join("b.html"));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        let (ta, tb) = (Target::first(None, a), Target::first(None, b));
        assert_eq!(lane_of(&ta, dir.path(), &tools), Lane::Convert);
        assert_eq!(
            lane_of(
                &Target::first(Some("web"), PathBuf::from("/x.htm")),
                dir.path(),
                &tools
            ),
            Lane::Convert
        );
        q.set_loads(
            vec![(ta.clone(), None), (tb.clone(), None)],
            None,
            dir.path(),
        );
        let Some(Job::Load(running, _)) = q.take(Lane::Convert) else {
            panic!("no conversion");
        };
        assert_eq!(running, ta);
        let flag = q.cancel_flag(&ta);
        // Still wanted: it goes on.
        q.set_loads(
            vec![(ta.clone(), None), (tb.clone(), None)],
            None,
            dir.path(),
        );
        assert!(!flag.load(Ordering::Relaxed));
        // The cursor moved on: stopped.
        q.set_loads(vec![(tb.clone(), None)], None, dir.path());
        assert!(flag.load(Ordering::Relaxed));
        q.finish(Some(&ta));
        assert!(!q.lock().cancels.contains_key(&ta));
        // Hiding the preview drops HTML loads and stops the running one.
        let Some(Job::Load(running, _)) = q.take(Lane::Convert) else {
            panic!("no conversion");
        };
        assert_eq!(running, tb);
        let flag = q.cancel_flag(&tb);
        q.set_loads(
            vec![
                (tb.clone(), None),
                (Target::first(None, "c.html".into()), None),
            ],
            None,
            dir.path(),
        );
        q.cancel_html();
        assert!(flag.load(Ordering::Relaxed));
        assert!(q.lock().converts.is_empty() && q.lock().loads.is_empty());
    }

    #[test]
    fn eviction_keeps_the_shown_entry() {
        let mut p = Previewer::new(Picker::halfblocks());
        p.wanted = vec![Target::first(None, PathBuf::from("0"))];
        for i in 0..CACHE_ENTRIES + 3 {
            p.entries.push(Entry {
                target: Target::first(None, PathBuf::from(i.to_string())),
                stamp: None,
                title: String::new(),
                info: vec![],
                pages: None,
                fetch_error: None,
                source: None,
                finer: None,
                picture: None,
                id: 0,
                image: Image::None,
                bytes: 1,
                generation: 0,
            });
        }
        p.evict();
        assert_eq!(p.entries.len(), CACHE_ENTRIES);
        assert!(p.entries.iter().any(|e| e.target.path == Path::new("0")));

        // Byte limit: one huge entry besides the shown one is dropped.
        p.entries[1].bytes = CACHE_BYTES;
        p.evict();
        assert!(p.entries.iter().all(|e| e.bytes < CACHE_BYTES));
        assert!(p.entries.iter().any(|e| e.target.path == Path::new("0")));
    }

    /// What may not reach the screen as it is: ESC (an escape sequence)
    /// and U+202E (turns the writing direction around).
    fn assert_harmless(line: &str) {
        assert!(
            !line.contains('\u{1b}') && !line.contains('\u{202e}'),
            "{line:?}"
        );
    }

    #[test]
    fn an_error_from_the_host_is_shown_harmless() {
        let path = Path::new("/srv/a.png");
        let fs = host_fs(&[(path, &png_bytes(4, 4))]);
        let listing = listed(&fs, path);
        fs.fail_reads_with("/srv/a.png", "lost \u{1b}[2J\u{202e}gnp.exe");
        let mut p = Previewer::new(Picker::halfblocks());
        p.show_from(on("web", &fs), listing, vec![]);
        p.wait_idle();
        let drawn = drawn_info(&mut p);
        assert_harmless(&drawn);
        assert!(
            drawn.contains("Cannot fetch over ssh: lost ?[2J?gnp.exe"),
            "{drawn:?}"
        );
        // Kept as it came, for the status line (which makes it harmless
        // and gives it to `kura msg` as it is).
        let raw = "Cannot fetch over ssh: lost \u{1b}[2J\u{202e}gnp.exe";
        assert_eq!(p.shown_info().unwrap(), [raw]);
        assert_eq!(p.take_fetch_error().as_deref(), Some(raw));
    }

    /// The rows the shown preview draws in 60 × 6 cells, one after
    /// another.
    fn drawn_info(p: &mut Previewer) -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 6)).unwrap();
        term.draw(|f| p.draw_body(f, f.area())).unwrap();
        let buf = term.backend().buffer();
        (0..6)
            .flat_map(|y| (0..60).map(move |x| (x, y)))
            .map(|xy| buf[xy].symbol().to_string())
            .collect()
    }

    /// Needs `sh`.
    #[cfg(unix)]
    #[test]
    fn what_a_converter_says_on_stderr_is_shown_harmless() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let soffice = d.join("soffice");
        document::tests::write_script(
            &soffice,
            "printf 'bad \\033[31mred\\342\\200\\256fdp.exe\\n' >&2\nexit 1",
        );
        let tools = document::Tools {
            soffice: Some(soffice.clone()),
            pdftoppm: Some(soffice.clone()),
            pdfinfo: Some(soffice),
            ..Default::default()
        };
        let a = d.join("a.pptx");
        std::fs::write(&a, b"a").unwrap();
        let mut p = Previewer::with_tools(Picker::halfblocks(), tools);
        p.show(a, vec![]);
        p.wait_idle();
        let drawn = drawn_info(&mut p);
        assert_harmless(&drawn);
        assert!(drawn.contains("bad ?[31mred?fdp.exe"), "{drawn:?}");
    }
}
