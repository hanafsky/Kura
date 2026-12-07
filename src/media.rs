//! Image / video preview support: decoding, ffmpeg/ffprobe helpers, and
//! opening files in the OS default application.

use std::{
    ffi::OsString,
    fs, io,
    path::Path,
    process::{Command, Stdio},
};

use crate::i18n::{tf, Tr};
use image::{metadata::Orientation, DynamicImage, ImageDecoder, ImageReader};

use crate::document;

/// Longest edge (in pixels) kept in memory for previews.
pub const MAX_PREVIEW_EDGE: u32 = 2048;

/// A decoded image / video preview, before it is encoded for the terminal.
pub struct Loaded {
    pub title: String,
    /// Decoded image, at most [`MAX_PREVIEW_EDGE`] on its longest edge
    /// (None if no image could be produced).
    pub image: Option<DynamicImage>,
    /// Text lines shown below the image (metadata or error messages).
    pub info: Vec<String>,
    /// Number of pages of a document (PDF, Office); None for images and
    /// videos, or when the document could not be read.
    pub pages: Option<usize>,
}

fn ext_lower(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase)
}

pub fn is_image(path: &Path) -> bool {
    matches!(
        ext_lower(path).as_deref(),
        Some(
            "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "bmp"
                | "tiff"
                | "tif"
                | "webp"
                | "heic"
                | "heif"
                | "avif"
        )
    )
}

/// A document that a text editor cannot edit (Office, iWork,
/// OpenDocument, PDF), by extension (case-insensitive). `e` opens these
/// with the default application, like `o`, instead of `$EDITOR`.
pub fn opens_in_default_app(path: &Path) -> bool {
    matches!(
        ext_lower(path).as_deref(),
        Some(
            "pptx"
                | "ppt"
                | "pptm"
                | "docx"
                | "doc"
                | "docm"
                | "xlsx"
                | "xls"
                | "xlsm"
                | "odp"
                | "odt"
                | "ods"
                | "key"
                | "pages"
                | "numbers"
                | "pdf"
        )
    )
}

/// An image or a video (by extension).
pub fn is_media(path: &Path) -> bool {
    is_image(path) || is_video(path)
}

/// An image, a video, a document this machine has the commands to
/// preview (see [`document::backend_for`]), or an HTML file it draws
/// with a browser ([`crate::html::previewable`]).
pub fn is_previewable(path: &Path) -> bool {
    is_media(path) || document::backend_for(path).is_some() || crate::html::previewable(path)
}

/// Worth loading before it is shown: everything but Office documents,
/// which start LibreOffice (seconds of CPU), and HTML files, which start
/// a browser, for a file that may never be looked at.
pub fn prefetchable(path: &Path) -> bool {
    document::kind(path) != Some(document::DocKind::Office) && !crate::html::is_html(path)
}

pub fn is_video(path: &Path) -> bool {
    matches!(
        ext_lower(path).as_deref(),
        Some(
            "mp4"
                | "m4v"
                | "mov"
                | "mkv"
                | "webm"
                | "avi"
                | "wmv"
                | "flv"
                | "mts"
                | "m2ts"
                | "3gp"
                | "mpg"
                | "mpeg"
        )
    )
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1024.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

fn shrink(img: DynamicImage) -> DynamicImage {
    if img.width() > MAX_PREVIEW_EDGE || img.height() > MAX_PREVIEW_EDGE {
        img.thumbnail(MAX_PREVIEW_EDGE, MAX_PREVIEW_EDGE)
    } else {
        img
    }
}

/// Extract a single frame with ffmpeg (works for videos and formats the
/// `image` crate can't decode, e.g. HEIC).
fn ffmpeg_frame(path: &Path, seek_secs: Option<f64>) -> io::Result<DynamicImage> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-nostdin"]);
    if let Some(t) = seek_secs {
        cmd.args(["-ss", &format!("{t:.3}")]);
    }
    let out = cmd
        .arg("-i")
        .arg(path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            &format!("scale='min({MAX_PREVIEW_EDGE},iw)':-2"),
            "-f",
            "image2pipe",
            "-c:v",
            "png",
            "-",
        ])
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()?;
    if !out.status.success() || out.stdout.is_empty() {
        let msg = String::from_utf8_lossy(&out.stderr);
        let first = msg.lines().next().unwrap_or("ffmpeg failed").to_string();
        return Err(io::Error::other(first));
    }
    image::load_from_memory(&out.stdout).map_err(io::Error::other)
}

/// Decode `path` with the `image` crate, turned upright as its EXIF
/// Orientation says (a phone photo taken sideways is stored sideways).
fn decode_native(path: &Path) -> io::Result<DynamicImage> {
    decode_within(path, image::Limits::default())
}

/// [`decode_native`] within `limits`.
fn decode_within(path: &Path, mut limits: image::Limits) -> io::Result<DynamicImage> {
    let mut decoder = ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder()
        .map_err(io::Error::other)?;
    // As `ImageReader::decode` does: an image too large for the limits
    // fails here (and goes to ffmpeg, which shrinks it) instead of being
    // decoded whole.
    limits
        .reserve(decoder.total_bytes())
        .map_err(io::Error::other)?;
    decoder.set_limits(limits).map_err(io::Error::other)?;
    // An unreadable orientation is no reason not to show the image.
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(io::Error::other)?;
    img.apply_orientation(orientation);
    Ok(img)
}

#[expect(
    clippy::map_err_ignore,
    reason = "ffmpeg is only a fallback: the error to show is the native decoder's"
)]
fn decode_image(path: &Path) -> io::Result<DynamicImage> {
    match decode_native(path) {
        Ok(img) => Ok(img),
        // Fall back to ffmpeg for formats like HEIC/AVIF. ffmpeg turns
        // the frame upright itself (EXIF, HEIF `irot` / `imir`).
        Err(e) => ffmpeg_frame(path, None).map_err(|_| e),
    }
}

/// Most bytes decoding an image again for a zoomed preview may take
/// (#227): a 60-megapixel photo in RGBA. A larger one is cut out of the
/// preview image instead.
const FINER_ALLOC: u64 = 256 << 20;

/// Whether the image file `path` has more pixels than its preview image
/// of `base` pixels (on the longest edge, whatever the orientation), read
/// from its header only. False when the header cannot be read (HEIC and
/// the other formats ffmpeg decodes).
pub fn has_more_pixels(path: &Path, base: (u32, u32)) -> bool {
    let Ok(reader) = ImageReader::open(path).and_then(ImageReader::with_guessed_format) else {
        return false;
    };
    reader
        .into_dimensions()
        .is_ok_and(|(w, h)| w.max(h) > base.0.max(base.1))
}

/// The part `crop` of the image `path`, cut out of the file at its full
/// size, for a zoomed preview (#227). `crop` is in pixels of the preview
/// image of `base` pixels (at most [`MAX_PREVIEW_EDGE`]) turned by
/// `turns`. None when the file has no more pixels than that, cannot be
/// decoded within [`FINER_ALLOC`], or `cancelled` turned true. Slow (the
/// whole file is decoded again): call it off the UI thread.
pub fn decode_finer(
    path: &Path,
    turns: u8,
    base: (u32, u32),
    crop: crate::zoom::Crop,
    cancelled: &dyn Fn() -> bool,
) -> Option<DynamicImage> {
    if cancelled() || base.0 == 0 || base.1 == 0 {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(FINER_ALLOC);
    let full = decode_within(path, limits).ok()?;
    if cancelled() {
        return None;
    }
    // Cut out before turning: only the crop is turned.
    let (fw, fh) = match turns % 2 {
        0 => (full.width(), full.height()),
        _ => (full.height(), full.width()),
    };
    if fw <= base.0 && fh <= base.1 {
        return None;
    }
    let to_full = |v: u32, total: u32, base: u32| {
        u32::try_from(u64::from(v) * u64::from(total) / u64::from(base))
            .unwrap_or(total)
            .min(total)
    };
    let x = to_full(crop.x, fw, base.0).min(fw - 1);
    let y = to_full(crop.y, fh, base.1).min(fh - 1);
    let w = to_full(crop.w, fw, base.0).clamp(1, fw - x);
    let h = to_full(crop.h, fh, base.1).clamp(1, fh - y);
    let (ux, uy, uw, uh) = unturned((x, y, w, h), (fw, fh), turns);
    Some(rotate(full.crop_imm(ux, uy, uw, uh), turns))
}

/// The rectangle `(x, y, w, h)` of an image of `size` pixels turned by
/// `turns` quarter turns clockwise, in the pixels of the image before it
/// was turned.
fn unturned(r: (u32, u32, u32, u32), size: (u32, u32), turns: u8) -> (u32, u32, u32, u32) {
    let (x, y, w, h) = r;
    let (tw, th) = size;
    match turns % 4 {
        // The turned image's x runs down the original's left edge.
        1 => (y, tw - (x + w), h, w),
        2 => (tw - (x + w), th - (y + h), w, h),
        3 => (th - (y + h), x, h, w),
        _ => r,
    }
}

/// Quarter turns clockwise (0–3) the preview is turned by (`r` / `R`).
pub fn rotate(img: DynamicImage, turns: u8) -> DynamicImage {
    match turns % 4 {
        1 => img.rotate90(),
        2 => img.rotate180(),
        3 => img.rotate270(),
        _ => img,
    }
}

/// Decode an image, a video thumbnail or page `page` (0-based) of a
/// document; None if `path` is none of them. Documents are converted
/// under `cache` (see [`crate::document`]). Slow (image decoding, ffmpeg,
/// document conversion): call it off the UI thread.
/// `denied`: files the AI guard denies, not shown to the browser drawing
/// an HTML file.
pub fn load(
    path: &Path,
    page: usize,
    cache: &Path,
    denied: &crate::html_serve::Denied,
) -> Option<Loaded> {
    load_with(path, page, cache, document::Tools::get(), &|| false, denied)
}

/// [`load`] with the document commands `tools` (tests pass stand-ins).
/// Drawing an HTML file stops when `cancelled` turns true: None then.
pub fn load_with(
    path: &Path,
    page: usize,
    cache: &Path,
    tools: &document::Tools,
    cancelled: &dyn Fn() -> bool,
    denied: &crate::html_serve::Denied,
) -> Option<Loaded> {
    if is_image(path) {
        Some(load_image(path))
    } else if is_video(path) {
        Some(load_video(path))
    } else if document::is_document(path) {
        Some(load_document(path, page, cache, tools))
    } else if crate::html::is_html(path) {
        load_html(path, page, cache, tools, cancelled, denied)
    } else {
        None
    }
}

fn load_html(
    path: &Path,
    page: usize,
    cache: &Path,
    tools: &document::Tools,
    cancelled: &dyn Fn() -> bool,
    denied: &crate::html_serve::Denied,
) -> Option<Loaded> {
    let title = file_name(path);
    let Some(renderer) = crate::html::renderer(tools) else {
        return Some(Loaded {
            title,
            image: None,
            info: vec![
                Tr::new("HTML is shown as text", "HTML はテキストで表示する")
                    .get()
                    .to_string(),
            ],
            pages: None,
        });
    };
    let size = crate::html::page_size();
    let drawer = crate::html::Drawer {
        renderer: &renderer,
        cache,
        size,
        timeout: crate::html::HTML_TIMEOUT,
        cancelled,
        denied: std::sync::Arc::clone(denied),
    };
    match drawer.render(path, page) {
        Ok(r) => {
            let mut info = vec![format!(
                "HTML  {}x{}  {}  {}",
                size.0,
                size.1,
                human_size(fs::metadata(path).map_or(0, |m| m.len())),
                Tr::new("(T: text)", "(T: テキスト)").get()
            )];
            if drawer.cut(path) {
                let n = r.pages;
                info.push(tf!(
                    "Only the first {n} screens of the page are drawn",
                    "ページの最初の {n} 画面だけを描いた"
                ));
            }
            Some(Loaded {
                title,
                image: Some(shrink(r.image)),
                info,
                pages: Some(r.pages),
            })
        }
        // Not wanted any more: nothing to show or keep.
        Err(e) if e.kind() == io::ErrorKind::Interrupted => None,
        Err(e) => Some(Loaded {
            title,
            image: None,
            info: vec![
                tf!("Cannot preview: {e}", "プレビューできない: {e}"),
                Tr::new("T: show it as text", "T: テキストで表示")
                    .get()
                    .to_string(),
            ],
            pages: None,
        }),
    }
}

fn load_document(path: &Path, page: usize, cache: &Path, tools: &document::Tools) -> Loaded {
    let size = fs::metadata(path).map_or(0, |m| m.len());
    let format = ext_lower(path).unwrap_or_default().to_uppercase();
    let title = file_name(path);
    let Some(kind) = document::kind(path) else {
        return Loaded {
            title,
            image: None,
            info: vec![],
            pages: None,
        };
    };
    let Some(backend) = document::choose_backend(kind, tools) else {
        return Loaded {
            title,
            image: None,
            info: vec![document::missing_hint(kind, tools)],
            pages: None,
        };
    };
    let converter = document::Converter {
        backend: &backend,
        cache,
        timeout: document::CONVERT_TIMEOUT,
    };
    match converter.render(path, page) {
        Ok(r) => {
            let mut line = format!("{format}  {}", human_size(size));
            if r.first_page_only {
                line.push_str(
                    Tr::new(
                        "  (Quick Look: first page only)",
                        "  (Quick Look: 最初のページのみ)",
                    )
                    .get(),
                );
            }
            Loaded {
                title,
                image: Some(shrink(r.image)),
                info: vec![line],
                pages: Some(r.pages),
            }
        }
        Err(e) => Loaded {
            title,
            image: None,
            info: vec![tf!("Cannot preview: {e}", "プレビューできない: {e}")],
            pages: None,
        },
    }
}

fn load_image(path: &Path) -> Loaded {
    let size = fs::metadata(path).map_or(0, |m| m.len());
    let format = ext_lower(path).unwrap_or_default().to_uppercase();
    match decode_image(path) {
        Ok(img) => {
            let info = vec![format!(
                "{}x{}  {}  {}",
                img.width(),
                img.height(),
                format,
                human_size(size)
            )];
            Loaded {
                title: file_name(path),
                image: Some(shrink(img)),
                info,
                pages: None,
            }
        }
        Err(e) => Loaded {
            title: file_name(path),
            image: None,
            info: vec![tf!("Cannot decode image: {e}", "画像を読めない: {e}")],
            pages: None,
        },
    }
}

/// Metadata gathered from ffprobe.
#[derive(Default)]
struct ProbeInfo {
    duration: Option<f64>,
    lines: Vec<String>,
}

fn kv(line: &str) -> Vec<(&str, &str)> {
    line.split('|').filter_map(|p| p.split_once('=')).collect()
}

fn get<'a>(pairs: &[(&'a str, &'a str)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| *v)
        .filter(|v| !v.is_empty() && *v != "N/A")
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a duration in seconds: `as` saturates"
)]
fn format_duration(secs: f64) -> String {
    let total = secs.round() as u64;
    format!(
        "{:02}:{:02}:{:02}",
        total / 3600,
        (total / 60) % 60,
        total % 60
    )
}

fn fps(rate: &str) -> Option<f64> {
    let (n, d) = rate.split_once('/')?;
    let (n, d): (f64, f64) = (n.parse().ok()?, d.parse().ok()?);
    (d > 0.0 && n > 0.0).then(|| n / d)
}

fn probe(path: &Path) -> io::Result<ProbeInfo> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration,format_long_name:stream=codec_type,codec_name,width,height,r_frame_rate,sample_rate,channels",
            "-of",
            "compact=p=0",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other("ffprobe failed"));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut info = ProbeInfo::default();
    let mut streams = Vec::new();
    let mut format_name = None;
    for line in text.lines() {
        let pairs = kv(line);
        match get(&pairs, "codec_type") {
            Some("video") => {
                let mut s = tf!(
                    "Video: {}",
                    "映像: {}",
                    get(&pairs, "codec_name").unwrap_or("?")
                );
                if let (Some(w), Some(h)) = (get(&pairs, "width"), get(&pairs, "height")) {
                    s.push_str(&format!("  {w}x{h}"));
                }
                if let Some(f) = get(&pairs, "r_frame_rate").and_then(fps) {
                    s.push_str(&format!("  {f:.2}fps"));
                }
                streams.push(s);
            }
            Some("audio") => {
                let mut s = tf!(
                    "Audio: {}",
                    "音声: {}",
                    get(&pairs, "codec_name").unwrap_or("?")
                );
                if let Some(r) = get(&pairs, "sample_rate") {
                    s.push_str(&format!("  {r}Hz"));
                }
                if let Some(c) = get(&pairs, "channels") {
                    s.push_str(&format!("  {c}ch"));
                }
                streams.push(s);
            }
            Some(_) => {}
            None => {
                info.duration = get(&pairs, "duration").and_then(|d| d.parse().ok());
                format_name = get(&pairs, "format_long_name").map(str::to_string);
            }
        }
    }
    if let Some(d) = info.duration {
        info.lines
            .push(tf!("Duration: {}", "長さ: {}", format_duration(d)));
    }
    info.lines.extend(streams);
    if let Some(f) = format_name {
        info.lines.push(tf!("Format: {f}", "形式: {f}"));
    }
    Ok(info)
}

fn load_video(path: &Path) -> Loaded {
    let size = fs::metadata(path).map_or(0, |m| m.len());
    let mut info = Vec::new();
    let probe = probe(path);
    let duration = match &probe {
        Ok(p) => {
            info.extend(p.lines.iter().cloned());
            p.duration
        }
        Err(_) => {
            info.push(
                Tr::new(
                    "ffprobe not available (brew install ffmpeg)",
                    "ffprobe がない (brew install ffmpeg)",
                )
                .get()
                .to_string(),
            );
            None
        }
    };
    info.push(tf!("Size: {}", "サイズ: {}", human_size(size)));

    // Grab a frame ~10% in (max 10s) to avoid black intro frames.
    let seek = duration.map(|d| (d * 0.1).min(10.0));
    let image = match ffmpeg_frame(path, seek) {
        // ffmpeg only limits the width; shrink tall frames too.
        Ok(img) => Some(shrink(img)),
        Err(e) => {
            info.push(tf!("No thumbnail: {e}", "サムネイルなし: {e}"));
            None
        }
    };
    Loaded {
        title: file_name(path),
        image,
        info,
        pages: None,
    }
}

/// How `open_external` should launch the opener.
#[derive(Debug, PartialEq, Eq)]
enum Opener {
    /// User-specified command from `KURA_OPENER`, split on whitespace and run
    /// as `<program> <args...> <path>` (e.g. `code -r` → `code -r <path>`).
    Custom { program: String, args: Vec<String> },
    /// WSL: convert the path with `wslpath -w`, then run `explorer.exe <winpath>`.
    Wsl,
    /// Native default (`open` on macOS, `xdg-open` elsewhere).
    Native,
}

/// Detect WSL from the `WSL_DISTRO_NAME` env var and the contents of
/// `/proc/sys/kernel/osrelease`.
pub(crate) fn is_wsl(distro_name: Option<&str>, osrelease: Option<&str>) -> bool {
    distro_name.is_some_and(|s| !s.trim().is_empty())
        || osrelease.is_some_and(|s| s.to_lowercase().contains("microsoft"))
}

/// Parse a `KURA_OPENER` value into a custom opener. Returns `None` for an
/// unset or whitespace-only value.
fn parse_override(override_opener: Option<&str>) -> Option<Opener> {
    let mut words = override_opener?.split_whitespace().map(str::to_string);
    let program = words.next()?;
    Some(Opener::Custom {
        program,
        args: words.collect(),
    })
}

/// Decide which opener to use. A non-empty `KURA_OPENER` always wins.
fn choose_opener(override_opener: Option<&str>, wsl: bool) -> Opener {
    match parse_override(override_opener) {
        Some(custom) => custom,
        None if wsl => Opener::Wsl,
        None => Opener::Native,
    }
}

/// Turn the stdout of `wslpath -w` into a Windows path.
fn parse_wslpath_output(stdout: &[u8]) -> io::Result<String> {
    let s = String::from_utf8_lossy(stdout);
    let s = s.trim_end_matches(['\r', '\n']);
    if s.is_empty() {
        return Err(io::Error::other("wslpath returned an empty path"));
    }
    Ok(s.to_string())
}

/// Build the program and its arguments to spawn. `win_path` must be provided
/// for [`Opener::Wsl`] (the result of `wslpath -w`).
fn opener_command(opener: &Opener, path: &Path, win_path: Option<&str>) -> (String, Vec<OsString>) {
    let path_arg = path.as_os_str().to_owned();
    match opener {
        Opener::Custom { program, args } => {
            let mut argv: Vec<OsString> = args.iter().map(OsString::from).collect();
            argv.push(path_arg);
            (program.clone(), argv)
        }
        Opener::Wsl => (
            "explorer.exe".to_string(),
            vec![win_path.map(OsString::from).unwrap_or(path_arg)],
        ),
        Opener::Native => {
            #[cfg(target_os = "macos")]
            let prog = "open";
            #[cfg(not(target_os = "macos"))]
            let prog = "xdg-open";
            (prog.to_string(), vec![path_arg])
        }
    }
}

pub(crate) fn wslpath_windows(path: &Path) -> io::Result<String> {
    let out = Command::new("wslpath")
        .arg("-w")
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr);
        let first = msg.lines().next().unwrap_or("wslpath failed").to_string();
        return Err(io::Error::other(first));
    }
    parse_wslpath_output(&out.stdout)
}

/// Open a file or directory with the OS default application.
///
/// - `KURA_OPENER` (e.g. `code -r`) overrides the opener: it is split on
///   whitespace and run as `<program> <args...> <path>`.
/// - On WSL, the path is converted with `wslpath -w` and opened by `explorer.exe`.
/// - Otherwise `open` (macOS) or `xdg-open` is used.
pub fn open_external(path: &Path) -> io::Result<()> {
    let override_opener = crate::config::env_or("KURA_OPENER");
    let opener = parse_override(override_opener.as_deref()).unwrap_or_else(|| {
        let distro = std::env::var("WSL_DISTRO_NAME").ok();
        let osrelease = fs::read_to_string("/proc/sys/kernel/osrelease").ok();
        choose_opener(None, is_wsl(distro.as_deref(), osrelease.as_deref()))
    });
    let win_path = match opener {
        Opener::Wsl => Some(wslpath_windows(path)?),
        _ => None,
    };
    let (program, args) = opener_command(&opener, path, win_path.as_deref());
    // Note: explorer.exe exits with status 1 even on success, so only
    // spawn errors (e.g. program not found) are reported.
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|mut child| {
            // Reap the opener so it doesn't linger as a zombie.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn office_documents_and_pdf_open_in_the_default_app() {
        for name in [
            "a.pptx",
            "a.ppt",
            "a.pptm",
            "a.docx",
            "a.doc",
            "a.docm",
            "a.xlsx",
            "a.xls",
            "a.xlsm",
            "a.odp",
            "a.odt",
            "a.ods",
            "a.key",
            "a.pages",
            "a.numbers",
            "a.pdf",
            "/x/Slides.PPTX",
            "Report.Pdf",
            "a.b.docx",
        ] {
            assert!(opens_in_default_app(Path::new(name)), "{name}");
        }
        for name in [
            "a.txt",
            "a.rs",
            "a.md",
            "a.png",
            "a.mp4",
            "pdf",
            "docx",
            ".docx",
            "a.pdf.txt",
            "a.docx~",
            "Makefile",
        ] {
            assert!(!opens_in_default_app(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn detects_wsl_from_distro_env() {
        assert!(is_wsl(Some("Ubuntu"), None));
        assert!(!is_wsl(Some(""), None));
        assert!(!is_wsl(None, None));
    }

    #[test]
    fn detects_wsl_from_osrelease() {
        assert!(is_wsl(None, Some("5.15.153.1-microsoft-standard-WSL2\n")));
        assert!(is_wsl(None, Some("4.4.0-19041-Microsoft")));
        assert!(!is_wsl(None, Some("6.8.0-45-generic")));
    }

    #[test]
    fn override_wins_over_wsl() {
        assert_eq!(choose_opener(Some("code"), true), custom("code", &[]));
        assert_eq!(choose_opener(Some(" code "), false), custom("code", &[]));
    }

    fn custom(program: &str, args: &[&str]) -> Opener {
        Opener::Custom {
            program: program.into(),
            args: args.iter().map(std::string::ToString::to_string).collect(),
        }
    }

    #[test]
    fn override_is_split_on_whitespace() {
        assert_eq!(
            choose_opener(Some("code -r"), false),
            custom("code", &["-r"])
        );
        assert_eq!(
            choose_opener(Some("  open  -a   Preview "), true),
            custom("open", &["-a", "Preview"])
        );
    }

    #[test]
    fn empty_override_is_ignored() {
        assert_eq!(choose_opener(Some("  "), true), Opener::Wsl);
        assert_eq!(choose_opener(None, true), Opener::Wsl);
        assert_eq!(choose_opener(None, false), Opener::Native);
    }

    #[test]
    fn wsl_command_uses_explorer_with_windows_path() {
        let (prog, arg) = opener_command(
            &Opener::Wsl,
            Path::new("/home/u/a b.mp4"),
            Some(r"\\wsl.localhost\Ubuntu\home\u\a b.mp4"),
        );
        assert_eq!(prog, "explorer.exe");
        assert_eq!(
            arg,
            vec![OsString::from(r"\\wsl.localhost\Ubuntu\home\u\a b.mp4")]
        );
    }

    #[test]
    fn custom_command_passes_path_as_is() {
        let (prog, args) = opener_command(&custom("code", &[]), Path::new("/tmp/a b.txt"), None);
        assert_eq!(prog, "code");
        assert_eq!(args, vec![OsString::from("/tmp/a b.txt")]);
    }

    #[test]
    fn custom_command_puts_path_after_args() {
        let (prog, args) = opener_command(&custom("code", &["-r"]), Path::new("/tmp/x.txt"), None);
        assert_eq!(prog, "code");
        assert_eq!(
            args,
            vec![OsString::from("-r"), OsString::from("/tmp/x.txt")]
        );
    }

    #[test]
    fn native_command() {
        let (prog, _) = opener_command(&Opener::Native, Path::new("/tmp/x"), None);
        if cfg!(target_os = "macos") {
            assert_eq!(prog, "open");
        } else {
            assert_eq!(prog, "xdg-open");
        }
    }

    #[test]
    fn parses_wslpath_output() {
        assert_eq!(
            parse_wslpath_output(b"C:\\Users\\u\\x.txt\n").unwrap(),
            r"C:\Users\u\x.txt"
        );
        assert_eq!(parse_wslpath_output(b"C:\\a\r\n").unwrap(), r"C:\a");
        assert!(parse_wslpath_output(b"\n").is_err());
    }

    /// Where the corner mark of [`marked_jpeg`] is on a decoded image.
    #[derive(Debug, PartialEq)]
    enum Corner {
        TopLeft,
        TopRight,
        BottomLeft,
        BottomRight,
    }

    /// The red corner of `img` (the rest is white).
    fn red_corner(img: &DynamicImage) -> Corner {
        let img = img.to_rgb8();
        let (w, h) = img.dimensions();
        let red = |x: u32, y: u32| {
            let p = img.get_pixel(x, y);
            p[0] > 180 && p[1] < 90 && p[2] < 90
        };
        let corners = [
            (Corner::TopLeft, 3, 3),
            (Corner::TopRight, w - 4, 3),
            (Corner::BottomLeft, 3, h - 4),
            (Corner::BottomRight, w - 4, h - 4),
        ];
        let mut found = corners.into_iter().filter(|&(_, x, y)| red(x, y));
        let (corner, _, _) = found.next().expect("no red corner");
        assert!(found.next().is_none(), "more than one red corner");
        corner
    }

    /// A 32x16 JPEG, white with a red 8x8 top-left corner as stored,
    /// whose EXIF says `orientation` (1–8).
    fn marked_jpeg(dir: &Path, orientation: u8) -> std::path::PathBuf {
        use image::codecs::jpeg::JpegEncoder;
        use image::{ImageEncoder, Rgb, RgbImage};
        let img = RgbImage::from_fn(32, 16, |x, y| {
            if x < 8 && y < 8 {
                Rgb([255, 0, 0])
            } else {
                Rgb([255, 255, 255])
            }
        });
        // A big-endian TIFF header with one IFD entry: Orientation
        // (0x0112), SHORT, count 1.
        let mut exif = b"MM\x00\x2a\x00\x00\x00\x08\x00\x01".to_vec();
        exif.extend_from_slice(&[0x01, 0x12, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01]);
        exif.extend_from_slice(&[0x00, orientation, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
        let mut bytes = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut bytes, 95);
        encoder.set_exif_metadata(exif).unwrap();
        encoder
            .write_image(img.as_raw(), 32, 16, image::ExtendedColorType::Rgb8)
            .unwrap();
        let path = dir.join(format!("o{orientation}.jpg"));
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn images_are_turned_upright_as_their_exif_orientation_says() {
        use Corner::*;
        let tmp = tempfile::tempdir().unwrap();
        // EXIF orientation: where the stored top-left corner ends up, and
        // whether width and height swap.
        let expected = [
            (1, TopLeft, false),
            (2, TopRight, false),
            (3, BottomRight, false),
            (4, BottomLeft, false),
            (5, TopLeft, true),
            (6, TopRight, true),
            (7, BottomRight, true),
            (8, BottomLeft, true),
        ];
        for (orientation, corner, swapped) in expected {
            let path = marked_jpeg(tmp.path(), orientation);
            let loaded = load_image(&path);
            let img = loaded.image.expect("decoded");
            let size = if swapped { (16, 32) } else { (32, 16) };
            assert_eq!(
                (img.width(), img.height()),
                size,
                "orientation {orientation}"
            );
            assert_eq!(red_corner(&img), corner, "orientation {orientation}");
            // The info line gives the size as shown.
            let (w, h) = size;
            assert!(loaded.info[0].starts_with(&format!("{w}x{h} ")));
        }
    }

    #[test]
    fn rotate_turns_clockwise_by_quarter_turns() {
        use Corner::*;
        let tmp = tempfile::tempdir().unwrap();
        let img = load_image(&marked_jpeg(tmp.path(), 1)).image.unwrap();
        let turned = |turns| rotate(img.clone(), turns);
        assert_eq!(red_corner(&turned(0)), TopLeft);
        assert_eq!(red_corner(&turned(1)), TopRight);
        assert_eq!(turned(1).width(), 16);
        assert_eq!(red_corner(&turned(2)), BottomRight);
        assert_eq!(red_corner(&turned(3)), BottomLeft);
        assert_eq!(red_corner(&turned(4)), TopLeft);
    }
}
