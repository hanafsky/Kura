//! Sharper previews and zoom (#227): how many cells an image takes, which
//! part of it is shown, and how many pixels it is made with.
//!
//! - [`layout`]: the cells, the part of the image (the crop) and its size
//!   on the screen, for a pane, a cell size and a [`Zoom`]. Not zoomed,
//!   the whole image is fitted to the pane and never enlarged (as
//!   ratatui-image's `Resize::Fit` does); zoomed, it is enlarged by the
//!   zoom's factor and only the part that fits is shown.
//! - [`pixels`]: how many pixels to make it with for Kitty, which states
//!   the cells it takes ([`crate::kitty`]) and so can be sent more pixels
//!   than the cells hold: the cells times the cell size times the scale
//!   (`[preview] image_scale`, [`Scale`]), never more than the image has
//!   (unless it can be drawn again finer, a PDF page or a large photo)
//!   and never more than [`crate::kitty::MAX_PIXELS`].
//! - [`auto_scale`]: the scale of `image_scale = "auto"`.

use ratatui::layout::Size;

/// Zoom factors in percent, `+` / `-` step through them.
pub const LEVELS: [u16; 7] = [100, 150, 200, 300, 400, 600, 800];

/// Units of [`Zoom`]'s centre across the image.
pub const CENTER: u32 = 10_000;

/// Largest scale (`image_scale`, and what `auto` picks).
pub const SCALE_MAX: u8 = 4;

/// Cell height `auto` aims for: smaller cells (8x16, the guess of a
/// terminal or multiplexer that does not know) are made with more pixels.
const AUTO_CELL_HEIGHT: u32 = 32;

/// `[preview] image_scale`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Scale {
    /// [`auto_scale`] of the cell size.
    #[default]
    Auto,
    /// 1 to [`SCALE_MAX`] times the cell size.
    Fixed(u8),
}

impl Scale {
    /// The scale for cells of `cell` pixels (width, height).
    pub fn get(self, cell: (u16, u16)) -> u8 {
        match self {
            Scale::Auto => auto_scale(cell),
            Scale::Fixed(n) => n.clamp(1, SCALE_MAX),
        }
    }
}

/// `"auto"`, or a whole number from 1 to [`SCALE_MAX`].
pub fn parse_scale(t: &str) -> Option<Scale> {
    match t.trim() {
        "auto" => Some(Scale::Auto),
        n => n
            .parse::<u8>()
            .ok()
            .filter(|n| (1..=SCALE_MAX).contains(n))
            .map(Scale::Fixed),
    }
}

/// The scale `auto` picks for cells of `cell` pixels: enough that a cell
/// is made with at least [`AUTO_CELL_HEIGHT`] pixels of height, from 1 to
/// [`SCALE_MAX`]. 8x16 (herdr's guess on WSL) gives 2, 6x12 gives 3,
/// 12x32 gives 1.
pub fn auto_scale((_, h): (u16, u16)) -> u8 {
    let h = u32::from(h.max(1));
    let n = AUTO_CELL_HEIGHT.div_ceil(h).clamp(1, u32::from(SCALE_MAX));
    u8::try_from(n).unwrap_or(SCALE_MAX)
}

/// A direction to move the zoomed view in (`H` / `J` / `K` / `L`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pan {
    Left,
    Down,
    Up,
    Right,
}

/// How far a preview is zoomed and where it looks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Zoom {
    /// Index into [`LEVELS`].
    level: u8,
    /// The centre of the view across and down the image, in [`CENTER`]
    /// units (half of it: the middle).
    cx: u32,
    cy: u32,
}

impl Default for Zoom {
    fn default() -> Self {
        Zoom {
            level: 0,
            cx: CENTER / 2,
            cy: CENTER / 2,
        }
    }
}

impl Zoom {
    /// Not zoomed: the whole image.
    pub fn is_whole(self) -> bool {
        self.level == 0
    }

    /// The factor in percent (100 when not zoomed).
    pub fn percent(self) -> u16 {
        LEVELS[usize::from(self.level).min(LEVELS.len() - 1)]
    }

    /// `×1.5`, `×2`.
    pub fn label(self) -> String {
        let p = self.percent();
        if p.is_multiple_of(100) {
            format!("×{}", p / 100)
        } else {
            format!("×{}.{}", p / 100, p % 100 / 10)
        }
    }

    fn factor(self) -> f64 {
        f64::from(self.percent()) / 100.0
    }

    /// One step larger (`+`), None at the largest.
    pub fn zoomed_in(self) -> Option<Zoom> {
        (usize::from(self.level) + 1 < LEVELS.len()).then(|| Zoom {
            level: self.level + 1,
            ..self
        })
    }

    /// One step smaller (`-`), None when not zoomed. Back to the whole
    /// image, the view is in the middle again.
    pub fn zoomed_out(self) -> Option<Zoom> {
        match self.level {
            0 => None,
            1 => Some(Zoom::default()),
            n => Some(Zoom {
                level: n - 1,
                ..self
            }),
        }
    }

    /// The view moved a quarter of what is shown in `dir`, for an image
    /// of `src` pixels in `area` cells of `cell` pixels; it stays inside
    /// the image. Unchanged when not zoomed or already at that edge.
    pub fn panned(self, dir: Pan, src: (u32, u32), area: Size, cell: (u16, u16)) -> Zoom {
        let Some(l) = layout(src, area, cell, self) else {
            return self;
        };
        let step = |shown: u32, total: u32| {
            let frac = f64::from(shown) / f64::from(total.max(1));
            to_u32((frac * f64::from(CENTER) / 4.0).round()).max(1)
        };
        let (sx, sy) = (step(l.crop.w, src.0), step(l.crop.h, src.1));
        let moved = match dir {
            Pan::Left => Zoom {
                cx: self.cx.saturating_sub(sx),
                ..self
            },
            Pan::Right => Zoom {
                cx: self.cx.saturating_add(sx),
                ..self
            },
            Pan::Up => Zoom {
                cy: self.cy.saturating_sub(sy),
                ..self
            },
            Pan::Down => Zoom {
                cy: self.cy.saturating_add(sy),
                ..self
            },
        };
        moved.clamped(src, area, cell)
    }

    /// The centre moved back so that the view stays inside the image.
    pub fn clamped(self, src: (u32, u32), area: Size, cell: (u16, u16)) -> Zoom {
        let Some(l) = layout(src, area, cell, self) else {
            return self;
        };
        let fit = |c: u32, shown: u32, total: u32| {
            let half = f64::from(shown) / f64::from(total.max(1)) * f64::from(CENTER) / 2.0;
            let (lo, hi) = (
                to_u32(half.ceil()),
                to_u32((f64::from(CENTER) - half).floor()),
            );
            if lo >= hi {
                CENTER / 2
            } else {
                c.clamp(lo, hi)
            }
        };
        Zoom {
            cx: fit(self.cx, l.crop.w, src.0),
            cy: fit(self.cy, l.crop.h, src.1),
            ..self
        }
    }
}

/// A rectangle of an image, in its pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Where an image goes in a pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    /// Columns and rows it takes, at most the pane's.
    pub cells: Size,
    /// The part of the image shown.
    pub crop: Crop,
    /// Its size on the screen in pixels of the cells (at most the cells'
    /// pixels; the rest of the cells is left empty).
    pub content: (u32, u32),
}

/// Where an image of `src` pixels goes in `area` cells of `cell` pixels
/// (width, height), zoomed by `zoom`. None when there is no room or no
/// image.
pub fn layout(src: (u32, u32), area: Size, cell: (u16, u16), zoom: Zoom) -> Option<Layout> {
    let (w, h) = src;
    let (cw, ch) = (u32::from(cell.0), u32::from(cell.1));
    // A placement cannot state more cells than Kitty's diacritics tell.
    let most = crate::kitty::max_cells();
    let area = Size::new(area.width.min(most), area.height.min(most));
    if w == 0 || h == 0 || cw == 0 || ch == 0 || area.width == 0 || area.height == 0 {
        return None;
    }
    let aw = f64::from(u32::from(area.width) * cw);
    let ah = f64::from(u32::from(area.height) * ch);
    let (wf, hf) = (f64::from(w), f64::from(h));
    // Screen pixels per image pixel: fitted, never enlarged unless zoomed.
    let fit = (aw / wf).min(ah / hf).min(1.0);
    let f = fit * zoom.factor();
    let shown_w = (wf * f).min(aw);
    let shown_h = (hf * f).min(ah);
    let crop_w = to_u32((shown_w / f).round()).clamp(1, w);
    let crop_h = to_u32((shown_h / f).round()).clamp(1, h);
    let start = |c: u32, size: u32, total: u32| {
        let centre = f64::from(c.min(CENTER)) / f64::from(CENTER) * f64::from(total);
        to_u32((centre - f64::from(size) / 2.0).round().max(0.0)).min(total - size)
    };
    let content = (
        to_u32(shown_w.round()).max(1),
        to_u32(shown_h.round()).max(1),
    );
    let cells = Size::new(
        cells_for(content.0, cw, area.width),
        cells_for(content.1, ch, area.height),
    );
    Some(Layout {
        cells,
        crop: Crop {
            x: start(zoom.cx, crop_w, w),
            y: start(zoom.cy, crop_h, h),
            w: crop_w,
            h: crop_h,
        },
        content,
    })
}

/// Cells of `cell` pixels needed for `px` pixels, at most `max`.
fn cells_for(px: u32, cell: u32, max: u16) -> u16 {
    u16::try_from(px.div_ceil(cell.max(1)))
        .unwrap_or(u16::MAX)
        .clamp(1, max.max(1))
}

/// The pixels an image is made with for Kitty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pixels {
    /// The whole picture sent: exactly the layout's cells times the cell
    /// size times the scale used, so that every terminal shows it alike
    /// (Kitty keeps the proportions inside `c` x `r` cells, herdr
    /// stretches it to them).
    pub canvas: (u32, u32),
    /// The shown part of the image inside it (centred; the rest is
    /// transparent).
    pub content: (u32, u32),
}

/// How many pixels to make `l` with at `scale` for cells of `cell`
/// pixels. `detail`: the pixels the image has for the crop at most
/// (None: as many as wanted, it can be drawn again finer). The scale is
/// lowered so that no more than the image's own pixels are made (but never
/// below 1), and so that the canvas stays within `max_pixels` (below 1 if
/// need be: the terminal enlarges it).
pub fn pixels(
    l: &Layout,
    cell: (u16, u16),
    scale: u8,
    detail: Option<(u32, u32)>,
    max_pixels: u64,
) -> Pixels {
    let mut s = f64::from(scale.max(1));
    if let Some((dw, dh)) = detail {
        let have = (f64::from(dw) / f64::from(l.content.0.max(1)))
            .min(f64::from(dh) / f64::from(l.content.1.max(1)));
        s = s.min(have.max(1.0));
    }
    let base_w = f64::from(u32::from(l.cells.width) * u32::from(cell.0.max(1)));
    let base_h = f64::from(u32::from(l.cells.height) * u32::from(cell.1.max(1)));
    // Precision is not needed: a bound in pixels.
    #[expect(clippy::cast_precision_loss, reason = "a bound of a few million")]
    let room = max_pixels as f64;
    let most = (room / (base_w * base_h)).sqrt();
    s = s.min(most);
    // Rounded down: a canvas a pixel short is fine, one over the limit
    // is not sent.
    let canvas = (
        to_u32((base_w * s).floor()).max(1),
        to_u32((base_h * s).floor()).max(1),
    );
    let content = (
        to_u32((f64::from(l.content.0) * s).round()).clamp(1, canvas.0),
        to_u32((f64::from(l.content.1) * s).round()).clamp(1, canvas.1),
    );
    Pixels { canvas, content }
}

/// `v` (not negative, rounded already) as u32, saturating.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "`as` saturates; callers pass rounded values"
)]
fn to_u32(v: f64) -> u32 {
    v as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    const CELL: (u16, u16) = (10, 20);

    #[test]
    fn a_layout_never_takes_more_cells_than_kitty_can_state() {
        let most = crate::kitty::max_cells();
        let l = layout(
            (100_000, 100_000),
            Size::new(1000, 1000),
            CELL,
            Zoom::default(),
        )
        .unwrap();
        assert!(
            l.cells.width <= most && l.cells.height <= most,
            "{:?}",
            l.cells
        );
        // The crop shown fits those cells.
        assert!(l.content.0 <= u32::from(most) * u32::from(CELL.0));
        assert!(l.content.1 <= u32::from(most) * u32::from(CELL.1));
    }

    #[test]
    fn auto_raises_the_scale_for_small_cells_only() {
        assert_eq!(auto_scale((8, 16)), 2);
        assert_eq!(auto_scale((6, 12)), 3);
        assert_eq!(auto_scale((4, 8)), 4);
        assert_eq!(auto_scale((1, 1)), SCALE_MAX, "never above the largest");
        assert_eq!(auto_scale((12, 32)), 1);
        assert_eq!(auto_scale((20, 40)), 1, "never below 1");
        assert_eq!(auto_scale((0, 0)), SCALE_MAX, "no division by zero");
    }

    #[test]
    fn scale_setting_is_auto_or_1_to_4() {
        assert_eq!(parse_scale("auto"), Some(Scale::Auto));
        assert_eq!(parse_scale(" 3 "), Some(Scale::Fixed(3)));
        for bad in ["0", "5", "-1", "1.5", "", "big"] {
            assert_eq!(parse_scale(bad), None, "{bad}");
        }
        assert_eq!(Scale::Fixed(9).get(CELL), SCALE_MAX);
        assert_eq!(Scale::Auto.get((8, 16)), 2);
    }

    #[test]
    fn whole_image_is_fitted_and_not_enlarged() {
        // 2000x1000 in 40x20 cells of 10x20 (400x400 px): 400x200.
        let l = layout((2000, 1000), Size::new(40, 20), CELL, Zoom::default()).unwrap();
        assert_eq!(l.content, (400, 200));
        assert_eq!(l.cells, Size::new(40, 10));
        assert_eq!(
            l.crop,
            Crop {
                x: 0,
                y: 0,
                w: 2000,
                h: 1000
            }
        );
        // A small image keeps its size.
        let l = layout((50, 30), Size::new(40, 20), CELL, Zoom::default()).unwrap();
        assert_eq!(l.content, (50, 30));
        assert_eq!(l.cells, Size::new(5, 2));
    }

    #[test]
    fn no_room_or_no_image_has_no_layout() {
        let z = Zoom::default();
        assert!(layout((0, 10), Size::new(4, 4), CELL, z).is_none());
        assert!(layout((10, 10), Size::new(0, 4), CELL, z).is_none());
        assert!(layout((10, 10), Size::new(4, 4), (0, 20), z).is_none());
    }

    #[test]
    fn zooming_shows_a_smaller_part_over_more_of_the_pane() {
        let src = (2000, 1000);
        let area = Size::new(40, 20);
        let z2 = Zoom::default().zoomed_in().unwrap().zoomed_in().unwrap();
        assert_eq!(z2.percent(), 200);
        let l = layout(src, area, CELL, z2).unwrap();
        // Enlarged to 800x400: 400x400 of it fits, half the width.
        assert_eq!(l.content, (400, 400));
        assert_eq!(l.cells, Size::new(40, 20));
        assert_eq!(
            l.crop,
            Crop {
                x: 500,
                y: 0,
                w: 1000,
                h: 1000
            }
        );
    }

    #[test]
    fn zoom_steps_stop_at_both_ends() {
        let mut z = Zoom::default();
        assert_eq!(z.zoomed_out(), None);
        let mut steps = 0;
        while let Some(next) = z.zoomed_in() {
            z = next;
            steps += 1;
        }
        assert_eq!(steps, LEVELS.len() - 1);
        assert_eq!(z.percent(), *LEVELS.last().unwrap());
        assert_eq!(z.label(), "×8");
        let back = z.zoomed_out().unwrap();
        assert_eq!(back.label(), "×6");
        assert_eq!(Zoom::default().zoomed_in().unwrap().label(), "×1.5");
    }

    #[test]
    fn panning_stays_inside_the_image() {
        let src = (2000, 1000);
        let area = Size::new(40, 20);
        let mut z = Zoom::default();
        for _ in 0..4 {
            z = z.zoomed_in().unwrap();
        }
        // ×4: 3200x1600 enlarged, 400x400 of it shown.
        for dir in [Pan::Left, Pan::Up, Pan::Right, Pan::Down] {
            let mut p = z;
            for _ in 0..100 {
                p = p.panned(dir, src, area, CELL);
                let l = layout(src, area, CELL, p).unwrap();
                assert!(l.crop.x + l.crop.w <= src.0, "{dir:?} {l:?}");
                assert!(l.crop.y + l.crop.h <= src.1, "{dir:?} {l:?}");
            }
            let l = layout(src, area, CELL, p).unwrap();
            match dir {
                Pan::Left => assert_eq!(l.crop.x, 0),
                Pan::Up => assert_eq!(l.crop.y, 0),
                Pan::Right => assert_eq!(l.crop.x + l.crop.w, src.0),
                Pan::Down => assert_eq!(l.crop.y + l.crop.h, src.1),
            }
        }
        // A step moves the view, and back again.
        let right = z.panned(Pan::Right, src, area, CELL);
        assert_ne!(right, z);
        assert_eq!(right.panned(Pan::Left, src, area, CELL), z);
    }

    #[test]
    fn not_zoomed_does_not_pan() {
        let z = Zoom::default();
        let src = (2000, 1000);
        for dir in [Pan::Left, Pan::Up, Pan::Right, Pan::Down] {
            assert_eq!(z.panned(dir, src, Size::new(40, 20), CELL), z);
        }
    }

    #[test]
    fn zooming_out_keeps_the_view_inside() {
        let src = (2000, 1000);
        let area = Size::new(40, 20);
        let mut z = Zoom::default();
        for _ in 0..6 {
            z = z.zoomed_in().unwrap();
        }
        for _ in 0..50 {
            z = z.panned(Pan::Right, src, area, CELL);
        }
        let out = z.zoomed_out().unwrap().clamped(src, area, CELL);
        let l = layout(src, area, CELL, out).unwrap();
        assert!(l.crop.x + l.crop.w <= src.0);
        assert_eq!(l.crop.x + l.crop.w, src.0, "still at the right edge");
    }

    #[test]
    fn pixels_are_the_cells_times_the_scale() {
        let l = layout((4000, 2000), Size::new(40, 20), CELL, Zoom::default()).unwrap();
        let p = pixels(&l, CELL, 2, None, u64::MAX);
        assert_eq!(p.canvas, (800, 400));
        assert_eq!(p.content, (800, 400));
    }

    #[test]
    fn pixels_never_exceed_what_the_image_has() {
        // 600x300 shown over 400x200: at most 1.5 times.
        let l = layout((600, 300), Size::new(40, 20), CELL, Zoom::default()).unwrap();
        let p = pixels(&l, CELL, 4, Some((600, 300)), u64::MAX);
        assert_eq!(p.content, (600, 300));
        // Smaller than the cells: not below the cells themselves.
        let p = pixels(&l, CELL, 4, Some((100, 50)), u64::MAX);
        assert_eq!(p.canvas, (400, 200));
    }

    #[test]
    fn pixels_stop_at_the_limit() {
        let l = layout((8000, 8000), Size::new(200, 100), CELL, Zoom::default()).unwrap();
        let max = 1_000_000;
        let p = pixels(&l, CELL, 4, None, max);
        let n = u64::from(p.canvas.0) * u64::from(p.canvas.1);
        assert!(n <= max, "{p:?}");
        assert!(n > max * 9 / 10, "not lowered more than needed: {p:?}");
        assert!(p.content.0 <= p.canvas.0 && p.content.1 <= p.canvas.1);
    }
}
