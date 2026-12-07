//! PDF and Office document previews: pages rendered to images with
//! external commands, cached on disk for the session.
//!
//! - **PDF**: `pdftoppm` + `pdfinfo` (poppler) or `mutool` (MuPDF) render
//!   one page at a time.
//! - **Office** (pptx, docx, xlsx, odp, ...): LibreOffice
//!   (`soffice --headless --convert-to pdf`) converts the file to PDF
//!   first, with its own profile in the cache directory so it does not
//!   share settings with a LibreOffice the user is running.
//! - **macOS fallback**: Quick Look (`qlmanage -t`) makes a thumbnail of
//!   the first page (no page turning).
//!
//! Every command gets paths as arguments (no shell) and is stopped after
//! [`CONVERT_TIMEOUT`]. Results live in a per-session cache directory,
//! keyed by the file's path, modification time and size ([`cache_key`]),
//! so opening the same file again does not convert it again. The cache is
//! removed when kura exits (see [`crate::preview::Previewer`]).

use std::{
    collections::hash_map::DefaultHasher,
    ffi::{OsStr, OsString},
    fs,
    hash::{Hash, Hasher},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant, SystemTime},
};

use image::DynamicImage;

use crate::i18n::tf;
use crate::media::MAX_PREVIEW_EDGE;

/// Longest a conversion command may run before it is stopped.
pub const CONVERT_TIMEOUT: Duration = Duration::from_secs(60);

/// Where LibreOffice lives on macOS when it is not on `PATH`.
const MAC_SOFFICE: &str = "/Applications/LibreOffice.app/Contents/MacOS/soffice";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocKind {
    Pdf,
    /// Office / OpenDocument / iWork: converted to PDF by LibreOffice.
    Office,
}

/// The kind of document `path` is, by extension (case-insensitive).
pub fn kind(path: &Path) -> Option<DocKind> {
    let ext = path.extension()?.to_str()?.to_lowercase();
    match ext.as_str() {
        "pdf" => Some(DocKind::Pdf),
        "pptx" | "ppt" | "pptm" | "docx" | "doc" | "docm" | "xlsx" | "xls" | "xlsm" | "odp"
        | "odt" | "ods" | "key" | "pages" | "numbers" => Some(DocKind::Office),
        _ => None,
    }
}

/// Whether `path` is a PDF or an Office document (by extension).
pub fn is_document(path: &Path) -> bool {
    kind(path).is_some()
}

/// The external commands found on this machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tools {
    pub pdftoppm: Option<PathBuf>,
    pub pdfinfo: Option<PathBuf>,
    pub mutool: Option<PathBuf>,
    pub soffice: Option<PathBuf>,
    pub qlmanage: Option<PathBuf>,
    /// Chrome / Chromium / Edge, to draw HTML files ([`crate::html`]).
    pub browser: Option<crate::html::Browser>,
}

impl Tools {
    /// Look the commands up on `PATH` (and LibreOffice's usual place on
    /// macOS). Quick Look is used on macOS only.
    pub fn detect() -> Self {
        let path = std::env::var_os("PATH");
        let path = path.as_deref();
        let mac = cfg!(target_os = "macos");
        let mac_soffice = [PathBuf::from(MAC_SOFFICE)];
        let extra: &[PathBuf] = if mac { &mac_soffice } else { &[] };
        Tools {
            pdftoppm: find_program("pdftoppm", path, &[]),
            pdfinfo: find_program("pdfinfo", path, &[]),
            mutool: find_program("mutool", path, &[]),
            soffice: find_program("soffice", path, extra)
                .or_else(|| find_program("libreoffice", path, &[])),
            qlmanage: if mac {
                find_program("qlmanage", path, &[])
            } else {
                None
            },
            browser: crate::html::detect(),
        }
    }

    /// The commands found at the first call ([`Tools::detect`]).
    pub fn get() -> &'static Tools {
        static TOOLS: OnceLock<Tools> = OnceLock::new();
        TOOLS.get_or_init(Tools::detect)
    }
}

/// The first executable file named `name` in the directories of
/// `path_var` (a `PATH` value), else the first executable of `extra`.
pub fn find_program(name: &str, path_var: Option<&OsStr>, extra: &[PathBuf]) -> Option<PathBuf> {
    path_var
        .into_iter()
        .flat_map(std::env::split_paths)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .chain(extra.iter().cloned())
        .find(|p| is_executable(p))
}

pub(crate) fn is_executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        meta.is_file()
    }
}

/// Renders PDF pages to images.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rasterizer {
    Poppler { pdftoppm: PathBuf, pdfinfo: PathBuf },
    Mutool(PathBuf),
}

/// How a document is turned into images.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Backend {
    /// Every page, with page turning; Office files go through LibreOffice
    /// (`office`) first.
    Pages {
        office: Option<PathBuf>,
        raster: Rasterizer,
    },
    /// macOS Quick Look: a thumbnail of the first page only.
    QuickLook(PathBuf),
}

fn rasterizer(tools: &Tools) -> Option<Rasterizer> {
    match (&tools.pdftoppm, &tools.pdfinfo, &tools.mutool) {
        (Some(pdftoppm), Some(pdfinfo), _) => Some(Rasterizer::Poppler {
            pdftoppm: pdftoppm.clone(),
            pdfinfo: pdfinfo.clone(),
        }),
        (_, _, Some(mutool)) => Some(Rasterizer::Mutool(mutool.clone())),
        _ => None,
    }
}

/// Pick the commands to preview a document of `kind` with: pages when
/// poppler / MuPDF (and LibreOffice for Office files) are there, else a
/// Quick Look thumbnail, else nothing.
pub fn choose_backend(kind: DocKind, tools: &Tools) -> Option<Backend> {
    let pages = match (kind, rasterizer(tools)) {
        (DocKind::Pdf, Some(raster)) => Some(Backend::Pages {
            office: None,
            raster,
        }),
        (DocKind::Office, Some(raster)) => tools.soffice.clone().map(|soffice| Backend::Pages {
            office: Some(soffice),
            raster,
        }),
        (_, None) => None,
    };
    pages.or_else(|| tools.qlmanage.clone().map(Backend::QuickLook))
}

/// The backend for `path` with the commands of this machine; None if it
/// is not a document or cannot be previewed here.
pub fn backend_for(path: &Path) -> Option<Backend> {
    choose_backend(kind(path)?, Tools::get())
}

/// What to install to preview a document of `kind` (when
/// [`choose_backend`] found nothing).
pub fn missing_hint(kind: DocKind, tools: &Tools) -> String {
    const POPPLER: &str = "poppler (brew install poppler / apt install poppler-utils)";
    match kind {
        DocKind::Pdf => tf!(
            "To preview PDF, install {POPPLER}",
            "PDF をプレビューするには {POPPLER} を入れる"
        ),
        DocKind::Office if tools.soffice.is_some() => tf!(
            "To preview this document, install {POPPLER}",
            "この文書をプレビューするには {POPPLER} を入れる"
        ),
        DocKind::Office if rasterizer(tools).is_some() => {
            const OFFICE: &str =
                "LibreOffice (brew install --cask libreoffice / apt install libreoffice)";
            tf!(
                "To preview this document, install {OFFICE}",
                "この文書をプレビューするには {OFFICE} を入れる"
            )
        }
        DocKind::Office => tf!(
            "To preview this document, install LibreOffice and {POPPLER}",
            "この文書をプレビューするには LibreOffice と {POPPLER} を入れる"
        ),
    }
}

/// Cache directory name for a file: a hash of its path, modification
/// time and size, so a changed file is converted again.
pub fn cache_key(path: &Path, modified: Option<SystemTime>, len: u64) -> String {
    let mut h = DefaultHasher::new();
    path.hash(&mut h);
    modified.hash(&mut h);
    len.hash(&mut h);
    format!("{:016x}", h.finish())
}

/// Whether showing `path` still needs a slow conversion: an Office file
/// that LibreOffice (or Quick Look) has not converted under `cache` yet.
/// The preview runs these on their own worker (#107), so images and
/// already converted documents do not wait behind a conversion.
pub fn needs_conversion(path: &Path, cache: &Path) -> bool {
    if kind(path) != Some(DocKind::Office) {
        return false;
    }
    let Ok(meta) = fs::metadata(path) else {
        return true;
    };
    let dir = cache.join(cache_key(path, meta.modified().ok(), meta.len()));
    !dir.join("document.pdf").exists() && !dir.join("quicklook.png").exists()
}

/// Page `n` steps after (`forward`) or before `page` (0-based) in a
/// document of `total` pages, and how many steps were actually taken
/// (fewer than `n` at the first / last page).
pub fn step_page(page: usize, total: usize, n: usize, forward: bool) -> (usize, usize) {
    let last = total.saturating_sub(1);
    let page = page.min(last);
    let to = if forward {
        page.saturating_add(n).min(last)
    } else {
        page.saturating_sub(n)
    };
    (to, to.abs_diff(page))
}

/// One rendered page.
#[derive(Debug)]
pub struct Rendered {
    pub image: DynamicImage,
    /// Number of pages (1 for a Quick Look thumbnail).
    pub pages: usize,
    /// Only the first page can be shown (Quick Look).
    pub first_page_only: bool,
}

/// LibreOffice must not run twice with the same profile.
static SOFFICE: Mutex<()> = Mutex::new(());

/// Converts documents into page images under a cache directory.
pub struct Converter<'a> {
    pub backend: &'a Backend,
    /// Session cache directory (must exist).
    pub cache: &'a Path,
    pub timeout: Duration,
}

impl Converter<'_> {
    /// Render page `page` (0-based) of `path`, reusing earlier results.
    /// Slow (external commands): call it off the UI thread.
    pub fn render(&self, path: &Path, page: usize) -> io::Result<Rendered> {
        let meta = fs::metadata(path)?;
        let dir = self
            .cache
            .join(cache_key(path, meta.modified().ok(), meta.len()));
        // Not `create_dir_all`: once the session cache is removed (kura
        // exiting), late workers must not create it again.
        match fs::create_dir(&dir) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        match self.backend {
            Backend::QuickLook(qlmanage) => {
                let png = dir.join("quicklook.png");
                if !png.exists() {
                    self.quick_look(qlmanage, path, &dir, &png)?;
                }
                Ok(Rendered {
                    image: decode(&png)?,
                    pages: 1,
                    first_page_only: true,
                })
            }
            Backend::Pages { office, raster } => {
                let pdf = match office {
                    Some(soffice) => self.office_pdf(soffice, path, &dir)?,
                    None => path.to_path_buf(),
                };
                let pages = self.page_count(raster, &pdf, &dir)?;
                if page >= pages {
                    return Err(io::Error::other(format!("No page {}", page + 1)));
                }
                let png = dir.join(format!("page-{}.png", page + 1));
                if !png.exists() {
                    self.rasterize(raster, &pdf, page, &dir, &png)?;
                }
                Ok(Rendered {
                    image: decode(&png)?,
                    pages,
                    first_page_only: false,
                })
            }
        }
    }

    /// The PDF LibreOffice made of `path` (converted on the first call).
    fn office_pdf(&self, soffice: &Path, path: &Path, dir: &Path) -> io::Result<PathBuf> {
        let pdf = dir.join("document.pdf");
        if pdf.exists() {
            return Ok(pdf);
        }
        let _one_at_a_time = SOFFICE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Another worker may have converted it while this one waited.
        if pdf.exists() {
            return Ok(pdf);
        }
        let out = fresh_dir(dir, "soffice-out")?;
        let profile = self.cache.join("libreoffice-profile");
        let mut cmd = Command::new(soffice);
        cmd.args(soffice_args(&profile, &out, path));
        run(cmd, self.timeout, "LibreOffice")?;
        let made = first_with_extension(&out, "pdf")
            .ok_or_else(|| io::Error::other("LibreOffice made no PDF"))?;
        fs::rename(made, &pdf)?;
        let _ = fs::remove_dir_all(&out);
        Ok(pdf)
    }

    fn page_count(&self, raster: &Rasterizer, pdf: &Path, dir: &Path) -> io::Result<usize> {
        let saved = dir.join("pages.txt");
        if let Some(n) = fs::read_to_string(&saved)
            .ok()
            .and_then(|s| s.trim().parse().ok())
        {
            return Ok(n);
        }
        let (mut cmd, name) = match raster {
            Rasterizer::Poppler { pdfinfo, .. } => (Command::new(pdfinfo), "pdfinfo"),
            Rasterizer::Mutool(mutool) => {
                let mut cmd = Command::new(mutool);
                cmd.arg("info");
                (cmd, "mutool")
            }
        };
        cmd.arg(pdf);
        let out = run(cmd, self.timeout, name)?;
        let n = parse_page_count(&String::from_utf8_lossy(&out))
            .ok_or_else(|| io::Error::other(format!("{name}: no page count")))?;
        let _ = fs::write(&saved, n.to_string());
        Ok(n)
    }

    fn rasterize(
        &self,
        raster: &Rasterizer,
        pdf: &Path,
        page: usize,
        dir: &Path,
        png: &Path,
    ) -> io::Result<()> {
        // Written under a temporary name, then renamed: a half-written
        // file is never taken for a finished page.
        let tmp = dir.join(format!("page-{}.tmp", page + 1));
        let (mut cmd, name) = match raster {
            Rasterizer::Poppler { pdftoppm, .. } => (Command::new(pdftoppm), "pdftoppm"),
            Rasterizer::Mutool(mutool) => (Command::new(mutool), "mutool"),
        };
        cmd.args(raster_args(raster, pdf, page, &tmp));
        run(cmd, self.timeout, name)?;
        // pdftoppm adds the extension to the prefix it was given.
        let made = match raster {
            Rasterizer::Poppler { .. } => tmp.with_extension("tmp.png"),
            Rasterizer::Mutool(_) => tmp,
        };
        fs::rename(&made, png).map_err(|e| io::Error::other(format!("{name}: {e}")))
    }

    fn quick_look(&self, qlmanage: &Path, path: &Path, dir: &Path, png: &Path) -> io::Result<()> {
        let out = fresh_dir(dir, "quicklook-out")?;
        let mut cmd = Command::new(qlmanage);
        cmd.args(["-t", "-s", &MAX_PREVIEW_EDGE.to_string(), "-o"])
            .arg(&out)
            .arg(path);
        run(cmd, self.timeout, "Quick Look")?;
        let made = first_with_extension(&out, "png")
            .ok_or_else(|| io::Error::other("Quick Look made no thumbnail"))?;
        fs::rename(made, png)?;
        let _ = fs::remove_dir_all(&out);
        Ok(())
    }
}

/// Longest edge a page is drawn at for a zoomed preview (#227): only the
/// zoomed part is drawn, so this bounds the zoom, not the memory.
pub const FINER_EDGE_MAX: u32 = 32_768;

/// The part `crop` of page `page` (0-based) of the document `path` drawn
/// again with poppler, about `size` pixels large, for a zoomed preview
/// (#227). `crop` is in pixels of the page as the preview drew it
/// (`base`, its longest edge [`MAX_PREVIEW_EDGE`]). Only the crop is
/// drawn (`pdftoppm -x -y -W -H`). None without poppler (MuPDF draws whole
/// pages only, Quick Look a thumbnail), before an Office file has been
/// converted, when drawing fails, or once `cancelled` turns true (pdftoppm
/// is stopped then). Slow: call it off the UI thread.
#[expect(
    clippy::too_many_arguments,
    reason = "what to draw, where, and when to stop"
)]
pub fn draw_finer(
    path: &Path,
    page: usize,
    cache: &Path,
    tools: &Tools,
    base: (u32, u32),
    crop: crate::zoom::Crop,
    size: (u32, u32),
    cancelled: &dyn Fn() -> bool,
) -> Option<DynamicImage> {
    let (office, pdftoppm) = poppler_pages(path, tools)?;
    let pdf = match office {
        Some(_) => {
            let meta = fs::metadata(path).ok()?;
            let dir = cache.join(cache_key(path, meta.modified().ok(), meta.len()));
            Some(dir.join("document.pdf")).filter(|p| p.exists())?
        }
        None => path.to_path_buf(),
    };
    let args = finer_args(&pdf, page, base, crop, size)?;
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let prefix = cache.join(format!("finer-{n}"));
    let mut cmd = Command::new(pdftoppm);
    cmd.args(args).arg(&prefix);
    let made = prefix.with_extension("png");
    let drawn =
        run_with(cmd, CONVERT_TIMEOUT, "pdftoppm", cancelled, None).and_then(|_| decode(&made));
    let _ = fs::remove_file(&made);
    drawn.ok()
}

/// Whether [`draw_finer`] can draw pages of `path`: a document whose pages
/// poppler draws.
pub fn draws_finer(path: &Path, tools: &Tools) -> bool {
    poppler_pages(path, tools).is_some()
}

/// The LibreOffice conversion (for an Office file) and the pdftoppm that
/// draw the pages of `path`, when poppler draws them.
fn poppler_pages(path: &Path, tools: &Tools) -> Option<(Option<PathBuf>, PathBuf)> {
    match choose_backend(kind(path)?, tools)? {
        Backend::Pages {
            office,
            raster: Rasterizer::Poppler { pdftoppm, .. },
        } => Some((office, pdftoppm)),
        _ => None,
    }
}

/// pdftoppm's arguments (all but the output prefix) to draw `crop` of a
/// page drawn at `base` pixels so that it comes out about `size` pixels
/// large. None when it would not be any finer.
pub fn finer_args(
    pdf: &Path,
    page: usize,
    base: (u32, u32),
    crop: crate::zoom::Crop,
    size: (u32, u32),
) -> Option<Vec<OsString>> {
    let long = base.0.max(base.1);
    if long == 0 || crop.w == 0 || crop.h == 0 {
        return None;
    }
    // Times the base drawing, in thousandths, so that the crop gets the
    // pixels asked for, bounded by the longest edge.
    let want = (u64::from(size.0) * 1000 / u64::from(crop.w))
        .max(u64::from(size.1) * 1000 / u64::from(crop.h));
    let most = u64::from(FINER_EDGE_MAX) * 1000 / u64::from(long);
    let k = want.min(most);
    if k <= 1000 {
        return None;
    }
    let at = |v: u32| (u64::from(v) * k / 1000).to_string();
    let n = (page + 1).to_string();
    let args: Vec<OsString> = vec![
        "-f".into(),
        n.as_str().into(),
        "-l".into(),
        n.as_str().into(),
        "-png".into(),
        "-scale-to".into(),
        at(long).into(),
        "-x".into(),
        at(crop.x).into(),
        "-y".into(),
        at(crop.y).into(),
        "-W".into(),
        at(crop.w).into(),
        "-H".into(),
        at(crop.h).into(),
        "-singlefile".into(),
        "--".into(),
        pdf.into(),
    ];
    Some(args)
}

/// Arguments of the LibreOffice conversion of `input` into `out_dir`.
pub fn soffice_args(profile: &Path, out_dir: &Path, input: &Path) -> Vec<OsString> {
    let mut env = OsString::from("-env:UserInstallation=");
    env.push(file_url(profile));
    vec![
        env,
        "--headless".into(),
        "--norestore".into(),
        "--nolockcheck".into(),
        "--convert-to".into(),
        "pdf".into(),
        "--outdir".into(),
        out_dir.into(),
        input.into(),
    ]
}

/// Arguments to render page `page` (0-based) of `pdf` into `out`
/// (pdftoppm: the output prefix; mutool: the file).
pub fn raster_args(raster: &Rasterizer, pdf: &Path, page: usize, out: &Path) -> Vec<OsString> {
    let n = (page + 1).to_string();
    let edge = MAX_PREVIEW_EDGE.to_string();
    match raster {
        Rasterizer::Poppler { .. } => vec![
            "-f".into(),
            n.as_str().into(),
            "-l".into(),
            n.as_str().into(),
            "-png".into(),
            "-scale-to".into(),
            edge.into(),
            "-singlefile".into(),
            pdf.into(),
            out.into(),
        ],
        Rasterizer::Mutool(_) => vec![
            "draw".into(),
            "-o".into(),
            out.into(),
            "-F".into(),
            "png".into(),
            "-w".into(),
            edge.as_str().into(),
            "-h".into(),
            edge.as_str().into(),
            pdf.into(),
            n.into(),
        ],
    }
}

/// `file://` URL of an absolute path, percent-encoding everything but
/// unreserved characters and `/`.
pub fn file_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for &b in path.as_os_str().as_encoded_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            url.push(b as char);
        } else {
            url.push_str(&format!("%{b:02X}"));
        }
    }
    url
}

/// The page count in `pdfinfo` / `mutool info` output (`Pages: 12`).
pub fn parse_page_count(text: &str) -> Option<usize> {
    text.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("Pages:")?;
        rest.trim().parse().ok().filter(|&n| n > 0)
    })
}

fn decode(png: &Path) -> io::Result<DynamicImage> {
    image::open(png).map_err(io::Error::other)
}

/// An empty directory `dir/name` (removing what an earlier, interrupted
/// run left).
pub(crate) fn fresh_dir(dir: &Path, name: &str) -> io::Result<PathBuf> {
    let out = dir.join(name);
    let _ = fs::remove_dir_all(&out);
    fs::create_dir(&out)?;
    Ok(out)
}

fn first_with_extension(dir: &Path, ext: &str) -> Option<PathBuf> {
    fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| {
            p.extension()
                .and_then(OsStr::to_str)
                .is_some_and(|e| e.eq_ignore_ascii_case(ext))
        })
}

/// Run `cmd` (no stdin) for at most `timeout`; its stdout on success.
/// On failure the error names `what` and gives the first line of stderr.
fn run(cmd: Command, timeout: Duration, what: &str) -> io::Result<Vec<u8>> {
    run_with(cmd, timeout, what, &|| false, None)
}

/// [`run`] that also stops when `cancelled` turns true (checked every
/// 20 ms; the error is then [`io::ErrorKind::Interrupted`]). With
/// `group`, the command runs in a process group of its own, and the
/// whole group is killed when it is stopped and after it ends, so that
/// helpers it started (a browser's renderer and GPU processes) never
/// outlive it; it is registered as working in that folder meanwhile, so
/// that kura ending kills it too ([`crate::cleanup`]).
pub(crate) fn run_with(
    mut cmd: Command,
    timeout: Duration,
    what: &str,
    cancelled: &dyn Fn() -> bool,
    group: Option<&Path>,
) -> io::Result<Vec<u8>> {
    if cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            format!("{what}: cancelled"),
        ));
    }
    #[cfg(unix)]
    if group.is_some() {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| io::Error::new(e.kind(), format!("{what}: {e}")))?;
    // Read both pipes on threads so a chatty command never blocks on a
    // full pipe while this one waits for it.
    let reader = |pipe: Option<Box<dyn Read + Send>>| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            let _ = tx.send(buf);
        });
        rx
    };
    let pgid = i32::try_from(child.id()).unwrap_or(0);
    let _registered = match group {
        Some(dir) if cfg!(unix) => {
            let entry = crate::cleanup::register(pgid, dir);
            if entry.is_none() {
                // kura is ending: killed already.
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    format!("{what}: cancelled"),
                ));
            }
            entry
        }
        _ => None,
    };
    let stdout = reader(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = reader(child.stderr.take().map(|p| Box::new(p) as _));
    let waited = wait_for(&mut child, timeout, cancelled);
    let kill_group = || {
        if group.is_some() {
            crate::cleanup::kill_group(pgid);
        }
    };
    let stopped = match waited {
        Ok(Wait::Exited(status)) => {
            kill_group();
            Ok(status)
        }
        other => {
            kill_group();
            let _ = child.kill();
            let _ = child.wait();
            Err(match other {
                Ok(Wait::Cancelled) => {
                    io::Error::new(io::ErrorKind::Interrupted, format!("{what}: cancelled"))
                }
                Err(e) => e,
                _ => io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{what} took longer than {}s", timeout.as_secs()),
                ),
            })
        }
    };
    // A helper that left the group may still hold a pipe: do not wait for
    // it for long.
    let collect = |rx: std::sync::mpsc::Receiver<Vec<u8>>| {
        rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default()
    };
    let status = stopped?;
    let out = collect(stdout);
    let err = collect(stderr);
    if !status.success() {
        let msg = String::from_utf8_lossy(&err);
        let first = msg.lines().find(|l| !l.trim().is_empty());
        return Err(io::Error::other(match first {
            Some(line) => format!("{what}: {}", line.trim()),
            None => format!("{what} failed ({status})"),
        }));
    }
    Ok(out)
}

enum Wait {
    Exited(ExitStatus),
    TimedOut,
    Cancelled,
}

fn wait_for(
    child: &mut std::process::Child,
    timeout: Duration,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<Wait> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Wait::Exited(status));
        }
        if cancelled() {
            return Ok(Wait::Cancelled);
        }
        if Instant::now() >= deadline {
            return Ok(Wait::TimedOut);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A minimal PDF with `pages` empty pages (valid cross-reference table).
    pub(crate) fn tiny_pdf(pages: usize) -> Vec<u8> {
        let mut objs = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            format!(
                "<< /Type /Pages /Kids [{}] /Count {pages} >>",
                (0..pages)
                    .map(|i| format!("{} 0 R", i + 3))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
        ];
        for _ in 0..pages {
            objs.push("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] >>".to_string());
        }
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes(),
        );
        for off in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objs.len() + 1
            )
            .as_bytes(),
        );
        out
    }

    fn p(s: &str) -> Option<PathBuf> {
        Some(PathBuf::from(s))
    }

    #[test]
    fn detects_document_kinds() {
        for name in ["a.pdf", "A.PDF", "x/y.Pdf"] {
            assert_eq!(kind(Path::new(name)), Some(DocKind::Pdf), "{name}");
        }
        for name in [
            "a.pptx",
            "a.ppt",
            "a.docx",
            "a.doc",
            "a.xlsx",
            "a.xls",
            "a.odp",
            "a.odt",
            "a.ods",
            "a.key",
            "a.pages",
            "a.numbers",
            "S.PPTX",
            "a.b.docm",
        ] {
            assert_eq!(kind(Path::new(name)), Some(DocKind::Office), "{name}");
        }
        // RTF is text: it stays in the text viewer.
        for name in [
            "a.txt",
            "a.rtf",
            "a.png",
            "pdf",
            ".pdf",
            "a.pdf.txt",
            "a.docx~",
            "Makefile",
        ] {
            assert_eq!(kind(Path::new(name)), None, "{name}");
        }
    }

    fn poppler() -> Rasterizer {
        Rasterizer::Poppler {
            pdftoppm: PathBuf::from("/b/pdftoppm"),
            pdfinfo: PathBuf::from("/b/pdfinfo"),
        }
    }

    #[test]
    fn backend_choice_follows_the_installed_commands() {
        let none = Tools::default();
        let poppler_only = Tools {
            pdftoppm: p("/b/pdftoppm"),
            pdfinfo: p("/b/pdfinfo"),
            ..none.clone()
        };
        let ql = Tools {
            qlmanage: p("/usr/bin/qlmanage"),
            ..none.clone()
        };
        let all = Tools {
            soffice: p("/b/soffice"),
            mutool: p("/b/mutool"),
            qlmanage: p("/usr/bin/qlmanage"),
            ..poppler_only.clone()
        };
        let quick_look = Some(Backend::QuickLook(PathBuf::from("/usr/bin/qlmanage")));

        assert_eq!(choose_backend(DocKind::Pdf, &none), None);
        assert_eq!(choose_backend(DocKind::Office, &none), None);
        assert_eq!(
            choose_backend(DocKind::Pdf, &poppler_only),
            Some(Backend::Pages {
                office: None,
                raster: poppler()
            })
        );
        // Office files need LibreOffice as well.
        assert_eq!(choose_backend(DocKind::Office, &poppler_only), None);
        assert_eq!(choose_backend(DocKind::Pdf, &ql), quick_look);
        assert_eq!(choose_backend(DocKind::Office, &ql), quick_look);
        // Poppler wins over MuPDF and Quick Look.
        assert_eq!(
            choose_backend(DocKind::Office, &all),
            Some(Backend::Pages {
                office: p("/b/soffice"),
                raster: poppler()
            })
        );
        // pdftoppm without pdfinfo cannot count pages: MuPDF instead.
        let mutool = Tools {
            pdfinfo: None,
            ..all.clone()
        };
        assert_eq!(
            choose_backend(DocKind::Pdf, &mutool),
            Some(Backend::Pages {
                office: None,
                raster: Rasterizer::Mutool(PathBuf::from("/b/mutool"))
            })
        );
        // LibreOffice without a PDF renderer: Quick Look if there is one.
        let soffice_ql = Tools {
            soffice: p("/b/soffice"),
            ..ql.clone()
        };
        assert_eq!(choose_backend(DocKind::Office, &soffice_ql), quick_look);
        let soffice_only = Tools {
            soffice: p("/b/soffice"),
            ..none.clone()
        };
        assert_eq!(choose_backend(DocKind::Office, &soffice_only), None);
    }

    #[test]
    fn hints_name_what_is_missing() {
        let none = Tools::default();
        assert!(missing_hint(DocKind::Pdf, &none).contains("brew install poppler"));
        assert!(missing_hint(DocKind::Pdf, &none).contains("apt install poppler-utils"));
        let both = missing_hint(DocKind::Office, &none);
        assert!(
            both.contains("LibreOffice") && both.contains("poppler"),
            "{both}"
        );
        let soffice = Tools {
            soffice: p("/b/soffice"),
            ..none.clone()
        };
        let hint = missing_hint(DocKind::Office, &soffice);
        assert!(
            !hint.contains("LibreOffice") && hint.contains("poppler"),
            "{hint}"
        );
        let mutool = Tools {
            mutool: p("/b/mutool"),
            ..none
        };
        let hint = missing_hint(DocKind::Office, &mutool);
        assert!(
            hint.contains("LibreOffice") && !hint.contains("poppler"),
            "{hint}"
        );
    }

    #[test]
    fn cache_key_changes_with_the_path_time_and_size() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let a = Path::new("/d/a.pdf");
        let key = cache_key(a, Some(t), 10);
        assert_eq!(key, cache_key(a, Some(t), 10));
        assert_eq!(key.len(), 16);
        assert_ne!(key, cache_key(Path::new("/d/b.pdf"), Some(t), 10));
        assert_ne!(key, cache_key(a, Some(t + Duration::from_secs(1)), 10));
        assert_ne!(key, cache_key(a, Some(t), 11));
        assert_ne!(key, cache_key(a, None, 10));
    }

    #[test]
    fn page_steps_stay_in_range() {
        assert_eq!(step_page(0, 12, 1, true), (1, 1));
        assert_eq!(step_page(1, 12, 1, false), (0, 1));
        assert_eq!(step_page(0, 12, 5, true), (5, 5));
        assert_eq!(step_page(10, 12, 5, true), (11, 1));
        assert_eq!(step_page(11, 12, 1, true), (11, 0));
        assert_eq!(step_page(0, 12, 1, false), (0, 0));
        assert_eq!(step_page(3, 12, usize::MAX, false), (0, 3));
        assert_eq!(step_page(3, 12, usize::MAX, true), (11, 8));
        assert_eq!(step_page(0, 1, 1, true), (0, 0));
        // A page past the end (the file shrank) counts from the last one.
        assert_eq!(step_page(20, 12, 1, false), (10, 1));
        assert_eq!(step_page(0, 0, 1, true), (0, 0));
    }

    #[test]
    fn finds_programs_on_path_then_in_extra_places() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let tool = b.join("tool");
        write_script(&tool, "exit 0");
        let path = std::env::join_paths([&a, &b]).unwrap();
        assert_eq!(find_program("tool", Some(&path), &[]), Some(tool.clone()));
        assert_eq!(find_program("none", Some(&path), &[]), None);
        assert_eq!(
            find_program("none", Some(&path), std::slice::from_ref(&tool)),
            Some(tool.clone())
        );
        assert_eq!(find_program("tool", None, &[]), None);
        // A directory or a non-executable file with the name is skipped.
        fs::create_dir_all(a.join("tool")).unwrap();
        assert_eq!(find_program("tool", Some(&path), &[]), Some(tool));
        #[cfg(unix)]
        {
            fs::write(b.join("plain"), "").unwrap();
            assert_eq!(find_program("plain", Some(&path), &[]), None);
        }
    }

    #[test]
    fn libreoffice_gets_its_own_profile_and_paths_as_arguments() {
        let args = soffice_args(
            Path::new("/tmp/kura x/profile"),
            Path::new("/tmp/out"),
            Path::new("/d/my slides.pptx"),
        );
        assert_eq!(
            args,
            [
                "-env:UserInstallation=file:///tmp/kura%20x/profile",
                "--headless",
                "--norestore",
                "--nolockcheck",
                "--convert-to",
                "pdf",
                "--outdir",
                "/tmp/out",
                "/d/my slides.pptx",
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn file_urls_are_percent_encoded() {
        assert_eq!(file_url(Path::new("/a/b-c_d.e~")), "file:///a/b-c_d.e~");
        assert_eq!(file_url(Path::new("/a b/%#?")), "file:///a%20b/%25%23%3F");
        assert_eq!(file_url(Path::new("/資料")), "file:///%E8%B3%87%E6%96%99");
    }

    #[test]
    fn raster_commands_render_one_page() {
        let args = raster_args(&poppler(), Path::new("/d/a.pdf"), 2, Path::new("/c/p"));
        assert_eq!(
            args,
            [
                "-f",
                "3",
                "-l",
                "3",
                "-png",
                "-scale-to",
                "2048",
                "-singlefile",
                "/d/a.pdf",
                "/c/p"
            ]
            .map(OsString::from)
        );
        let mutool = Rasterizer::Mutool(PathBuf::from("/b/mutool"));
        let args = raster_args(&mutool, Path::new("/d/a.pdf"), 0, Path::new("/c/p.png"));
        assert_eq!(
            args,
            ["draw", "-o", "/c/p.png", "-F", "png", "-w", "2048", "-h", "2048", "/d/a.pdf", "1"]
                .map(OsString::from)
        );
    }

    /// Not wanted any more (another page, another zoom): pdftoppm is
    /// stopped, not waited for.
    #[cfg(unix)]
    #[test]
    fn finer_drawing_stops_when_not_wanted() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let slow = dir.path().join("pdftoppm");
        write_script(&slow, "sleep 30");
        let tools = Tools {
            pdftoppm: Some(slow.clone()),
            pdfinfo: Some(slow),
            ..Default::default()
        };
        let pdf = dir.path().join("a.pdf");
        fs::write(&pdf, b"%PDF").unwrap();
        let crop = crate::zoom::Crop {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            flag.store(true, Ordering::Relaxed);
        });
        let started = std::time::Instant::now();
        let cancelled = || stop.load(Ordering::Relaxed);
        let drawn = draw_finer(
            &pdf,
            0,
            dir.path(),
            &tools,
            (2048, 2048),
            crop,
            (400, 400),
            &cancelled,
        );
        assert!(drawn.is_none());
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "waited for pdftoppm"
        );
    }

    #[test]
    fn finer_drawing_draws_only_the_crop_at_the_size_asked() {
        use crate::zoom::Crop;
        let crop = Crop {
            x: 512,
            y: 256,
            w: 256,
            h: 128,
        };
        // 3 times finer: the page at 6144 and the crop at 3 times.
        let args = finer_args(Path::new("/d/a.pdf"), 0, (2048, 1024), crop, (768, 384)).unwrap();
        assert_eq!(
            args,
            [
                "-f",
                "1",
                "-l",
                "1",
                "-png",
                "-scale-to",
                "6144",
                "-x",
                "1536",
                "-y",
                "768",
                "-W",
                "768",
                "-H",
                "384",
                "-singlefile",
                "--",
                "/d/a.pdf"
            ]
            .map(OsString::from)
        );
        // No finer than drawn already: nothing to draw.
        assert!(finer_args(Path::new("/d/a.pdf"), 0, (2048, 1024), crop, (256, 128)).is_none());
        assert!(finer_args(Path::new("/d/a.pdf"), 0, (0, 0), crop, (768, 384)).is_none());
        // Never larger than the longest edge allows.
        let tiny = Crop {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
        };
        let args = finer_args(Path::new("/d/a.pdf"), 0, (2048, 1024), tiny, (u32::MAX, 1)).unwrap();
        let edge: u32 = args[6].to_str().unwrap().parse().unwrap();
        assert_eq!(edge, FINER_EDGE_MAX);
    }

    #[test]
    fn parses_page_counts() {
        let pdfinfo = "Title:          x\nPages:          12\nEncrypted:      no\n";
        assert_eq!(parse_page_count(pdfinfo), Some(12));
        assert_eq!(parse_page_count("Pages: 3\n"), Some(3));
        assert_eq!(parse_page_count("Pages: 0\n"), None);
        assert_eq!(parse_page_count("Title: Pages: 4\n"), None);
        assert_eq!(parse_page_count(""), None);
    }

    /// Writes an executable `#!/bin/sh` script running `body`.
    ///
    /// The text goes to a side file and `cp` makes the script, so the
    /// tests never hold the script open for writing themselves: a child
    /// forked meanwhile by another test's thread would keep that
    /// descriptor until it execs, and running the script then fails with
    /// "Text file busy" on Linux (#168). Renaming would not help (the
    /// file stays the same).
    pub(crate) fn write_script(path: &Path, body: &str) {
        let text = format!("#!/bin/sh\n{body}\n");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut side = path.as_os_str().to_owned();
            side.push(".text");
            let side = PathBuf::from(side);
            fs::write(&side, text).unwrap();
            let copied = std::process::Command::new("cp")
                .arg(&side)
                .arg(path)
                .status()
                .unwrap();
            assert!(copied.success(), "cp {} failed", side.display());
            fs::remove_file(&side).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(not(unix))]
        fs::write(path, text).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_command_that_takes_too_long_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let slow = dir.path().join("slow");
        write_script(&slow, "sleep 10");
        let start = Instant::now();
        let err = run(Command::new(&slow), Duration::from_millis(200), "slow").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::TimedOut);
        assert!(err.to_string().contains("slow took longer"), "{err}");
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_command_reports_its_first_error_line() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad");
        write_script(&bad, "echo >&2\necho 'Syntax Error: broken' >&2\nexit 1");
        let err = run(Command::new(&bad), CONVERT_TIMEOUT, "pdfinfo").unwrap_err();
        assert_eq!(err.to_string(), "pdfinfo: Syntax Error: broken");
        let missing = run(
            Command::new(dir.path().join("missing")),
            CONVERT_TIMEOUT,
            "x",
        );
        assert!(missing.unwrap_err().to_string().starts_with("x: "));
    }

    /// A stand-in for `soffice`: checks the arguments kura passes, then
    /// copies `pdf` into the `--outdir` (as LibreOffice would) and counts
    /// its runs in `runs`.
    #[cfg(unix)]
    pub(crate) fn fake_soffice(dir: &Path, pdf: &Path) -> PathBuf {
        let script = dir.join("soffice");
        let runs = dir.join("runs");
        write_script(
            &script,
            &format!(
                r#"case "$1" in -env:UserInstallation=file://*) ;; *) echo "no profile: $1" >&2; exit 2;; esac
out=""; prev=""; last=""
for a in "$@"; do
  if [ "$prev" = "--outdir" ]; then out="$a"; fi
  prev="$a"; last="$a"
done
[ -f "$last" ] || {{ echo "no input: $last" >&2; exit 3; }}
name=$(basename "$last"); name="${{name%.*}}"
cp '{pdf}' "$out/$name.pdf"
echo run >> '{runs}'"#,
                pdf = pdf.display(),
                runs = runs.display()
            ),
        );
        script
    }

    fn poppler_tools() -> Option<Rasterizer> {
        let tools = Tools::detect();
        match rasterizer(&tools)? {
            r @ Rasterizer::Poppler { .. } => Some(r),
            Rasterizer::Mutool(_) => None,
        }
    }

    /// Needs poppler (`pdftoppm`, `pdfinfo`); skipped without it.
    #[test]
    fn renders_pdf_pages_with_poppler_and_reuses_them() {
        let Some(raster) = poppler_tools() else {
            eprintln!("skipped: pdftoppm / pdfinfo not found");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let pdf = dir.path().join("two pages.pdf");
        fs::write(&pdf, tiny_pdf(2)).unwrap();
        let backend = Backend::Pages {
            office: None,
            raster,
        };
        let conv = Converter {
            backend: &backend,
            cache: &cache,
            timeout: CONVERT_TIMEOUT,
        };
        let first = conv.render(&pdf, 0).unwrap();
        assert_eq!(first.pages, 2);
        assert!(!first.first_page_only);
        assert_eq!(first.image.width().max(first.image.height()), 2048);
        let second = conv.render(&pdf, 1).unwrap();
        assert_eq!(second.pages, 2);
        assert!(conv
            .render(&pdf, 2)
            .unwrap_err()
            .to_string()
            .contains("No page 3"));
        let key = fs::read_dir(&cache)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert!(key.join("page-1.png").exists() && key.join("page-2.png").exists());
        // Rendered again from the cache: the PNG is not written again.
        let before = fs::metadata(key.join("page-1.png"))
            .unwrap()
            .modified()
            .unwrap();
        conv.render(&pdf, 0).unwrap();
        let after = fs::metadata(key.join("page-1.png"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(before, after);
    }

    /// LibreOffice is played by [`fake_soffice`]; needs poppler.
    #[cfg(unix)]
    #[test]
    fn office_files_are_converted_once_with_libreoffice() {
        let Some(raster) = poppler_tools() else {
            eprintln!("skipped: pdftoppm / pdfinfo not found");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let fixture = dir.path().join("fixture.pdf");
        fs::write(&fixture, tiny_pdf(3)).unwrap();
        let soffice = fake_soffice(dir.path(), &fixture);
        let pptx = dir.path().join("my slides.pptx");
        fs::write(&pptx, b"not really a pptx").unwrap();
        let backend = Backend::Pages {
            office: Some(soffice),
            raster,
        };
        let conv = Converter {
            backend: &backend,
            cache: &cache,
            timeout: CONVERT_TIMEOUT,
        };
        assert_eq!(conv.render(&pptx, 0).unwrap().pages, 3);
        assert_eq!(conv.render(&pptx, 2).unwrap().pages, 3);
        let runs = fs::read_to_string(dir.path().join("runs")).unwrap();
        assert_eq!(runs.lines().count(), 1, "converted once");
        // A changed file is converted again.
        let later = SystemTime::now() + Duration::from_secs(5);
        fs::File::options()
            .write(true)
            .open(&pptx)
            .unwrap()
            .set_modified(later)
            .unwrap();
        conv.render(&pptx, 0).unwrap();
        let runs = fs::read_to_string(dir.path().join("runs")).unwrap();
        assert_eq!(runs.lines().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_conversion_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let soffice = dir.path().join("soffice");
        write_script(
            &soffice,
            "echo 'Error: source file could not be loaded' >&2; exit 1",
        );
        let doc = dir.path().join("a.docx");
        fs::write(&doc, b"x").unwrap();
        let backend = Backend::Pages {
            office: Some(soffice),
            raster: poppler(),
        };
        let conv = Converter {
            backend: &backend,
            cache: &cache,
            timeout: CONVERT_TIMEOUT,
        };
        let err = conv.render(&doc, 0).unwrap_err().to_string();
        assert_eq!(err, "LibreOffice: Error: source file could not be loaded");
        // Without the session cache (kura exiting) nothing is created.
        let gone = Converter {
            cache: &dir.path().join("removed"),
            ..conv
        };
        assert!(gone.render(&doc, 0).is_err());
        assert!(!dir.path().join("removed").exists());
    }

    /// Needs macOS Quick Look; writes only into a temporary directory
    /// (`-t` makes a thumbnail, no window).
    #[cfg(target_os = "macos")]
    #[test]
    fn quick_look_makes_a_first_page_thumbnail() {
        let Some(ql) = find_program("qlmanage", Some(OsStr::new("/usr/bin")), &[]) else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        fs::create_dir(&cache).unwrap();
        let pdf = dir.path().join("a.pdf");
        fs::write(&pdf, tiny_pdf(2)).unwrap();
        let backend = Backend::QuickLook(ql);
        let conv = Converter {
            backend: &backend,
            cache: &cache,
            timeout: CONVERT_TIMEOUT,
        };
        let r = conv.render(&pdf, 0).unwrap();
        assert!(r.first_page_only);
        assert_eq!(r.pages, 1);
    }
}
