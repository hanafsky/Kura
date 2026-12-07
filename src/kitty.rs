//! Kitty graphics with the cells stated (#227).
//!
//! ratatui-image (11.1) sends an image as a virtual placement (`U=1`)
//! drawn with Unicode placeholders, but does not say how many cells the
//! placement takes. The terminal then divides the image's pixels by the
//! cell size *it* assumes: herdr on WSL assumes 8x16 (ConPTY does not
//! tell it the host's cell size), so an image made for 12x32 cells was
//! shown 1.5 x 2 times too large, its top left corner only.
//!
//! Here the transmission says `c=` (columns) and `r=` (rows), and the
//! placeholders are exactly that grid, so the terminal fits the image to
//! those cells whatever it thinks a cell is. That also lets kura send
//! more pixels than the cells hold ([`crate::zoom`]'s scale) and have the
//! terminal shrink them: a sharper image.
//!
//! The rest follows ratatui-image: raw RGBA (`f=32`, what every Kitty
//! terminal reads), sent once, in front of the first placeholder cell,
//! with `q=2` so that no reply is mixed with the keys on stdin; the
//! image id is in the placeholders' foreground colour (low 24 bits) and
//! a third diacritic (high 8 bits). An image made again (another pane
//! size, a zoom) is sent with the same id, so the terminal replaces it
//! instead of keeping every version.
//!
//! What is sent is bounded ([`MAX_PIXELS`], [`MAX_BYTES`]): a larger image
//! is refused here, and [`crate::zoom::pixels`] lowers the scale so that
//! it never comes to that.
//!
//! An image no longer needed is deleted from the terminal (`a=d,d=I`):
//! [`forget`] when its entry leaves the cache, the preview or the red pen
//! closes, and [`forget_all`] when kura ends. The deletions are written
//! after the next frame ([`flush_forgotten`]).

use std::fmt::Write as _;
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Mutex;

use image::RgbaImage;

use crate::i18n::{tf, Tr};
use ratatui::buffer::{Buffer, CellDiffOption};
use ratatui::layout::{Rect, Size};
use ratatui::style::Color;

/// Most pixels sent for one image (12 MiB of RGBA): the whole image is
/// sent again for every zoom step and move.
pub const MAX_PIXELS: u64 = 3 << 20;
/// Most bytes of one transmission (the escape sequences with the image in
/// base64: a little more than 4/3 of the RGBA bytes).
pub const MAX_BYTES: usize = 18 << 20;

/// The character Kitty reserves for image placeholders.
const PLACEHOLDER: char = '\u{10EEEE}';

/// Base64 characters per chunk (the protocol's limit is 4096).
const CHUNK_CHARS: usize = 4096;

/// A placeholder cell is one column wide, whatever its width looks like.
const UNIT_WIDTH: CellDiffOption = CellDiffOption::ForcedWidth(NonZeroU16::MIN);

/// An image id for a new image, never 0 in the colour. Random, mixed with
/// a counter: that two images (of this kura or of another program in the
/// same terminal) get the same id is not ruled out, only very unlikely.
pub fn new_id() -> u32 {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let base = getrandom::u32().unwrap_or(0x5eed_1234);
    let id = base ^ NEXT.fetch_add(0x9e37_79b9, Ordering::Relaxed);
    if id.trailing_zeros() >= 24 {
        id | 1
    } else {
        id
    }
}

/// An image ready to be drawn with Kitty placeholders over `cells`.
pub struct KittyImage {
    id: u32,
    /// Columns and rows the placement takes (`c=` / `r=`).
    cells: Size,
    /// Its pixels (`s=` / `v=`).
    #[cfg(test)]
    pixels: (u32, u32),
    /// Wrapped for tmux.
    is_tmux: bool,
    /// The [`SCREEN`] it was sent on.
    sent_on: Option<u64>,
    /// The transmission, until it has been drawn once.
    transmit: Option<String>,
}

impl std::fmt::Debug for KittyImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KittyImage")
            .field("id", &self.id)
            .field("cells", &self.cells)
            .finish_non_exhaustive()
    }
}

impl KittyImage {
    /// `img` to be shown over `cells` (at most [`max_cells`] each way),
    /// as image `id`. Inside tmux (`is_tmux`) the sequences are wrapped
    /// for its passthrough. The error says why it is not sent (too many
    /// pixels or bytes).
    pub fn new(img: &RgbaImage, cells: Size, id: u32, is_tmux: bool) -> Result<Self, String> {
        let cells = Size::new(
            cells.width.clamp(1, max_cells()),
            cells.height.clamp(1, max_cells()),
        );
        let transmit = transmit(img, id, cells, is_tmux)?;
        Ok(KittyImage {
            id,
            cells,
            #[cfg(test)]
            pixels: img.dimensions(),
            is_tmux,
            sent_on: None,
            transmit: Some(transmit),
        })
    }

    /// Sent before kura last took the terminal back (from an editor, a
    /// video player): it must be made and sent again.
    pub fn is_stale(&self) -> bool {
        self.sent_on.is_some_and(|on| on != screen())
    }

    /// Its pixels.
    #[cfg(test)]
    pub fn pixels(&self) -> (u32, u32) {
        self.pixels
    }

    /// Columns and rows the image takes.
    pub fn cells(&self) -> Size {
        self.cells
    }

    /// Bytes still held (the transmission, until it is drawn).
    pub fn bytes(&self) -> usize {
        self.transmit.as_ref().map_or(0, String::len)
    }

    /// Draw the placeholders into `area` (the top left part of the grid
    /// when `area` is smaller), with the transmission in front of the
    /// first cell the first time.
    pub fn render(&mut self, area: Rect, buf: &mut Buffer) {
        // Not kept once handed over: the terminal has the image.
        let seq = self.transmit.take();
        if seq.is_some() {
            self.sent_on = Some(screen());
            sent(self.id, self.is_tmux);
        }
        placeholders(area, self.cells, buf, self.id, seq.as_deref());
    }
}

/// Bumped each time kura takes the terminal (back): images sent before
/// are sent again ([`KittyImage::is_stale`]).
#[cfg(not(test))]
static SCREEN: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
thread_local! {
    /// Per test: one test taking the terminal back does not make the
    /// images of another stale.
    static SCREEN: AtomicU64 = const { AtomicU64::new(0) };
}

fn screen() -> u64 {
    #[cfg(not(test))]
    return SCREEN.load(Ordering::Relaxed);
    #[cfg(test)]
    return SCREEN.with(|s| s.load(Ordering::Relaxed));
}

/// kura took the terminal (back) ([`crate::terminal::enter`]).
pub fn screen_changed() {
    #[cfg(not(test))]
    SCREEN.fetch_add(1, Ordering::Relaxed);
    #[cfg(test)]
    SCREEN.with(|s| s.fetch_add(1, Ordering::Relaxed));
}

/// Images sent to the terminal and not deleted yet (id, wrapped for
/// tmux), and those to delete after the next frame.
#[derive(Default)]
struct Images {
    live: Vec<(u32, bool)>,
    gone: Vec<(u32, bool)>,
}

static IMAGES: Mutex<Images> = Mutex::new(Images {
    live: Vec::new(),
    gone: Vec::new(),
});

fn images() -> std::sync::MutexGuard<'static, Images> {
    IMAGES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Image `id` was handed to the terminal.
fn sent(id: u32, is_tmux: bool) {
    let mut images = images();
    if !images.live.iter().any(|&(i, _)| i == id) {
        images.live.push((id, is_tmux));
    }
}

/// Image `id` is not needed any more: deleted from the terminal after the
/// next frame (nothing when it was never sent).
pub fn forget(id: u32) {
    let mut images = images();
    if let Some(i) = images.live.iter().position(|&(i, _)| i == id) {
        let gone = images.live.swap_remove(i);
        images.gone.push(gone);
    }
}

/// Whether image `id` is in the terminal (sent and not forgotten).
#[cfg(test)]
pub fn is_live(id: u32) -> bool {
    images().live.iter().any(|&(i, _)| i == id)
}

/// Every image sent: kura ends. Not waited for: called from the panic
/// hook and on signals too.
pub fn forget_all() {
    if let Ok(mut images) = IMAGES.try_lock() {
        let live = std::mem::take(&mut images.live);
        images.gone.extend(live);
    }
}

/// Write the deletions of the forgotten images to `out` (the terminal).
pub fn flush_forgotten(out: &mut impl std::io::Write) -> std::io::Result<()> {
    // Not waited for: called from the panic hook too.
    let gone = match IMAGES.try_lock() {
        Ok(mut images) => std::mem::take(&mut images.gone),
        Err(_) => return Ok(()),
    };
    if gone.is_empty() {
        return Ok(());
    }
    let mut seq = String::new();
    for (id, is_tmux) in gone {
        seq.push_str(&delete(id, is_tmux));
    }
    out.write_all(seq.as_bytes())?;
    out.flush()
}

/// The sequence deleting image `id` and its data (`a=d,d=I`).
fn delete(id: u32, is_tmux: bool) -> String {
    if is_tmux {
        format!("\x1bPtmux;\x1b\x1b_Ga=d,d=I,i={id},q=2\x1b\x1b\\\x1b\\")
    } else {
        format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\")
    }
}

/// The most cells a placement can take each way: positions are told by
/// diacritics, and the table has this many.
pub fn max_cells() -> u16 {
    u16::try_from(DIACRITICS.len()).unwrap_or(u16::MAX)
}

/// The escape sequences sending `img` as image `id` with a virtual
/// placement of `cells`: `a=T,U=1,f=32,s=,v=,c=,r=` on the first chunk.
pub fn transmit(img: &RgbaImage, id: u32, cells: Size, is_tmux: bool) -> Result<String, String> {
    let (w, h) = img.dimensions();
    let pixels = u64::from(w).saturating_mul(u64::from(h));
    if pixels == 0 {
        return Err(Tr::new("empty image", "空の画像").get().to_string());
    }
    if pixels > MAX_PIXELS {
        return Err(tf!(
            "image too large to send ({w}x{h} pixels; limit {MAX_PIXELS})",
            "送るには大きすぎる画像 ({w}x{h} ピクセル; 上限 {MAX_PIXELS})"
        ));
    }
    let raw = img.as_raw();
    let chunk_bytes = CHUNK_CHARS / 4 * 3;
    let chunks = raw.len().div_ceil(chunk_bytes);
    let (start, escape, end) = if is_tmux {
        ("\x1bPtmux;", "\x1b\x1b", "\x1b\\")
    } else {
        ("", "\x1b", "")
    };
    // Per chunk: the wrapping, `_Gq=2,m=1;` and the base64 text.
    let per_chunk = start.len() + end.len() + 2 * escape.len() + 12 + CHUNK_CHARS;
    let estimate = chunks.saturating_mul(per_chunk).saturating_add(96);
    if estimate > MAX_BYTES {
        return Err(tf!(
            "image too large to send ({estimate} bytes; limit {MAX_BYTES})",
            "送るには大きすぎる画像 ({estimate} バイト; 上限 {MAX_BYTES})"
        ));
    }
    let mut out = String::with_capacity(estimate);
    for (i, chunk) in raw.chunks(chunk_bytes).enumerate() {
        out.push_str(start);
        let _ = write!(out, "{escape}_Gq=2,");
        if i == 0 {
            let _ = write!(
                out,
                "i={id},a=T,U=1,f=32,t=d,s={w},v={h},c={},r={},",
                cells.width, cells.height
            );
        }
        let more = u8::from(i + 1 < chunks);
        let _ = write!(out, "m={more};");
        base64_into(chunk, &mut out);
        let _ = write!(out, "{escape}\\");
        out.push_str(end);
    }
    Ok(out)
}

/// The placeholders of image `id` over `cells`, cut to `area`. The first
/// cell of each row states its row and column (and the id's high byte);
/// the cells after it continue the row, as the protocol allows.
fn placeholders(area: Rect, cells: Size, buf: &mut Buffer, id: u32, mut seq: Option<&str>) {
    let [id_high, r, g, b] = id.to_be_bytes();
    let fg = Color::Rgb(r, g, b);
    let width = area.width.min(cells.width).min(max_cells());
    let height = area.height.min(cells.height).min(max_cells());
    let mut symbol = String::new();
    for y in 0..height {
        for x in 0..width {
            let Some(cell) = buf.cell_mut((area.x.saturating_add(x), area.y.saturating_add(y)))
            else {
                continue;
            };
            symbol.clear();
            if let Some(s) = seq.take() {
                symbol.push_str(s);
            }
            symbol.push(PLACEHOLDER);
            if x == 0 {
                symbol.push(diacritic(y));
                symbol.push(diacritic(0));
                symbol.push(diacritic(u16::from(id_high)));
            }
            cell.set_symbol(&symbol)
                .set_fg(fg)
                .set_diff_option(UNIT_WIDTH);
        }
    }
}

fn diacritic(n: u16) -> char {
    DIACRITICS
        .get(usize::from(n))
        .copied()
        .unwrap_or(DIACRITICS[0])
}

/// Standard base64 (with padding) of `bytes`, appended to `out`.
fn base64_into(bytes: &[u8], out: &mut String) {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    out.reserve(bytes.len().div_ceil(3) * 4);
    for group in bytes.chunks(3) {
        let b = [
            group[0],
            group.get(1).copied().unwrap_or(0),
            group.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let chars = [18, 12, 6, 0].map(|shift| char::from(ALPHABET[((n >> shift) & 63) as usize]));
        let keep = group.len() + 1;
        for (i, c) in chars.into_iter().enumerate() {
            out.push(if i < keep { c } else { '=' });
        }
    }
}

/// From Kitty's `rowcolumn-diacritics.txt`
/// (<https://sw.kovidgoyal.net/kitty/graphics-protocol/#unicode-placeholders>):
/// the n-th one tells row or column n.
static DIACRITICS: [char; 297] = [
    '\u{305}',
    '\u{30D}',
    '\u{30E}',
    '\u{310}',
    '\u{312}',
    '\u{33D}',
    '\u{33E}',
    '\u{33F}',
    '\u{346}',
    '\u{34A}',
    '\u{34B}',
    '\u{34C}',
    '\u{350}',
    '\u{351}',
    '\u{352}',
    '\u{357}',
    '\u{35B}',
    '\u{363}',
    '\u{364}',
    '\u{365}',
    '\u{366}',
    '\u{367}',
    '\u{368}',
    '\u{369}',
    '\u{36A}',
    '\u{36B}',
    '\u{36C}',
    '\u{36D}',
    '\u{36E}',
    '\u{36F}',
    '\u{483}',
    '\u{484}',
    '\u{485}',
    '\u{486}',
    '\u{487}',
    '\u{592}',
    '\u{593}',
    '\u{594}',
    '\u{595}',
    '\u{597}',
    '\u{598}',
    '\u{599}',
    '\u{59C}',
    '\u{59D}',
    '\u{59E}',
    '\u{59F}',
    '\u{5A0}',
    '\u{5A1}',
    '\u{5A8}',
    '\u{5A9}',
    '\u{5AB}',
    '\u{5AC}',
    '\u{5AF}',
    '\u{5C4}',
    '\u{610}',
    '\u{611}',
    '\u{612}',
    '\u{613}',
    '\u{614}',
    '\u{615}',
    '\u{616}',
    '\u{617}',
    '\u{657}',
    '\u{658}',
    '\u{659}',
    '\u{65A}',
    '\u{65B}',
    '\u{65D}',
    '\u{65E}',
    '\u{6D6}',
    '\u{6D7}',
    '\u{6D8}',
    '\u{6D9}',
    '\u{6DA}',
    '\u{6DB}',
    '\u{6DC}',
    '\u{6DF}',
    '\u{6E0}',
    '\u{6E1}',
    '\u{6E2}',
    '\u{6E4}',
    '\u{6E7}',
    '\u{6E8}',
    '\u{6EB}',
    '\u{6EC}',
    '\u{730}',
    '\u{732}',
    '\u{733}',
    '\u{735}',
    '\u{736}',
    '\u{73A}',
    '\u{73D}',
    '\u{73F}',
    '\u{740}',
    '\u{741}',
    '\u{743}',
    '\u{745}',
    '\u{747}',
    '\u{749}',
    '\u{74A}',
    '\u{7EB}',
    '\u{7EC}',
    '\u{7ED}',
    '\u{7EE}',
    '\u{7EF}',
    '\u{7F0}',
    '\u{7F1}',
    '\u{7F3}',
    '\u{816}',
    '\u{817}',
    '\u{818}',
    '\u{819}',
    '\u{81B}',
    '\u{81C}',
    '\u{81D}',
    '\u{81E}',
    '\u{81F}',
    '\u{820}',
    '\u{821}',
    '\u{822}',
    '\u{823}',
    '\u{825}',
    '\u{826}',
    '\u{827}',
    '\u{829}',
    '\u{82A}',
    '\u{82B}',
    '\u{82C}',
    '\u{82D}',
    '\u{951}',
    '\u{953}',
    '\u{954}',
    '\u{F82}',
    '\u{F83}',
    '\u{F86}',
    '\u{F87}',
    '\u{135D}',
    '\u{135E}',
    '\u{135F}',
    '\u{17DD}',
    '\u{193A}',
    '\u{1A17}',
    '\u{1A75}',
    '\u{1A76}',
    '\u{1A77}',
    '\u{1A78}',
    '\u{1A79}',
    '\u{1A7A}',
    '\u{1A7B}',
    '\u{1A7C}',
    '\u{1B6B}',
    '\u{1B6D}',
    '\u{1B6E}',
    '\u{1B6F}',
    '\u{1B70}',
    '\u{1B71}',
    '\u{1B72}',
    '\u{1B73}',
    '\u{1CD0}',
    '\u{1CD1}',
    '\u{1CD2}',
    '\u{1CDA}',
    '\u{1CDB}',
    '\u{1CE0}',
    '\u{1DC0}',
    '\u{1DC1}',
    '\u{1DC3}',
    '\u{1DC4}',
    '\u{1DC5}',
    '\u{1DC6}',
    '\u{1DC7}',
    '\u{1DC8}',
    '\u{1DC9}',
    '\u{1DCB}',
    '\u{1DCC}',
    '\u{1DD1}',
    '\u{1DD2}',
    '\u{1DD3}',
    '\u{1DD4}',
    '\u{1DD5}',
    '\u{1DD6}',
    '\u{1DD7}',
    '\u{1DD8}',
    '\u{1DD9}',
    '\u{1DDA}',
    '\u{1DDB}',
    '\u{1DDC}',
    '\u{1DDD}',
    '\u{1DDE}',
    '\u{1DDF}',
    '\u{1DE0}',
    '\u{1DE1}',
    '\u{1DE2}',
    '\u{1DE3}',
    '\u{1DE4}',
    '\u{1DE5}',
    '\u{1DE6}',
    '\u{1DFE}',
    '\u{20D0}',
    '\u{20D1}',
    '\u{20D4}',
    '\u{20D5}',
    '\u{20D6}',
    '\u{20D7}',
    '\u{20DB}',
    '\u{20DC}',
    '\u{20E1}',
    '\u{20E7}',
    '\u{20E9}',
    '\u{20F0}',
    '\u{2CEF}',
    '\u{2CF0}',
    '\u{2CF1}',
    '\u{2DE0}',
    '\u{2DE1}',
    '\u{2DE2}',
    '\u{2DE3}',
    '\u{2DE4}',
    '\u{2DE5}',
    '\u{2DE6}',
    '\u{2DE7}',
    '\u{2DE8}',
    '\u{2DE9}',
    '\u{2DEA}',
    '\u{2DEB}',
    '\u{2DEC}',
    '\u{2DED}',
    '\u{2DEE}',
    '\u{2DEF}',
    '\u{2DF0}',
    '\u{2DF1}',
    '\u{2DF2}',
    '\u{2DF3}',
    '\u{2DF4}',
    '\u{2DF5}',
    '\u{2DF6}',
    '\u{2DF7}',
    '\u{2DF8}',
    '\u{2DF9}',
    '\u{2DFA}',
    '\u{2DFB}',
    '\u{2DFC}',
    '\u{2DFD}',
    '\u{2DFE}',
    '\u{2DFF}',
    '\u{A66F}',
    '\u{A67C}',
    '\u{A67D}',
    '\u{A6F0}',
    '\u{A6F1}',
    '\u{A8E0}',
    '\u{A8E1}',
    '\u{A8E2}',
    '\u{A8E3}',
    '\u{A8E4}',
    '\u{A8E5}',
    '\u{A8E6}',
    '\u{A8E7}',
    '\u{A8E8}',
    '\u{A8E9}',
    '\u{A8EA}',
    '\u{A8EB}',
    '\u{A8EC}',
    '\u{A8ED}',
    '\u{A8EE}',
    '\u{A8EF}',
    '\u{A8F0}',
    '\u{A8F1}',
    '\u{AAB0}',
    '\u{AAB2}',
    '\u{AAB3}',
    '\u{AAB7}',
    '\u{AAB8}',
    '\u{AABE}',
    '\u{AABF}',
    '\u{AAC1}',
    '\u{FE20}',
    '\u{FE21}',
    '\u{FE22}',
    '\u{FE23}',
    '\u{FE24}',
    '\u{FE25}',
    '\u{FE26}',
    '\u{10A0F}',
    '\u{10A38}',
    '\u{1D185}',
    '\u{1D186}',
    '\u{1D187}',
    '\u{1D188}',
    '\u{1D189}',
    '\u{1D1AA}',
    '\u{1D1AB}',
    '\u{1D1AC}',
    '\u{1D1AD}',
    '\u{1D242}',
    '\u{1D243}',
    '\u{1D244}',
];

#[cfg(test)]
mod tests {
    use super::*;

    fn image(w: u32, h: u32) -> RgbaImage {
        let mut img = RgbaImage::new(w, h);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = image::Rgba([(x * 7 % 256) as u8, (y * 3 % 256) as u8, 0x40, 0xff]);
        }
        img
    }

    /// The first command's keys and values, and the payload of every
    /// chunk put back together and decoded, as a terminal reads them.
    fn read_back(seq: &str) -> (Vec<(String, String)>, Vec<u8>) {
        let mut first = Vec::new();
        let mut payload = String::new();
        for (i, cmd) in seq.split("\x1b_G").skip(1).enumerate() {
            let cmd = cmd.strip_suffix("\x1b\\").expect("ends with ST");
            let (keys, data) = cmd.split_once(';').expect("has a payload");
            let pairs: Vec<(String, String)> = keys
                .split(',')
                .map(|kv| {
                    let (k, v) = kv.split_once('=').unwrap();
                    (k.to_string(), v.to_string())
                })
                .collect();
            if i == 0 {
                first = pairs;
            } else {
                assert!(
                    pairs.iter().all(|(k, _)| k == "m" || k == "q"),
                    "a later chunk has only m and q: {keys}"
                );
            }
            payload.push_str(data);
        }
        (first, base64_decode(&payload))
    }

    fn base64_decode(s: &str) -> Vec<u8> {
        let val = |c: u8| match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("not base64: {c}"),
        };
        let mut out = Vec::new();
        for quad in s.as_bytes().chunks(4) {
            let pad = quad.iter().filter(|&&c| c == b'=').count();
            let mut n = 0u32;
            for &c in quad {
                n = (n << 6) | u32::from(if c == b'=' { 0 } else { val(c) });
            }
            let bytes = n.to_be_bytes();
            out.extend_from_slice(&bytes[1..4 - pad]);
        }
        out
    }

    fn get<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
        pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn the_transmission_states_columns_and_rows() {
        let img = image(240, 120);
        let seq = transmit(&img, 0x0102_0304, Size::new(12, 3), false).unwrap();
        let (first, data) = read_back(&seq);
        assert_eq!(get(&first, "c"), Some("12"));
        assert_eq!(get(&first, "r"), Some("3"));
        assert_eq!(get(&first, "U"), Some("1"), "a virtual placement");
        assert_eq!(get(&first, "a"), Some("T"));
        assert_eq!(get(&first, "q"), Some("2"), "no reply on stdin");
        assert_eq!(get(&first, "f"), Some("32"));
        assert_eq!(get(&first, "s"), Some("240"));
        assert_eq!(get(&first, "v"), Some("120"));
        assert_eq!(get(&first, "i"), Some("16909060"));
        assert_eq!(data, *img.as_raw(), "the payload is the image");
    }

    #[test]
    fn placeholders_cover_exactly_the_stated_cells() {
        let img = image(50, 40);
        let mut k = KittyImage::new(&img, Size::new(5, 2), 0x0aab_bccd, false).unwrap();
        let area = Rect::new(3, 1, 10, 6);
        let mut buf = Buffer::empty(Rect::new(0, 0, 20, 10));
        k.render(area, &mut buf);
        for y in 0..10 {
            for x in 0..20 {
                let sym = buf[(x, y)].symbol();
                let inside = (3..8).contains(&x) && (1..3).contains(&y);
                assert_eq!(sym.contains(PLACEHOLDER), inside, "cell {x},{y}");
                if inside {
                    assert_eq!(buf[(x, y)].fg, Color::Rgb(0xab, 0xbc, 0xcd));
                }
            }
        }
        // The first cell of a row tells its row, column 0 and the id's
        // high byte; the next ones continue the row.
        for row in 0..2u16 {
            let marks: Vec<char> = buf[(3, 1 + row)]
                .symbol()
                .chars()
                .skip_while(|&c| c != PLACEHOLDER)
                .skip(1)
                .collect();
            assert_eq!(marks, vec![diacritic(row), diacritic(0), diacritic(0x0a)]);
            assert_eq!(buf[(4, 1 + row)].symbol(), PLACEHOLDER.to_string());
        }
        // The cells stated are the cells drawn.
        let seq = transmit(&img, 1, k.cells(), false).unwrap();
        let (first, _) = read_back(&seq);
        assert_eq!(get(&first, "c"), Some("5"));
        assert_eq!(get(&first, "r"), Some("2"));
    }

    #[test]
    fn the_image_is_sent_once_in_front_of_the_first_cell() {
        let img = image(20, 20);
        let mut k = KittyImage::new(&img, Size::new(2, 1), 9, false).unwrap();
        assert!(k.bytes() > 0);
        let mut buf = Buffer::empty(Rect::new(0, 0, 4, 2));
        k.render(Rect::new(0, 0, 4, 2), &mut buf);
        assert!(buf[(0, 0)].symbol().starts_with("\x1b_G"));
        assert!(!buf[(1, 0)].symbol().contains('\x1b'));
        assert_eq!(k.bytes(), 0, "not kept once handed over");
        let mut again = Buffer::empty(Rect::new(0, 0, 4, 2));
        k.render(Rect::new(0, 0, 4, 2), &mut again);
        assert!(!again[(0, 0)].symbol().contains('\x1b'), "sent only once");
        assert!(again[(0, 0)].symbol().starts_with(PLACEHOLDER));
    }

    #[test]
    fn a_smaller_area_draws_the_top_left_of_the_grid() {
        let img = image(20, 20);
        let mut k = KittyImage::new(&img, Size::new(6, 4), 9, false).unwrap();
        let mut buf = Buffer::empty(Rect::new(0, 0, 10, 10));
        k.render(Rect::new(0, 0, 2, 3), &mut buf);
        assert!(buf[(1, 2)].symbol().contains(PLACEHOLDER));
        assert!(!buf[(2, 0)].symbol().contains(PLACEHOLDER));
        assert!(!buf[(0, 3)].symbol().contains(PLACEHOLDER));
    }

    #[test]
    fn cells_beyond_the_diacritics_are_cut() {
        let img = image(4, 4);
        let k = KittyImage::new(&img, Size::new(1000, 0), 9, false).unwrap();
        assert_eq!(k.cells(), Size::new(max_cells(), 1));
    }

    #[test]
    fn too_many_pixels_are_not_sent() {
        let side = u32::try_from(MAX_PIXELS.isqrt()).unwrap() + 1;
        let img = RgbaImage::new(side, side);
        assert!(transmit(&img, 1, Size::new(10, 10), false).is_err());
        assert!(KittyImage::new(&img, Size::new(10, 10), 1, false).is_err());
        let ok = RgbaImage::new(side - 1, side - 1);
        assert!(transmit(&ok, 1, Size::new(10, 10), false).is_ok());
    }

    #[test]
    fn the_transmission_stays_within_its_bytes() {
        let side = u32::try_from(MAX_PIXELS.isqrt()).unwrap();
        let img = RgbaImage::new(side, side);
        let seq = transmit(&img, 1, Size::new(10, 10), false).unwrap();
        assert!(seq.len() <= MAX_BYTES, "{}", seq.len());
        // Wrapped for tmux, every escape is doubled: still bounded.
        let seq = transmit(&img, 1, Size::new(10, 10), true).expect("sent through tmux too");
        assert!(seq.len() <= MAX_BYTES);
        assert!(seq.starts_with("\x1bPtmux;\x1b\x1b_G"));
    }

    #[test]
    fn a_sent_image_is_deleted_once_forgotten() {
        let id = new_id();
        let other = new_id();
        let mut k = KittyImage::new(&image(4, 4), Size::new(2, 1), id, false).unwrap();
        // Never sent: nothing to delete.
        forget(other);
        k.render(
            Rect::new(0, 0, 2, 1),
            &mut Buffer::empty(Rect::new(0, 0, 2, 1)),
        );
        forget(id);
        forget(id);
        let mut out = Vec::new();
        flush_forgotten(&mut out).unwrap();
        let out = String::from_utf8(out).unwrap();
        let del = format!("\x1b_Ga=d,d=I,i={id},q=2\x1b\\");
        // Other tests may forget theirs at the same time.
        assert_eq!(out.matches(&del).count(), 1, "{out:?}");
        assert!(!out.contains(&format!("i={other},")));
        // Sent again (through tmux): deleted again when forgotten.
        let mut k = KittyImage::new(&image(4, 4), Size::new(2, 1), id, true).unwrap();
        k.render(
            Rect::new(0, 0, 2, 1),
            &mut Buffer::empty(Rect::new(0, 0, 2, 1)),
        );
        assert!(is_live(id));
        forget(id);
        let mut out = Vec::new();
        flush_forgotten(&mut out).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains(&format!(
            "\x1bPtmux;\x1b\x1b_Ga=d,d=I,i={id},q=2\x1b\x1b\\\x1b\\"
        )));
    }

    #[test]
    fn base64_matches_the_standard() {
        let enc = |b: &[u8]| {
            let mut s = String::new();
            base64_into(b, &mut s);
            s
        };
        assert_eq!(enc(b""), "");
        assert_eq!(enc(b"f"), "Zg==");
        assert_eq!(enc(b"fo"), "Zm8=");
        assert_eq!(enc(b"foo"), "Zm9v");
        assert_eq!(enc(b"foobar"), "Zm9vYmFy");
        assert_eq!(enc(&[0xff, 0xfe, 0x00]), "//4A");
    }

    #[test]
    fn ids_are_never_zero_in_the_colour() {
        for _ in 0..1000 {
            assert_ne!(new_id() & 0x00ff_ffff, 0);
        }
    }
}
