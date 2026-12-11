//! The red pen (`a` in the preview): mark up an image or a page of a
//! document and hand it to a coding agent (#144).
//!
//! - A red frame is moved with `h` / `j` / `k` / `l` and sized with `H` /
//!   `J` / `K` / `L`; `o` switches between a box and an ellipse. `Enter`
//!   puts it down with the next number (①②③…) and asks for a short note.
//!   With no frame out, `Enter` (or `s` at any time) saves and sends.
//! - With the mouse on (`[general] mouse`), a left drag draws a line. The
//!   position is taken in cells and turned into a pixel of the image
//!   ([`crate::mouse::cell_to_image_px`]).
//! - `u` takes the last mark back, `U` all of them; `Esc` leaves (asking
//!   first when something was drawn).
//!
//! The marks are kept in pixels of the image as the preview decoded it (at
//! most [`crate::media::MAX_PREVIEW_EDGE`] on its longest edge) and drawn
//! over a copy of it ([`compose`]); the original file is never written.
//! The screen shows a copy fitted to the pane, drawn again on every change.
//!
//! Saving ([`save`]) writes `<name>.annotated.png` (`<name>.p3.annotated.png`
//! for page 3 of a document) next to the file, or in
//! `.kura/annotations/` of the start folder when that folder cannot be
//! written or the file is on an ssh host. The request ([`request_text`])
//! goes to the agent like `Y` does ([`crate::ade::send_request`]).

use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use image::{imageops::FilterType, DynamicImage, ImageFormat, Rgba, RgbaImage};
use ratatui::{layout::Rect, Frame as TermFrame};
use ratatui_image::picker::Picker;

use crate::app::{fs_error_message, App};
use crate::command::Command;
use crate::i18n::{tt, Tr};
use crate::mode::{AnnotateStep, Mode};
use crate::pic::{self, Pic};
use crate::zoom::Layout;

/// The red of the marks.
pub const RED: Rgba<u8> = Rgba([230, 20, 20, 255]);
const WHITE: Rgba<u8> = Rgba([255, 255, 255, 255]);

/// The frame moves and grows by this share of the image per key.
const STEPS: u32 = 32;

/// Where the marked-up images go when the file's own folder cannot be
/// written, under the start folder.
pub const ANNOTATIONS_DIR: &str = ".kura/annotations";

/// A direction of `h` / `j` / `k` / `l` (and of `H` / `J` / `K` / `L`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Down,
    Up,
    Right,
}

/// What the frame draws.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shape {
    #[default]
    Rect,
    Ellipse,
}

impl Shape {
    pub fn toggled(self) -> Shape {
        match self {
            Shape::Rect => Shape::Ellipse,
            Shape::Ellipse => Shape::Rect,
        }
    }
}

/// A rectangle in pixels of the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

impl Frame {
    /// A quarter of the image (half of each side), in the middle.
    pub fn centered(img: (u32, u32)) -> Frame {
        let w = (img.0 / 2).max(1);
        let h = (img.1 / 2).max(1);
        Frame {
            x: (img.0 - w) / 2,
            y: (img.1 - h) / 2,
            w,
            h,
        }
    }

    /// Moved one step (a [`STEPS`]-th of the image) towards `dir`, `n`
    /// times, staying inside the image.
    pub fn moved(self, dir: Dir, n: usize, img: (u32, u32)) -> Frame {
        let (sx, sy) = step(img);
        let n = u32::try_from(n).unwrap_or(u32::MAX);
        let mut f = self;
        match dir {
            Dir::Left => f.x = f.x.saturating_sub(sx.saturating_mul(n)),
            Dir::Right => f.x = f.x.saturating_add(sx.saturating_mul(n)),
            Dir::Up => f.y = f.y.saturating_sub(sy.saturating_mul(n)),
            Dir::Down => f.y = f.y.saturating_add(sy.saturating_mul(n)),
        }
        f.x = f.x.min(img.0.saturating_sub(f.w));
        f.y = f.y.min(img.1.saturating_sub(f.h));
        f
    }

    /// Narrower (`Left`, `H`), wider (`Right`, `L`), shorter (`Up`, `K`)
    /// or taller (`Down`, `J`) by one step, `n` times; the top left corner
    /// stays, the frame stays inside the image and at least one step big.
    pub fn resized(self, dir: Dir, n: usize, img: (u32, u32)) -> Frame {
        let (sx, sy) = step(img);
        let n = u32::try_from(n).unwrap_or(u32::MAX);
        let mut f = self;
        match dir {
            Dir::Left => f.w = f.w.saturating_sub(sx.saturating_mul(n)).max(sx),
            Dir::Right => f.w = f.w.saturating_add(sx.saturating_mul(n)),
            Dir::Up => f.h = f.h.saturating_sub(sy.saturating_mul(n)).max(sy),
            Dir::Down => f.h = f.h.saturating_add(sy.saturating_mul(n)),
        }
        f.w = f.w.min(img.0.saturating_sub(f.x)).max(1);
        f.h = f.h.min(img.1.saturating_sub(f.y)).max(1);
        f
    }
}

/// One step of the frame in each direction for an image of `img` pixels.
pub fn step(img: (u32, u32)) -> (u32, u32) {
    ((img.0 / STEPS).max(1), (img.1 / STEPS).max(1))
}

/// Something drawn on the image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mark {
    /// A numbered box or ellipse with its note.
    Frame {
        frame: Frame,
        shape: Shape,
        number: usize,
        note: String,
    },
    /// A line drawn with the mouse, through these pixels.
    Stroke(Vec<(u32, u32)>),
}

/// The number the next frame gets: one more than the frames so far.
pub fn next_number(marks: &[Mark]) -> usize {
    marks
        .iter()
        .filter(|m| matches!(m, Mark::Frame { .. }))
        .count()
        + 1
}

/// `①` … `⑳`, then `(21)` and so on.
pub fn circled(n: usize) -> String {
    match n {
        1..=20 => u32::try_from(n)
            .ok()
            .and_then(|n| char::from_u32(0x2460 + n - 1))
            .map(String::from)
            .unwrap_or_default(),
        _ => format!("({n})"),
    }
}

/// The numbered notes of the frames, in order: `① note`. Frames without a
/// note are left out (their number is still on the image).
pub fn notes(marks: &[Mark]) -> Vec<String> {
    marks
        .iter()
        .filter_map(|m| match m {
            Mark::Frame { number, note, .. } if !note.trim().is_empty() => {
                Some(format!("{} {}", circled(*number), note.trim()))
            }
            _ => None,
        })
        .collect()
}

/// What is sent to the agent (or copied): `at` is the image as an `@path`
/// reference, `notes` from [`notes`]. In Japanese when `ja`. Ends with a
/// space, like `Y`, so that what is typed next does not stick to it.
pub fn request_text(at: &str, notes: &[String], ja: bool) -> String {
    let mut text = if ja {
        format!("{at} を見て、赤で囲んだ所を直して。")
    } else {
        format!("Look at {at} and fix the parts marked in red.")
    };
    for (i, note) in notes.iter().enumerate() {
        // `直して。① …`: no space after the Japanese full stop.
        if i > 0 || !ja {
            text.push(' ');
        }
        text.push_str(note);
    }
    text.push(' ');
    text
}

/// File name of the marked-up image of `stem` (the file name without its
/// extension): `slide.annotated.png`, for page 3 of a document
/// `slide.p3.annotated.png`; the `n`-th (from 2) when the earlier names
/// are taken: `slide.annotated-2.png`.
pub fn save_name(stem: &str, page: Option<usize>, n: usize) -> String {
    let page = page.map_or(String::new(), |p| format!(".p{}", p + 1));
    let n = if n > 1 {
        format!("-{n}")
    } else {
        String::new()
    };
    format!("{stem}{page}.annotated{n}.png")
}

/// The folders to try for the marked-up image of `original`, in order:
/// its own folder (not for a file on an ssh host), then
/// [`ANNOTATIONS_DIR`] under `launch_dir`.
pub fn save_dirs(original: &Path, remote: bool, launch_dir: &Path) -> Vec<PathBuf> {
    let fallback = launch_dir.join(ANNOTATIONS_DIR);
    match original.parent().filter(|_| !remote) {
        Some(dir) if dir != fallback => vec![dir.to_path_buf(), fallback],
        _ => vec![fallback],
    }
}

/// Highest `-n` tried before giving up on a folder.
const MAX_NAMES: usize = 999;

/// Write `img` as a PNG for `original` (page `page` of a document) into
/// the first of [`save_dirs`] that can be written, under the first free
/// [`save_name`]. The fallback folder is created when needed. Returns the
/// path written.
pub fn save(
    img: &RgbaImage,
    original: &Path,
    page: Option<usize>,
    remote: bool,
    launch_dir: &Path,
) -> io::Result<PathBuf> {
    let stem = original
        .file_stem()
        .map_or_else(|| "image".into(), |s| s.to_string_lossy().into_owned());
    let dirs = save_dirs(original, remote, launch_dir);
    let mut last = io::Error::other("no folder to save in");
    for (i, dir) in dirs.iter().enumerate() {
        if i + 1 == dirs.len() {
            fs::create_dir_all(dir)?;
        }
        match save_in(img, dir, &stem, page) {
            Ok(path) => return Ok(path),
            // Not this folder: the next one is the start folder's.
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn save_in(img: &RgbaImage, dir: &Path, stem: &str, page: Option<usize>) -> io::Result<PathBuf> {
    for n in 1..=MAX_NAMES {
        let path = dir.join(save_name(stem, page, n));
        let file = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        let mut out = BufWriter::new(file);
        let written = img
            .write_to(&mut out, ImageFormat::Png)
            .map_err(io::Error::other)
            .and_then(|()| out.flush());
        if let Err(e) = written {
            drop(out);
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        return Ok(path);
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many marked-up copies",
    ))
}

// ── Drawing ─────────────────────────────────────────────────────────────

/// Width of the lines on an image of `img` pixels.
pub fn line_width(img: (u32, u32)) -> u32 {
    (img.0.max(img.1) / 250).max(3)
}

/// Radius of the number badges on an image of `img` pixels.
fn badge_radius(img: (u32, u32)) -> u32 {
    (img.0.max(img.1) / 45).max(7)
}

fn put(img: &mut RgbaImage, x: i64, y: i64, color: Rgba<u8>) {
    let (Ok(x), Ok(y)) = (u32::try_from(x), u32::try_from(y)) else {
        return;
    };
    if x < img.width() && y < img.height() {
        img.put_pixel(x, y, color);
    }
}

/// A filled disc of radius `r` around `(cx, cy)`.
fn disc(img: &mut RgbaImage, cx: i64, cy: i64, r: i64, color: Rgba<u8>) {
    for dy in -r..=r {
        for dx in -r..=r {
            if dx * dx + dy * dy <= r * r {
                put(img, cx + dx, cy + dy, color);
            }
        }
    }
}

/// A line `width` pixels wide from `a` to `b`. With `dash`, only every
/// other run of `dash` pixels is drawn (`counter` carries the position
/// along a path of several lines).
fn line(
    img: &mut RgbaImage,
    a: (i64, i64),
    b: (i64, i64),
    width: u32,
    color: Rgba<u8>,
    dash: Option<(i64, &mut i64)>,
) {
    let r = i64::from(width / 2);
    let (mut x, mut y) = a;
    let dx = (b.0 - a.0).abs();
    let dy = -(b.1 - a.1).abs();
    let sx = if a.0 < b.0 { 1 } else { -1 };
    let sy = if a.1 < b.1 { 1 } else { -1 };
    let mut err = dx + dy;
    let mut dash = dash;
    loop {
        let draw = match dash.as_mut() {
            Some((len, counter)) => {
                **counter += 1;
                (**counter / *len) % 2 == 0
            }
            None => true,
        };
        if draw {
            if r == 0 {
                put(img, x, y, color);
            } else {
                disc(img, x, y, r, color);
            }
        }
        if (x, y) == b {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
}

/// The outline of `shape` in `f` (already in the pixels of `img`).
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "float pixel positions: `as` saturates, and the shape lies within the image"
)]
fn outline(img: &mut RgbaImage, f: Frame, shape: Shape, width: u32, dashed: bool) {
    let mut counter = 0i64;
    let dash_len = i64::from(width * 3).max(6);
    let half = i64::from(width / 2);
    // Inside the frame, so that a frame at the edge is drawn whole.
    let (x0, y0) = (i64::from(f.x) + half, i64::from(f.y) + half);
    let x1 = (i64::from(f.x) + i64::from(f.w) - 1 - half).max(x0);
    let y1 = (i64::from(f.y) + i64::from(f.h) - 1 - half).max(y0);
    let points: Vec<(i64, i64)> = match shape {
        Shape::Rect => vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)],
        Shape::Ellipse => {
            let (cx, cy) = ((x0 + x1) as f64 / 2.0, (y0 + y1) as f64 / 2.0);
            let (rx, ry) = ((x1 - x0) as f64 / 2.0, (y1 - y0) as f64 / 2.0);
            let n = ((rx + ry) * 2.0).clamp(16.0, 2000.0) as usize;
            (0..=n)
                .map(|i| {
                    let t = i as f64 / n as f64 * std::f64::consts::TAU;
                    (
                        (cx + rx * t.cos()).round() as i64,
                        (cy + ry * t.sin()).round() as i64,
                    )
                })
                .collect()
        }
    };
    for pair in points.windows(2) {
        let dash = dashed.then_some((dash_len, &mut counter));
        line(img, pair[0], pair[1], width, RED, dash);
    }
}

/// The digits 0-9, 3 × 5 pixels each (one row per byte, high bit left).
const DIGITS: [[u8; 5]; 10] = [
    [0b111, 0b101, 0b101, 0b101, 0b111],
    [0b010, 0b110, 0b010, 0b010, 0b111],
    [0b111, 0b001, 0b111, 0b100, 0b111],
    [0b111, 0b001, 0b111, 0b001, 0b111],
    [0b101, 0b101, 0b111, 0b001, 0b001],
    [0b111, 0b100, 0b111, 0b001, 0b111],
    [0b111, 0b100, 0b111, 0b101, 0b111],
    [0b111, 0b001, 0b010, 0b010, 0b010],
    [0b111, 0b101, 0b111, 0b101, 0b111],
    [0b111, 0b101, 0b111, 0b001, 0b111],
];

/// A red disc of radius `r` around `(cx, cy)` with `number` in white.
#[expect(
    clippy::cast_possible_wrap,
    reason = "a few digits and rows: far below i64::MAX"
)]
fn badge(img: &mut RgbaImage, cx: i64, cy: i64, r: i64, number: usize) {
    disc(img, cx, cy, r, RED);
    let digits: Vec<usize> = number
        .to_string()
        .bytes()
        .map(|b| usize::from(b - b'0'))
        .collect();
    // Each digit is 3 wide with 1 between, 5 high: fit them in the disc.
    let cols = digits.len() as i64 * 4 - 1;
    let scale = ((r * 13 / 10) / cols.max(5)).max(1);
    let (w, h) = (cols * scale, 5 * scale);
    let (left, top) = (cx - w / 2, cy - h / 2);
    for (i, d) in digits.iter().enumerate() {
        for (row, bits) in DIGITS[*d].iter().enumerate() {
            for col in 0..3i64 {
                if bits & (0b100 >> col) == 0 {
                    continue;
                }
                let x = left + (i as i64 * 4 + col) * scale;
                let y = top + row as i64 * scale;
                for py in 0..scale {
                    for px in 0..scale {
                        put(img, x + px, y + py, WHITE);
                    }
                }
            }
        }
    }
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a frame within the image, scaled: `as` saturates"
)]
fn scale_frame(f: Frame, scale: f64) -> Frame {
    let s = |v: u32| (f64::from(v) * scale).round() as u32;
    Frame {
        x: s(f.x),
        y: s(f.y),
        w: s(f.w).max(1),
        h: s(f.h).max(1),
    }
}

/// `base` with `marks` drawn over it, and the frame being placed (dashed)
/// if there is one. The marks are in pixels of an image `scale` times the
/// size of `base` (1.0 when `base` is that image, less for the copy on
/// the screen).
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "sizes of the image, scaled: `as` saturates"
)]
pub fn compose(
    base: &RgbaImage,
    marks: &[Mark],
    active: Option<(Frame, Shape)>,
    scale: f64,
) -> RgbaImage {
    let mut img = base.clone();
    // Sizes of the lines and badges follow the full image, so that the
    // screen shows them as they will be saved.
    let full = (
        (f64::from(base.width()) / scale).round() as u32,
        (f64::from(base.height()) / scale).round() as u32,
    );
    let width = ((f64::from(line_width(full)) * scale).round() as u32).max(1);
    let r = ((f64::from(badge_radius(full)) * scale).round() as i64).max(4);
    let s = |p: (u32, u32)| {
        (
            (f64::from(p.0) * scale).round() as i64,
            (f64::from(p.1) * scale).round() as i64,
        )
    };
    for mark in marks {
        match mark {
            Mark::Frame { frame, shape, .. } => {
                outline(&mut img, scale_frame(*frame, scale), *shape, width, false);
            }
            Mark::Stroke(points) => {
                let pts: Vec<(i64, i64)> = points.iter().map(|&p| s(p)).collect();
                if let [only] = pts[..] {
                    disc(&mut img, only.0, only.1, i64::from(width / 2), RED);
                }
                for pair in pts.windows(2) {
                    line(&mut img, pair[0], pair[1], width, RED, None);
                }
            }
        }
    }
    if let Some((frame, shape)) = active {
        outline(&mut img, scale_frame(frame, scale), shape, width, true);
    }
    // Badges last, so that no line crosses a number.
    for mark in marks {
        if let Mark::Frame { frame, number, .. } = mark {
            let f = scale_frame(*frame, scale);
            let cx = i64::from(f.x).clamp(r, (i64::from(img.width()) - r).max(r));
            let cy = i64::from(f.y).clamp(r, (i64::from(img.height()) - r).max(r));
            badge(&mut img, cx, cy, r, *number);
        }
    }
    img
}

// ── The session ─────────────────────────────────────────────────────────

/// What is being marked up, with the marks so far and how it is shown.
pub struct Session {
    /// The file as listed (on an ssh host for `remote`).
    pub path: PathBuf,
    pub remote: bool,
    /// Inside an archive the AI guard denies (judged by the archive file,
    /// #204): sent only after asking, like a denied file.
    pub denied: bool,
    /// The page (0-based) of a document.
    pub page: Option<usize>,
    /// The decoded image the marks are drawn on.
    base: RgbaImage,
    pub marks: Vec<Mark>,
    /// The frame being placed; shown while [`Session::placing`].
    pub frame: Frame,
    pub shape: Shape,
    pub placing: bool,
    /// The line being drawn with the mouse.
    stroke: Option<Vec<(u32, u32)>>,
    picker: Picker,
    /// Kitty image id, kept while the marks change (#227).
    id: u32,
    view: Option<View>,
}

impl Drop for Session {
    /// The red pen closed: its image leaves the terminal.
    fn drop(&mut self) {
        crate::kitty::forget(self.id);
    }
}

/// The copy of the image on the screen.
struct View {
    /// The area it was fitted into.
    area: Rect,
    /// [`Session::base`] scaled to fit `area`.
    display: RgbaImage,
    scale: f64,
    /// With Kitty: the cells it takes and the pixels it is sent with
    /// ([`crate::pic`]), `display` being as large as the scale makes it.
    kitty: Option<(Layout, (u32, u32))>,
    /// Encoded for the terminal; None when the marks changed since.
    pic: Option<Pic>,
    /// The cells the image took at the last draw.
    image: Option<Rect>,
}

impl Session {
    pub fn new(
        path: PathBuf,
        remote: bool,
        page: Option<usize>,
        base: DynamicImage,
        picker: Picker,
    ) -> Session {
        let base = base.to_rgba8();
        let size = base.dimensions();
        Session {
            path,
            remote,
            denied: false,
            page,
            base,
            marks: Vec::new(),
            frame: Frame::centered(size),
            shape: Shape::Rect,
            placing: true,
            stroke: None,
            picker,
            id: crate::kitty::new_id(),
            view: None,
        }
    }

    /// Width and height of the image in pixels.
    pub fn size(&self) -> (u32, u32) {
        self.base.dimensions()
    }

    /// The marks or the frame changed: draw the screen copy again.
    fn changed(&mut self) {
        if let Some(v) = self.view.as_mut() {
            v.pic = None;
        }
    }

    /// The image with the marks, at full size (what is saved).
    pub fn composed(&self) -> RgbaImage {
        compose(&self.base, &self.marks, None, 1.0)
    }

    /// `h` / `j` / `k` / `l`: bring the frame out where it was last, or
    /// move it.
    pub fn move_frame(&mut self, dir: Dir, n: usize) {
        if self.placing {
            self.frame = self.frame.moved(dir, n, self.size());
        }
        self.placing = true;
        self.changed();
    }

    /// `H` / `J` / `K` / `L`.
    pub fn resize_frame(&mut self, dir: Dir, n: usize) {
        if self.placing {
            self.frame = self.frame.resized(dir, n, self.size());
        }
        self.placing = true;
        self.changed();
    }

    /// `o`.
    pub fn toggle_shape(&mut self) {
        self.shape = self.shape.toggled();
        self.placing = true;
        self.changed();
    }

    /// `Enter` on the frame: put it down with the next number. Returns the
    /// number.
    pub fn put_frame(&mut self) -> usize {
        let number = next_number(&self.marks);
        self.marks.push(Mark::Frame {
            frame: self.frame,
            shape: self.shape,
            number,
            note: String::new(),
        });
        self.placing = false;
        self.changed();
        number
    }

    /// The note of the last frame.
    pub fn set_note(&mut self, text: &str) {
        if let Some(Mark::Frame { note, .. }) = self.marks.last_mut() {
            *note = text.trim().to_string();
        }
    }

    /// `u`: the last mark goes. False if there was none.
    pub fn undo(&mut self) -> bool {
        let undone = self.marks.pop().is_some();
        self.changed();
        undone
    }

    /// `U`: every mark goes.
    pub fn clear(&mut self) {
        self.marks.clear();
        self.changed();
    }

    /// The pixel of the image under the cell `(col, row)`, as it was drawn
    /// last; cells outside the image give its nearest edge.
    fn pixel_at(&self, col: u16, row: u16) -> Option<(u32, u32)> {
        let image = self.view.as_ref()?.image?;
        if image.width == 0 || image.height == 0 {
            return None;
        }
        let col = col.clamp(image.x, image.x + image.width - 1);
        let row = row.clamp(image.y, image.y + image.height - 1);
        crate::mouse::cell_to_image_px(image, self.size(), col, row)
    }

    /// The mouse button went down on `(col, row)`: a line starts there.
    pub fn pen_down(&mut self, col: u16, row: u16) {
        self.stroke = self.pixel_at(col, row).map(|p| vec![p]);
        if let Some(points) = self.stroke.clone() {
            self.marks.push(Mark::Stroke(points));
            self.changed();
        }
    }

    /// The mouse moved to `(col, row)` with the button down.
    pub fn pen_drag(&mut self, col: u16, row: u16) {
        let (Some(p), Some(points)) = (self.pixel_at(col, row), self.stroke.as_mut()) else {
            return;
        };
        if points.last() == Some(&p) {
            return;
        }
        points.push(p);
        let points = points.clone();
        if let Some(Mark::Stroke(last)) = self.marks.last_mut() {
            *last = points;
        }
        self.changed();
    }

    /// The mouse button went up: the line is done.
    pub fn pen_up(&mut self) {
        self.stroke = None;
    }

    /// The cells the image took at the last draw.
    pub fn image_rect(&self) -> Option<Rect> {
        self.view.as_ref().and_then(|v| v.image)
    }

    /// Draw the image with the marks into `area`, fitted and centred.
    pub fn draw(&mut self, f: &mut TermFrame, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        if self.view.as_ref().is_none_or(|v| v.area != area) {
            self.view = Some(self.fit(area));
        }
        let active = self.placing.then_some((self.frame, self.shape));
        let Some(view) = self.view.as_mut() else {
            return;
        };
        // Back from an editor or a player: sent again.
        if view.pic.as_ref().is_some_and(Pic::is_stale) {
            view.pic = None;
        }
        if view.pic.is_none() {
            let img = compose(&view.display, &self.marks, active, view.scale);
            view.pic = match &view.kitty {
                Some((l, canvas)) => pic::kitty_whole(&self.picker, l, &img, *canvas, self.id).ok(),
                None => Some(Pic::Other(Box::new(
                    self.picker.new_resize_protocol(DynamicImage::from(img)),
                ))),
            };
        }
        let Some(shown) = view.pic.as_mut() else {
            return;
        };
        let fitted = shown.fitted(area.as_size());
        let x = area.x + area.width.saturating_sub(fitted.width) / 2;
        let y = area.y + area.height.saturating_sub(fitted.height) / 2;
        let rect = Rect::new(x, y, fitted.width, fitted.height);
        view.image = Some(rect);
        shown.render(rect, f.buffer_mut());
    }

    /// The copy of the image for `area`: as large as fits, in pixels of
    /// the terminal's cells.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the scaled size fits the room, which is u32: `as` saturates"
    )]
    fn fit(&self, area: Rect) -> View {
        let (w, h) = self.size();
        // Kitty: the cells stated (#227). Made at the cells' own pixels,
        // not `image_scale`: every stroke sends the image again, from the
        // UI thread.
        if pic::is_kitty(&self.picker) {
            let scale = crate::zoom::Scale::Fixed(1);
            if let Some((l, px)) = pic::kitty_pixels(&self.picker, scale, (w, h), area.as_size()) {
                let (dw, dh) = px.content;
                return View {
                    area,
                    scale: f64::from(dw) / f64::from(w.max(1)),
                    display: image::imageops::resize(&self.base, dw, dh, FilterType::Triangle),
                    kitty: Some((l, px.canvas)),
                    pic: None,
                    image: None,
                };
            }
        }
        let font = self.picker.font_size();
        let room = (
            u32::from(area.width) * u32::from(font.width.max(1)),
            u32::from(area.height) * u32::from(font.height.max(1)),
        );
        let scale =
            (f64::from(room.0) / f64::from(w.max(1))).min(f64::from(room.1) / f64::from(h.max(1)));
        let dw = ((f64::from(w) * scale).floor() as u32).max(1);
        let dh = ((f64::from(h) * scale).floor() as u32).max(1);
        let display = image::imageops::resize(&self.base, dw, dh, FilterType::Triangle);
        View {
            area,
            scale: f64::from(dw) / f64::from(w.max(1)),
            display,
            kitty: None,
            pic: None,
            image: None,
        }
    }
}

/// The line under the red pen: its keys, the note being typed or the
/// question before throwing the marks away. `number` is the last frame's.
pub fn footer(step: &AnnotateStep, placing: bool, number: usize) -> String {
    match step {
        AnnotateStep::Draw if placing => Tr::new(
            "hjkl move  HJKL size  o box/ellipse  Enter mark  u undo  U clear  s save & send  Esc quit",
            "hjkl 移動  HJKL 大きさ  o 四角/丸  Enter 確定  u 戻す  U 全消し  s 保存して送る  Esc 抜ける",
        )
        .get()
        .to_string(),
        AnnotateStep::Draw => Tr::new(
            "hjkl next frame  u undo  U clear  Enter/s save & send  Esc quit",
            "hjkl 次の枠  u 戻す  U 全消し  Enter/s 保存して送る  Esc 抜ける",
        )
        .get()
        .to_string(),
        AnnotateStep::Note { buffer } => {
            let label = Tr::new("note (Enter: done)", "指示 (Enter で決定)").get();
            format!("{} {label}: {buffer}", circled(number))
        }
        AnnotateStep::Discard => Tr::new(
            "Throw away what you drew? y: yes, other keys: keep drawing",
            "書いたものを捨てる? y: 捨てる, ほかのキー: 続ける",
        )
        .get()
        .to_string(),
    }
}

// ── Commands ────────────────────────────────────────────────────────────

/// Said when `a` is pressed on something that cannot be marked up.
const NOT_AN_IMAGE: Tr = Tr::new(
    "Only images and document pages can be marked up",
    "書き込めるのは画像と文書のページだけ",
);

impl App {
    /// `a` in the preview: start marking up the shown image or page.
    pub fn start_annotation(&mut self) {
        let Some(path) = self.preview.current().map(Path::to_path_buf) else {
            return;
        };
        if crate::media::is_video(&path) {
            self.notify_info(NOT_AN_IMAGE);
            return;
        }
        let Some((source, page, turns)) = self.preview.annotation_source() else {
            self.notify_info(Tr::new(
                "Wait until the image is shown",
                "画像が表示されるまで待つ",
            ));
            return;
        };
        // An HTML page is taken from the images the preview drew: drawing
        // it here would hold the screen for as long as the browser takes.
        if self.preview.html_needs_drawing(&source, page) {
            self.notify_info(Tr::new(
                "Wait until the image is shown",
                "画像が表示されるまで待つ",
            ));
            return;
        }
        // Marked up (and saved) turned as shown (`r` / `R`).
        let private = std::sync::Arc::new(self.journal.sensitive.clone());
        let denied: crate::html_serve::Denied =
            std::sync::Arc::new(move |p: &Path| private.is_private_local(p));
        let loaded = crate::media::load(&source, page, self.preview.cache_dir(), &denied);
        let Some(image) = loaded.and_then(|l| l.image) else {
            self.notify_info(NOT_AN_IMAGE);
            return;
        };
        let image = crate::media::rotate(image, turns);
        let remote = self.current_pane().local_dir().is_none();
        let denied = self
            .current_pane()
            .location
            .archive()
            .is_some_and(|outer| match outer {
                crate::vfs::Location::Local(p) => self.guard.policy.denied(p).is_some(),
                crate::vfs::Location::Remote { host, path } => {
                    self.guard.policy.denied_remote(host, path)
                }
                crate::vfs::Location::Archive { .. } => true,
            });
        // An HTML file's page is named when it has several (slides).
        let pages = self.preview.page().map_or(1, |(_, total)| total);
        let paged =
            crate::document::is_document(&path) || (crate::html::is_html(&path) && pages > 1);
        let page = paged.then_some(page);
        let mut session = Session::new(path, remote, page, image, self.preview.picker());
        session.denied = denied;
        self.annotation = Some(Box::new(session));
        self.mode = Mode::Annotate {
            step: AnnotateStep::Draw,
        };
    }

    /// Back to the preview, dropping the marks.
    fn end_annotation(&mut self) {
        self.annotation = None;
        self.mode = Mode::Preview;
    }

    /// Commands while marking up (`Mode::Annotate`).
    pub fn apply_annotate(&mut self, cmd: Command) {
        let Mode::Annotate { step } = &mut self.mode else {
            return;
        };
        let Some(session) = self.annotation.as_mut() else {
            self.mode = Mode::Preview;
            return;
        };
        match step {
            AnnotateStep::Note { buffer } => match cmd {
                Command::InsertChar(c) => buffer.push(c),
                Command::DeleteChar => {
                    buffer.pop();
                }
                Command::AnnotateConfirm => {
                    let text = std::mem::take(buffer);
                    session.set_note(&text);
                    *step = AnnotateStep::Draw;
                }
                // The frame stays, without a note.
                Command::Back => *step = AnnotateStep::Draw,
                _ => {}
            },
            AnnotateStep::Discard => match cmd {
                Command::DiscardAnnotation => self.end_annotation(),
                _ => *step = AnnotateStep::Draw,
            },
            AnnotateStep::Draw => match cmd {
                Command::MoveLeft => session.move_frame(Dir::Left, 1),
                Command::MoveRight => session.move_frame(Dir::Right, 1),
                Command::MoveUp(n) => session.move_frame(Dir::Up, n),
                Command::MoveDown(n) => session.move_frame(Dir::Down, n),
                Command::ResizeFrame(dir) => session.resize_frame(dir, 1),
                Command::ToggleShape => session.toggle_shape(),
                Command::AnnotateConfirm if session.placing => {
                    session.put_frame();
                    *step = AnnotateStep::Note {
                        buffer: String::new(),
                    };
                }
                Command::AnnotateConfirm | Command::AnnotateSave => self.save_annotation(),
                Command::Undo => {
                    session.undo();
                }
                Command::AnnotateClear => session.clear(),
                Command::PenDown { col, row } => session.pen_down(col, row),
                Command::PenDrag { col, row } => session.pen_drag(col, row),
                Command::PenUp => session.pen_up(),
                Command::Back if session.marks.is_empty() => self.end_annotation(),
                Command::Back => *step = AnnotateStep::Discard,
                _ => {}
            },
        }
    }

    /// `s` (or `Enter` with no frame out): save the marked-up image and
    /// send the request to the agent, or copy it.
    fn save_annotation(&mut self) {
        let Some(session) = self.annotation.as_ref() else {
            return;
        };
        if session.marks.is_empty() {
            self.notify_info(Tr::new(
                "Nothing drawn yet: Enter puts the frame down",
                "まだ何も書いていない: Enter で枠を置く",
            ));
            return;
        }
        let img = session.composed();
        let notes = notes(&session.marks);
        // A copy of a file denied to AI is asked about like the file,
        // wherever it is saved (`.kura/annotations/` may be allowed).
        let denied = session.denied
            || (!session.remote && self.guard.policy.denied(&session.path).is_some());
        let saved = save(
            &img,
            &session.path,
            session.page,
            session.remote,
            &self.launch_dir,
        );
        match saved {
            Ok(path) => {
                let sent = crate::agent_msg::SentAnnotation {
                    image: path.clone(),
                    file: session.path.clone(),
                    host: self.current_pane().location.host().map(str::to_string),
                    remote: session.remote,
                    page: session.page,
                    notes: notes.clone(),
                    denied,
                    time: crate::guard::utc_timestamp_ms(crate::human_log::now_ms()),
                };
                self.agent.keep_annotation(sent);
                self.end_annotation();
                crate::ade::send_request(self, path, notes, denied);
            }
            Err(e) => {
                let shown = session.path.clone();
                let reason = fs_error_message(&e, &shown);
                self.notify_error(tt!(
                    "Cannot save the marked-up image: {reason}",
                    "書き込んだ画像を保存できない: {reason}"
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const IMG: (u32, u32) = (320, 160);

    #[test]
    fn the_frame_starts_in_the_middle() {
        assert_eq!(
            Frame::centered(IMG),
            Frame {
                x: 80,
                y: 40,
                w: 160,
                h: 80
            }
        );
    }

    #[test]
    fn the_frame_moves_by_steps_and_stays_inside() {
        let f = Frame::centered(IMG);
        assert_eq!(step(IMG), (10, 5));
        assert_eq!(f.moved(Dir::Right, 1, IMG).x, 90);
        assert_eq!(f.moved(Dir::Left, 3, IMG).x, 50);
        assert_eq!(f.moved(Dir::Down, 2, IMG).y, 50);
        assert_eq!(f.moved(Dir::Up, 1, IMG).y, 35);
        // Stops at the edges.
        assert_eq!(f.moved(Dir::Left, 100, IMG).x, 0);
        assert_eq!(f.moved(Dir::Right, 100, IMG).x, 160);
        assert_eq!(f.moved(Dir::Up, 100, IMG).y, 0);
        assert_eq!(f.moved(Dir::Down, 100, IMG).y, 80);
    }

    #[test]
    fn the_frame_resizes_from_its_corner_within_the_image() {
        let f = Frame::centered(IMG);
        let wider = f.resized(Dir::Right, 1, IMG);
        assert_eq!((wider.x, wider.w), (80, 170));
        assert_eq!(f.resized(Dir::Left, 1, IMG).w, 150);
        assert_eq!(f.resized(Dir::Down, 1, IMG).h, 85);
        assert_eq!(f.resized(Dir::Up, 1, IMG).h, 75);
        // Never smaller than a step, never out of the image.
        assert_eq!(f.resized(Dir::Left, 100, IMG).w, 10);
        assert_eq!(f.resized(Dir::Up, 100, IMG).h, 5);
        assert_eq!(f.resized(Dir::Right, 100, IMG).w, 240);
        assert_eq!(f.resized(Dir::Down, 100, IMG).h, 120);
    }

    #[test]
    fn tiny_images_still_have_a_frame() {
        let f = Frame::centered((1, 1));
        assert_eq!((f.w, f.h), (1, 1));
        assert_eq!(f.moved(Dir::Right, 5, (1, 1)), f);
        assert_eq!(f.resized(Dir::Right, 5, (1, 1)), f);
    }

    fn frame_mark(number: usize, note: &str) -> Mark {
        Mark::Frame {
            frame: Frame::centered(IMG),
            shape: Shape::Rect,
            number,
            note: note.into(),
        }
    }

    #[test]
    fn frames_are_numbered_in_order_and_lines_get_no_number() {
        let mut marks = vec![];
        assert_eq!(next_number(&marks), 1);
        marks.push(frame_mark(1, ""));
        marks.push(Mark::Stroke(vec![(1, 1)]));
        assert_eq!(next_number(&marks), 2);
        assert_eq!(circled(1), "①");
        assert_eq!(circled(3), "③");
        assert_eq!(circled(20), "⑳");
        assert_eq!(circled(21), "(21)");
    }

    #[test]
    fn notes_are_numbered_and_empty_ones_left_out() {
        let marks = vec![
            frame_mark(1, " make it lighter "),
            frame_mark(2, ""),
            Mark::Stroke(vec![(0, 0)]),
            frame_mark(3, "delete this line"),
        ];
        assert_eq!(notes(&marks), ["① make it lighter", "③ delete this line"]);
    }

    #[test]
    fn the_request_is_in_the_screen_language() {
        let notes = vec!["① 色を薄く".to_string(), "② この行を削除".to_string()];
        assert_eq!(
            request_text("@slide3.annotated.png", &notes, true),
            "@slide3.annotated.png を見て、赤で囲んだ所を直して。① 色を薄く ② この行を削除 "
        );
        assert_eq!(
            request_text("@a.annotated.png", &["① lighter".to_string()], false),
            "Look at @a.annotated.png and fix the parts marked in red. ① lighter "
        );
        assert_eq!(
            request_text("@a.png", &[], false),
            "Look at @a.png and fix the parts marked in red. "
        );
    }

    #[test]
    fn save_names_carry_the_page_and_a_number_when_taken() {
        assert_eq!(save_name("shot", None, 1), "shot.annotated.png");
        assert_eq!(save_name("shot", None, 2), "shot.annotated-2.png");
        assert_eq!(save_name("slides", Some(2), 1), "slides.p3.annotated.png");
        assert_eq!(save_name("slides", Some(0), 3), "slides.p1.annotated-3.png");
    }

    #[test]
    fn save_dirs_prefer_the_files_folder_but_not_on_a_host() {
        let launch = Path::new("/work");
        let fallback = PathBuf::from("/work/.kura/annotations");
        assert_eq!(
            save_dirs(Path::new("/work/docs/a.png"), false, launch),
            [PathBuf::from("/work/docs"), fallback.clone()]
        );
        assert_eq!(
            save_dirs(Path::new("/home/u/a.png"), true, launch),
            std::slice::from_ref(&fallback)
        );
        // Marking up a marked-up image in the fallback folder.
        assert_eq!(
            save_dirs(&fallback.join("a.annotated.png"), false, launch),
            [fallback]
        );
    }

    fn tiny() -> RgbaImage {
        RgbaImage::from_pixel(8, 8, Rgba([0, 0, 0, 255]))
    }

    #[test]
    fn saving_never_overwrites_and_numbers_the_copies() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("shot.png");
        fs::write(&original, b"original").unwrap();
        let first = save(&tiny(), &original, None, false, dir.path()).unwrap();
        let second = save(&tiny(), &original, None, false, dir.path()).unwrap();
        assert_eq!(first, dir.path().join("shot.annotated.png"));
        assert_eq!(second, dir.path().join("shot.annotated-2.png"));
        assert_eq!(fs::read(&original).unwrap(), b"original");
        let saved = image::open(&first).unwrap();
        assert_eq!(saved.width(), 8);
    }

    #[test]
    fn a_file_on_a_host_is_saved_under_the_start_folder() {
        let dir = tempfile::tempdir().unwrap();
        let saved = save(
            &tiny(),
            Path::new("/srv/deck.pdf"),
            Some(2),
            true,
            dir.path(),
        )
        .unwrap();
        assert_eq!(
            saved,
            dir.path().join(".kura/annotations/deck.p3.annotated.png")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_written_falls_back_to_the_start_folder() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        // Root may write anyway; then there is nothing to check.
        if fs::write(locked.join("probe"), b"").is_ok() {
            return;
        }
        let launch = dir.path().join("project");
        fs::create_dir(&launch).unwrap();
        let saved = save(&tiny(), &locked.join("a.png"), None, false, &launch).unwrap();
        assert_eq!(saved, launch.join(".kura/annotations/a.annotated.png"));
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn white(w: u32, h: u32) -> RgbaImage {
        RgbaImage::from_pixel(w, h, WHITE)
    }

    fn is_red(img: &RgbaImage, x: u32, y: u32) -> bool {
        *img.get_pixel(x, y) == RED
    }

    #[test]
    fn a_box_is_drawn_in_red_along_its_edges_only() {
        let base = white(100, 100);
        let marks = vec![Mark::Frame {
            frame: Frame {
                x: 20,
                y: 30,
                w: 40,
                h: 30,
            },
            shape: Shape::Rect,
            number: 1,
            note: String::new(),
        }];
        let img = compose(&base, &marks, None, 1.0);
        // Lines are 3 px: the edge at x = 20..=22 (centre 21).
        assert!(is_red(&img, 21, 45), "left edge");
        assert!(is_red(&img, 58, 45), "right edge");
        assert!(is_red(&img, 40, 58), "bottom edge");
        assert!(!is_red(&img, 40, 45), "inside stays");
        assert!(!is_red(&img, 90, 90), "outside stays");
        // The base is untouched.
        assert_eq!(*base.get_pixel(21, 45), WHITE);
    }

    #[test]
    fn an_ellipse_leaves_the_corners_of_its_frame() {
        let marks = vec![Mark::Frame {
            frame: Frame {
                x: 10,
                y: 10,
                w: 60,
                h: 40,
            },
            shape: Shape::Ellipse,
            number: 2,
            note: String::new(),
        }];
        let img = compose(&white(100, 100), &marks, None, 1.0);
        assert!(is_red(&img, 11, 30), "left of the ellipse");
        assert!(is_red(&img, 68, 30), "right of the ellipse");
        assert!(!is_red(&img, 68, 48), "a corner of the frame");
    }

    #[test]
    fn the_number_is_a_red_badge_with_white_digits() {
        let marks = vec![frame_mark(1, "")];
        let img = compose(&white(IMG.0, IMG.1), &marks, None, 1.0);
        let f = Frame::centered(IMG);
        // The badge sits on the top left corner of the frame.
        let r = i64::from(badge_radius(IMG));
        let around = (-r..=r).flat_map(|dy| (-r..=r).map(move |dx| (dx, dy)));
        let (mut red, mut whites) = (0, 0);
        for (dx, dy) in around.filter(|(dx, dy)| dx * dx + dy * dy <= r * r) {
            let p = img.get_pixel((i64::from(f.x) + dx) as u32, (i64::from(f.y) + dy) as u32);
            if *p == RED {
                red += 1;
            } else if *p == WHITE {
                whites += 1;
            }
        }
        assert!(red > 0 && whites > 0, "red {red}, white {whites}");
    }

    #[test]
    fn lines_follow_the_points_and_the_frame_being_placed_is_dashed() {
        let marks = vec![Mark::Stroke(vec![(10, 50), (90, 50)])];
        let img = compose(&white(100, 100), &marks, None, 1.0);
        assert!((10..=90).all(|x| is_red(&img, x, 50)));
        assert!(!is_red(&img, 50, 60));

        let frame = Frame {
            x: 0,
            y: 0,
            w: 100,
            h: 100,
        };
        let img = compose(&white(100, 100), &[], Some((frame, Shape::Rect)), 1.0);
        let top: Vec<bool> = (0..100).map(|x| is_red(&img, x, 1)).collect();
        assert!(top.iter().any(|r| *r) && top.iter().any(|r| !r), "dashed");
    }

    #[test]
    fn the_screen_copy_shows_the_marks_scaled() {
        let marks = vec![Mark::Stroke(vec![(0, 100), (199, 100)])];
        // A copy at half size: the line is at y = 50.
        let img = compose(&white(100, 100), &marks, None, 0.5);
        assert!(is_red(&img, 50, 50));
        assert!(!is_red(&img, 50, 80));
    }

    fn session() -> Session {
        let base = DynamicImage::ImageRgba8(white(IMG.0, IMG.1));
        Session::new(
            PathBuf::from("/x/shot.png"),
            false,
            None,
            base,
            Picker::halfblocks(),
        )
    }

    #[test]
    fn the_session_places_frames_and_takes_them_back() {
        let mut s = session();
        assert!(s.placing);
        s.move_frame(Dir::Right, 1);
        assert_eq!(s.frame.x, 90);
        assert_eq!(s.put_frame(), 1);
        assert!(!s.placing);
        s.set_note(" lighter ");
        // The next key brings the frame out where it was, without moving.
        s.move_frame(Dir::Right, 1);
        assert!(s.placing);
        assert_eq!(s.frame.x, 90);
        s.toggle_shape();
        assert_eq!(s.put_frame(), 2);
        assert_eq!(notes(&s.marks), ["① lighter"]);
        assert!(s.undo());
        assert_eq!(next_number(&s.marks), 2);
        s.clear();
        assert!(s.marks.is_empty());
        assert!(!s.undo());
    }
    // ── The red pen in the app ──────────────────────────────────────────

    /// A folder with a white `a.png` (64 × 32) and `b.mp4`; the preview
    /// is open on `name` and loaded.
    fn app_on(name: &str) -> (tempfile::TempDir, App) {
        let tmp = tempfile::tempdir().unwrap();
        white(64, 32).save(tmp.path().join("a.png")).unwrap();
        fs::write(tmp.path().join("b.mp4"), b"not a video").unwrap();
        let mut app = App::with_dir(Picker::halfblocks(), tmp.path().to_path_buf()).unwrap();
        while app
            .selected_path()
            .is_none_or(|p| p.file_name().unwrap() != name)
        {
            let _ = app.apply(Command::MoveDown(1));
        }
        let _ = app.apply(Command::Open);
        assert!(matches!(app.mode, Mode::Preview));
        app.preview.wait_idle();
        (tmp, app)
    }

    fn step_of(app: &App) -> AnnotateStep {
        match &app.mode {
            Mode::Annotate { step } => step.clone(),
            _ => panic!("not marking up"),
        }
    }

    fn message(app: &App) -> String {
        app.message
            .as_ref()
            .map_or(String::new(), |m| m.text.clone())
    }

    fn last_copy() -> Option<String> {
        crate::clipboard::LAST_COPY.with(|c| c.borrow_mut().take())
    }

    fn apply(app: &mut App, cmds: &[Command]) {
        for cmd in cmds {
            let _ = app.apply(cmd.clone());
        }
    }

    #[test]
    fn a_turned_image_is_marked_up_and_saved_turned() {
        let (tmp, mut app) = app_on("a.png");
        let _ = last_copy();
        let _ = app.apply(Command::RotateRight);
        app.preview.wait_idle();
        let _ = app.apply(Command::Annotate);
        assert_eq!(step_of(&app), AnnotateStep::Draw);
        let size = app.annotation.as_ref().unwrap().size();
        assert_eq!(size, (32, 64));
        apply(
            &mut app,
            &[
                Command::AnnotateConfirm,
                Command::AnnotateConfirm,
                Command::AnnotateConfirm,
            ],
        );
        assert!(matches!(app.mode, Mode::Preview));
        let saved = tmp.path().join("a.annotated.png");
        let img = image::open(&saved).unwrap().to_rgba8();
        assert_eq!(img.dimensions(), (32, 64));
        assert!(img.pixels().any(|p| *p == RED));
        // The original is untouched.
        let original = image::open(tmp.path().join("a.png")).unwrap().to_rgba8();
        assert_eq!(original.dimensions(), (64, 32));
        // Back from the red pen, still turned.
        assert_eq!(app.preview.turns(), 1);
    }

    #[test]
    fn a_frame_with_a_note_is_saved_beside_the_file_and_copied() {
        let (tmp, mut app) = app_on("a.png");
        let _ = last_copy();
        let _ = app.apply(Command::Annotate);
        assert_eq!(step_of(&app), AnnotateStep::Draw);
        apply(&mut app, &[Command::MoveRight, Command::AnnotateConfirm]);
        assert_eq!(
            step_of(&app),
            AnnotateStep::Note {
                buffer: String::new()
            }
        );
        apply(
            &mut app,
            &[
                Command::InsertChar('h'),
                Command::InsertChar('i'),
                Command::InsertChar('x'),
                Command::DeleteChar,
                Command::AnnotateConfirm,
            ],
        );
        assert_eq!(step_of(&app), AnnotateStep::Draw);
        // No frame out now: Enter saves and sends.
        let _ = app.apply(Command::AnnotateConfirm);
        assert!(matches!(app.mode, Mode::Preview));
        assert!(app.annotation.is_none());
        let saved = tmp.path().join("a.annotated.png");
        let img = image::open(&saved).unwrap().to_rgba8();
        assert_eq!(img.dimensions(), (64, 32));
        assert!(img.pixels().any(|p| *p == RED));
        // The original is untouched.
        let original = image::open(tmp.path().join("a.png")).unwrap().to_rgba8();
        assert!(original.pixels().all(|p| *p == WHITE));
        assert_eq!(
            last_copy().as_deref(),
            Some("Look at @a.annotated.png and fix the parts marked in red. ① hi")
        );
        assert_eq!(message(&app), "Copied the request with the marked-up image");

        // Again: a second copy, numbered.
        apply(
            &mut app,
            &[
                Command::Annotate,
                Command::AnnotateConfirm,
                Command::AnnotateConfirm,
                Command::AnnotateSave,
            ],
        );
        assert!(tmp.path().join("a.annotated-2.png").exists());
        assert_eq!(
            last_copy().as_deref(),
            Some("Look at @a.annotated-2.png and fix the parts marked in red.")
        );
    }

    #[test]
    fn the_request_follows_the_screen_language() {
        let _ja = crate::i18n::use_lang(crate::i18n::Lang::Ja);
        let (_tmp, mut app) = app_on("a.png");
        let _ = last_copy();
        apply(
            &mut app,
            &[
                Command::Annotate,
                Command::AnnotateConfirm,
                Command::InsertChar('薄'),
                Command::AnnotateConfirm,
                Command::AnnotateSave,
            ],
        );
        assert_eq!(
            last_copy().as_deref(),
            Some("@a.annotated.png を見て、赤で囲んだ所を直して。① 薄")
        );
    }

    #[test]
    fn undo_and_clear_take_marks_back() {
        let (tmp, mut app) = app_on("a.png");
        apply(
            &mut app,
            &[
                Command::Annotate,
                Command::AnnotateConfirm,
                Command::Back, // no note
                Command::ToggleShape,
                Command::ResizeFrame(Dir::Left),
                Command::AnnotateConfirm,
                Command::Back,
            ],
        );
        let marks = |app: &App| app.annotation.as_ref().unwrap().marks.clone();
        assert_eq!(marks(&app).len(), 2);
        assert!(matches!(
            marks(&app)[1],
            Mark::Frame {
                shape: Shape::Ellipse,
                number: 2,
                ..
            }
        ));
        let _ = app.apply(Command::Undo);
        assert_eq!(marks(&app).len(), 1);
        let _ = app.apply(Command::AnnotateClear);
        assert!(marks(&app).is_empty());
        // Nothing to save.
        let _ = app.apply(Command::AnnotateSave);
        assert!(matches!(app.mode, Mode::Annotate { .. }));
        assert!(message(&app).starts_with("Nothing drawn yet"));
        assert!(!tmp.path().join("a.annotated.png").exists());
    }

    #[test]
    fn esc_asks_before_throwing_marks_away() {
        let (tmp, mut app) = app_on("a.png");
        // Nothing drawn: Esc leaves at once.
        apply(&mut app, &[Command::Annotate, Command::Back]);
        assert!(matches!(app.mode, Mode::Preview));

        apply(
            &mut app,
            &[Command::Annotate, Command::AnnotateConfirm, Command::Back],
        );
        let _ = app.apply(Command::Back);
        assert_eq!(step_of(&app), AnnotateStep::Discard);
        // Any other key keeps drawing.
        let _ = app.apply(Command::Back);
        assert_eq!(step_of(&app), AnnotateStep::Draw);
        apply(&mut app, &[Command::Back, Command::DiscardAnnotation]);
        assert!(matches!(app.mode, Mode::Preview));
        assert!(app.annotation.is_none());
        assert!(!tmp.path().join("a.annotated.png").exists());
    }

    #[test]
    fn a_video_cannot_be_marked_up() {
        let (_tmp, mut app) = app_on("b.mp4");
        let _ = app.apply(Command::Annotate);
        assert!(matches!(app.mode, Mode::Preview));
        assert_eq!(message(&app), NOT_AN_IMAGE.en);
    }

    /// With Kitty the red pen states the cells it draws, and a cell still
    /// maps to the same pixel of the image.
    #[test]
    fn kitty_states_its_cells_and_keeps_the_mapping() {
        use ratatui_image::picker::ProtocolType;
        #[expect(deprecated, reason = "a test: the font size is given")]
        let mut picker = Picker::from_fontsize(ratatui_image::FontSize::new(8, 16));
        picker.set_protocol_type(ProtocolType::Kitty);
        let base = DynamicImage::new_rgb8(640, 160);
        let mut s = Session::new(PathBuf::from("a.png"), false, None, base, picker);
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 20)).unwrap();
        term.draw(|f| s.draw(f, Rect::new(0, 0, 60, 20))).unwrap();
        let rect = s.image_rect().unwrap();
        // 640x160 in 480x320 px: 480x120, 60x8 cells.
        assert_eq!((rect.width, rect.height), (60, 8));
        let buf = term.backend().buffer();
        let all: String = buf
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(all.contains(",c=60,r=8,"), "the cells are stated");
        let placeholders = buf
            .content()
            .iter()
            .filter(|c| c.symbol().contains('\u{10EEEE}'))
            .count();
        assert_eq!(placeholders, 60 * 8);
        // Back from an editor: sent again, not left blank.
        crate::kitty::screen_changed();
        term.draw(|f| s.draw(f, Rect::new(0, 0, 60, 20))).unwrap();
        let again: String = term
            .backend()
            .buffer()
            .content()
            .iter()
            .map(ratatui::buffer::Cell::symbol)
            .collect();
        assert!(again.contains(",c=60,r=8,"), "sent again");
        // Made at the cells' pixels: every stroke sends it again.
        let display = &s.view.as_ref().unwrap().display;
        assert!(display.width() <= 60 * 8 && display.height() <= 8 * 16);
        // The first and last cells are the image's edges.
        let first = s.pixel_at(rect.x, rect.y).unwrap();
        let last = s
            .pixel_at(rect.x + rect.width - 1, rect.y + rect.height - 1)
            .unwrap();
        assert!(first.0 < 11 && first.1 < 11, "{first:?}");
        assert!(last.0 > 629 && last.1 > 149, "{last:?}");
    }

    #[test]
    fn the_mouse_draws_a_line_through_the_cells() {
        let (_tmp, mut app) = app_on("a.png");
        let _ = app.apply(Command::Annotate);
        // Drawn as on a 40 × 10 screen area.
        let backend = ratatui::backend::TestBackend::new(40, 10);
        let mut term = ratatui::Terminal::new(backend).unwrap();
        term.draw(|f| {
            let s = app.annotation.as_mut().unwrap();
            s.draw(f, Rect::new(0, 0, 40, 10));
        })
        .unwrap();
        let rect = app.annotation.as_ref().unwrap().image_rect().unwrap();
        let (left, right) = (rect.x, rect.x + rect.width - 1);
        let row = rect.y + rect.height / 2;
        apply(
            &mut app,
            &[
                Command::PenDown { col: left, row },
                Command::PenDrag { col: right, row },
                // Beyond the image: its edge.
                Command::PenDrag {
                    col: right + 5,
                    row,
                },
                Command::PenUp,
            ],
        );
        let marks = &app.annotation.as_ref().unwrap().marks;
        let Some(Mark::Stroke(points)) = marks.first() else {
            panic!("{marks:?}");
        };
        assert_eq!(points.len(), 2, "{points:?}");
        assert!(points[0].0 < 8 && points[1].0 > 56, "{points:?}");
        // A stroke gets no number: the next frame is ①.
        assert_eq!(next_number(marks), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_of_a_file_denied_to_ai_warns_wherever_it_is_saved() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let secret = tmp.path().join("secret");
        let project = tmp.path().join("project");
        fs::create_dir(&secret).unwrap();
        fs::create_dir(&project).unwrap();
        white(16, 16).save(secret.join("a.png")).unwrap();
        let mut app = App::with_dir(Picker::halfblocks(), secret.clone()).unwrap();
        app.launch_dir = project.clone();
        app.guard.policy = crate::guard::Policy::build(&crate::guard::Sources {
            launch_dir: project.clone(),
            deny: vec![secret.display().to_string()],
            ..Default::default()
        })
        .0;
        assert!(app.guard.policy.denied(&secret.join("a.png")).is_some());
        let _ = app.apply(Command::Open);
        app.preview.wait_idle();
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o555)).unwrap();
        let _ = last_copy();
        apply(
            &mut app,
            &[
                Command::Annotate,
                Command::AnnotateConfirm,
                Command::Back,
                Command::AnnotateSave,
            ],
        );
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o755)).unwrap();
        let saved = if secret.join("a.annotated.png").exists() {
            // Root writes anyway: saved beside the file.
            secret.join("a.annotated.png")
        } else {
            project.join(".kura/annotations/a.annotated.png")
        };
        assert!(saved.exists());
        assert!(last_copy().is_some());
        assert!(
            message(&app).contains(crate::ade::DENIED_WARNING.en),
            "{}",
            message(&app)
        );
    }

    #[cfg(unix)]
    mod herdr {
        use super::*;
        use crate::ade::tests::FakeHerdr;
        use crate::ade::Ade;
        use serde_json::json;

        fn agent(pane: &str, cwd: &Path) -> serde_json::Value {
            json!({"pane_id": pane, "workspace_id": "w1", "tab_id": "w1:t1",
                   "agent": "claude", "cwd": cwd})
        }

        fn sent(fake: &FakeHerdr) -> Vec<String> {
            fake.requests
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r["method"] == "pane.send_text")
                .map(|r| r["params"]["text"].as_str().unwrap().to_string())
                .collect()
        }

        #[test]
        fn the_request_is_typed_into_the_only_agent() {
            let (tmp, mut app) = app_on("a.png");
            let Some(fake) = FakeHerdr::with_agents(json!([agent("w1:p2", tmp.path())])) else {
                return;
            };
            app.agent.ade = Ade::Herdr(fake.env());
            apply(
                &mut app,
                &[
                    Command::Annotate,
                    Command::AnnotateConfirm,
                    Command::InsertChar('x'),
                    Command::AnnotateConfirm,
                    Command::AnnotateSave,
                ],
            );
            assert!(matches!(app.mode, Mode::Preview));
            assert_eq!(
                sent(&fake),
                ["Look at @a.annotated.png and fix the parts marked in red. ① x "]
            );
            assert_eq!(message(&app), "Sent the marked-up image to claude");
        }

        #[test]
        fn several_agents_or_a_denied_file_ask_first() {
            let (tmp, mut app) = app_on("a.png");
            let Some(fake) = FakeHerdr::with_agents(json!([
                agent("w1:p2", tmp.path()),
                agent("w1:p3", tmp.path()),
            ])) else {
                return;
            };
            app.agent.ade = Ade::Herdr(fake.env());
            apply(
                &mut app,
                &[Command::Annotate, Command::AnnotateConfirm, Command::Back],
            );
            let _ = app.apply(Command::AnnotateSave);
            assert!(matches!(
                &app.mode,
                Mode::SendTarget {
                    request: Some(_),
                    ..
                }
            ));
            assert!(sent(&fake).is_empty());
            apply(&mut app, &[Command::MoveDown(1), Command::SendConfirm]);
            // Back to the preview it came from.
            assert!(matches!(app.mode, Mode::Preview));
            assert_eq!(
                sent(&fake),
                ["Look at @a.annotated.png and fix the parts marked in red. "]
            );
            assert_eq!(
                fake.requests.lock().unwrap().last().unwrap()["params"]["pane_id"],
                "w1:p3"
            );
        }
    }
}
