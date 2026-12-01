//! Mouse input: clicks, double clicks, the wheel and dragging the border
//! between the panes, turned into [`Command`]s.
//!
//! Every mouse event goes through [`MouseState::translate`]. It works from
//! a [`ScreenMap`]: where the last draw put the panes and lists, and how
//! far each list was scrolled (see [`crate::ui`]). The geometry is in pure
//! functions ([`split_panes`], [`ratio_at`], [`row_at`],
//! [`cell_to_image_px`]) so that it can be tested without a terminal.
//!
//! The terminal reports the mouse only while kura asks for it
//! ([`crate::terminal::set_mouse`]): off by default, so that a drag
//! selects text in the terminal; `[general] mouse = true` or
//! `KURA_MOUSE=on` turn it on.

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use std::time::{Duration, Instant};

use crate::command::Command;
use crate::mode::{AnnotateStep, Mode, PaneType};

/// `KURA_MOUSE` / `[general] mouse`.
pub const MOUSE_ENV: &str = "KURA_MOUSE";

/// Whether kura takes the mouse: only when the variable or the setting
/// says `on`, `true`, `1` or `yes` (off by default).
pub fn mouse_enabled(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "on" | "true" | "1" | "yes"
        )
    })
}

/// Share of the screen the left pane takes at startup, in thousandths.
pub const EQUAL_RATIO: u16 = 500;
/// The ratio never goes below / above this ([`clamp_ratio`]).
pub const MIN_RATIO: u16 = 100;
pub const MAX_RATIO: u16 = 1000 - MIN_RATIO;
/// How much `{` / `}` change the ratio.
pub const RATIO_STEP: u16 = 50;
/// Narrowest a pane gets (borders included), when the screen is wide
/// enough for two.
pub const MIN_PANE_WIDTH: u16 = 12;
/// Rows the wheel moves in a list or the text viewer.
pub const WHEEL_ROWS: usize = 3;
/// Longest time between the two clicks of a double click.
pub const DOUBLE_CLICK: Duration = Duration::from_millis(500);

/// `ratio` within [`MIN_RATIO`]..=[`MAX_RATIO`].
pub fn clamp_ratio(ratio: u16) -> u16 {
    ratio.clamp(MIN_RATIO, MAX_RATIO)
}

/// `[startup] pane_ratio` (percent of the left pane) as a ratio.
pub fn ratio_from_percent(percent: u16) -> u16 {
    clamp_ratio(percent.saturating_mul(10))
}

/// Width of the left pane in `width` columns at `ratio` thousandths,
/// keeping both panes at least [`MIN_PANE_WIDTH`] wide when they fit.
pub fn left_width(width: u16, ratio: u16) -> u16 {
    let w = u32::from(width);
    let left = ((w * u32::from(ratio.min(1000)) + 500) / 1000) as u16;
    if width < MIN_PANE_WIDTH * 2 {
        return width / 2;
    }
    left.clamp(MIN_PANE_WIDTH, width - MIN_PANE_WIDTH)
}

/// The left and right pane areas of `area` at `ratio` (see [`left_width`]).
/// Used both to draw the panes and to find their border under the mouse.
pub fn split_panes(area: Rect, ratio: u16) -> (Rect, Rect) {
    let left = left_width(area.width, ratio);
    (
        Rect {
            width: left,
            ..area
        },
        Rect {
            x: area.x + left,
            width: area.width - left,
            ..area
        },
    )
}

/// Whether column `x` is on the border between the panes of `area`: the
/// right edge of the left pane or the left edge of the right one.
/// Returns how many columns right of `x` the left pane ends (0 or 1), to
/// keep the border under the mouse while it is dragged ([`ratio_at`]).
pub fn on_border(area: Rect, ratio: u16, x: u16) -> Option<u16> {
    let (left, right) = split_panes(area, ratio);
    if left.width == 0 || right.width == 0 {
        return None;
    }
    if x == right.x - 1 {
        Some(1)
    } else if x == right.x {
        Some(0)
    } else {
        None
    }
}

/// The ratio that puts the end of the left pane `grab` columns right of
/// column `x` (from [`on_border`]): where the border goes when dragged to
/// `x`.
pub fn ratio_at(area: Rect, x: u16, grab: u16) -> u16 {
    if area.width == 0 {
        return EQUAL_RATIO;
    }
    let left = (x.saturating_sub(area.x) + grab).clamp(1, area.width.saturating_sub(1).max(1));
    let w = u32::from(area.width);
    clamp_ratio(((u32::from(left) * 1000 + w / 2) / w) as u16)
}

/// The row of a bordered list drawn in `area` that is at `(x, y)`:
/// `offset` rows are scrolled off the top, `len` rows in all. `None` on
/// the border or below the last row.
pub fn row_at(area: Rect, offset: usize, len: usize, x: u16, y: u16) -> Option<usize> {
    let inside =
        x > area.x && x + 1 < area.x + area.width && y > area.y && y + 1 < area.y + area.height;
    if !inside {
        return None;
    }
    let row = offset + usize::from(y - area.y - 1);
    (row < len).then_some(row)
}

/// Whether `(x, y)` is inside `area`.
pub fn contains(area: Rect, x: u16, y: u16) -> bool {
    x >= area.x && x < area.x + area.width && y >= area.y && y < area.y + area.height
}

/// The pixel of an image under the cell `(col, row)`: the image is
/// `image_px` pixels, drawn (fitted) into `image` cells. `None` outside it.
/// The centre of the cell is taken. For the red pen ([`crate::annotate`]).
pub fn cell_to_image_px(
    image: Rect,
    image_px: (u32, u32),
    col: u16,
    row: u16,
) -> Option<(u32, u32)> {
    if !contains(image, col, row) {
        return None;
    }
    let to_px = |cell: u16, start: u16, cells: u16, px: u32| {
        let half_cells = 2 * u32::from(cell - start) + 1;
        ((u64::from(half_cells) * u64::from(px)) / (2 * u64::from(cells))) as u32
    };
    Some((
        to_px(col, image.x, image.width, image_px.0),
        to_px(row, image.y, image.height, image_px.1),
    ))
}

/// [`cell_to_image_px`] for a position in screen pixels, as terminals
/// with SGR-Pixels (mode 1016) report it: `cell_px` is the size of a cell
/// (width, height) in pixels.
/// Not used yet: the red pen takes cells (see [`crate::annotate`]).
#[allow(dead_code)]
pub fn screen_px_to_image_px(
    image: Rect,
    image_px: (u32, u32),
    cell_px: (u16, u16),
    px: (u32, u32),
) -> Option<(u32, u32)> {
    let (cw, ch) = (u32::from(cell_px.0), u32::from(cell_px.1));
    if cw == 0 || ch == 0 || image.width == 0 || image.height == 0 {
        return None;
    }
    let x0 = u32::from(image.x) * cw;
    let y0 = u32::from(image.y) * ch;
    let (w, h) = (u32::from(image.width) * cw, u32::from(image.height) * ch);
    if px.0 < x0 || px.1 < y0 || px.0 >= x0 + w || px.1 >= y0 + h {
        return None;
    }
    let scale = |d: u32, total: u32, size: u32| {
        ((u64::from(d) * u64::from(size)) / u64::from(total)) as u32
    };
    Some((
        scale(px.0 - x0, w, image_px.0),
        scale(px.1 - y0, h, image_px.1),
    ))
}

/// A list drawn on the screen, for finding the row under the mouse.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListArea {
    /// The list with its borders.
    pub area: Rect,
    /// Rows scrolled off the top at the last draw.
    pub offset: usize,
    /// Rows in all.
    pub len: usize,
}

impl ListArea {
    pub fn row_at(&self, x: u16, y: u16) -> Option<usize> {
        row_at(self.area, self.offset, self.len, x, y)
    }
}

/// Where the last draw put what the mouse can point at. Filled by
/// [`crate::ui::ui`] on every draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScreenMap {
    /// The area shared by the two panes, when they are side by side (not
    /// in the full-screen viewer or the plan).
    pub split: Option<Rect>,
    /// File lists of the left and right panes, where they are shown.
    pub left: Option<ListArea>,
    pub right: Option<ListArea>,
    /// The list of the current mode (`A`, `W`, `S`, `H`, `B`, `z`, `:`,
    /// `=`, the sort menu, the agent choice, the plan's steps).
    pub list: Option<ListArea>,
    /// The preview: the `P` pane preview or the `Enter` gallery.
    pub preview: Option<Rect>,
    /// The image under the red pen ([`crate::annotate`]).
    pub annotate: Option<Rect>,
}

/// What a mouse event does.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MouseAction {
    pub commands: Vec<Command>,
    /// Then act as if `Enter` was pressed (a double click).
    pub enter: bool,
}

impl MouseAction {
    fn of(cmd: Command) -> Option<Self> {
        Some(MouseAction {
            commands: vec![cmd],
            enter: false,
        })
    }
}

/// What a click landed on, to tell a double click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Pane(PaneType, usize),
    Row(usize),
}

/// Mouse state between events: the last click (for double clicks) and the
/// pane border being dragged.
#[derive(Debug, Default)]
pub struct MouseState {
    last_click: Option<(Instant, Target)>,
    /// Columns from the mouse to the end of the left pane, while dragging.
    drag: Option<u16>,
    /// The red pen is drawing a line (the button went down on the image).
    pen: bool,
}

impl MouseState {
    /// Turn a mouse event into what it does, given the last draw (`map`),
    /// the mode, the active pane, the pane ratio and whether the preview
    /// shows a document with more than one page. `now` is the time of the
    /// event.
    pub fn translate(
        &mut self,
        map: &ScreenMap,
        mode: &Mode,
        ratio: u16,
        pages: bool,
        ev: MouseEvent,
        now: Instant,
    ) -> Option<MouseAction> {
        let (x, y) = (ev.column, ev.row);
        if let Mode::Annotate { step } = mode {
            return self.pen(map, step, ev);
        }
        // Typing a name or answering a question: the mouse waits.
        let blocked = matches!(
            mode,
            Mode::Search { .. }
                | Mode::Rename { .. }
                | Mode::MakeDir { .. }
                | Mode::Pattern { .. }
                | Mode::ConfirmDelete { .. }
                | Mode::PasteConflict { .. }
                | Mode::ConfirmTransfer { .. }
                | Mode::ConfirmQuit { .. }
                | Mode::ConfirmReload { .. }
                | Mode::ConfirmUndo { .. }
                | Mode::ConfirmBulkRename { .. }
        );
        if blocked {
            self.drag = None;
            return None;
        }
        match ev.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                // A row of a list (the sort menu and the agent choice lie over
                // the border) wins over the border.
                let on_row = map.list.and_then(|l| l.row_at(x, y)).is_some();
                if let Some(split) = map.split.filter(|_| !on_row) {
                    if let Some(grab) = on_border(split, ratio, x).filter(|_| contains(split, x, y))
                    {
                        self.drag = Some(grab);
                        self.last_click = None;
                        return None;
                    }
                }
                self.click(map, mode, x, y, now)
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                let (grab, split) = (self.drag?, map.split?);
                let to = ratio_at(split, x, grab);
                (to != ratio).then(|| MouseAction::of(Command::SetPaneRatio(to)))?
            }
            MouseEventKind::Up(MouseButton::Left) => {
                self.drag = None;
                None
            }
            MouseEventKind::ScrollDown => Self::wheel(map, mode, pages, x, y, true),
            MouseEventKind::ScrollUp => Self::wheel(map, mode, pages, x, y, false),
            _ => None,
        }
    }

    /// The red pen: a left drag that starts on the image draws a line.
    /// Nothing else, and nothing while a note is typed or a question is
    /// asked.
    fn pen(&mut self, map: &ScreenMap, step: &AnnotateStep, ev: MouseEvent) -> Option<MouseAction> {
        if *step != AnnotateStep::Draw {
            self.pen = false;
            return None;
        }
        let (col, row) = (ev.column, ev.row);
        match ev.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let on_image = map.annotate.is_some_and(|r| contains(r, col, row));
                self.pen = on_image;
                on_image.then(|| MouseAction::of(Command::PenDown { col, row }))?
            }
            MouseEventKind::Drag(MouseButton::Left) if self.pen => {
                MouseAction::of(Command::PenDrag { col, row })
            }
            MouseEventKind::Up(MouseButton::Left) if self.pen => {
                self.pen = false;
                MouseAction::of(Command::PenUp)
            }
            _ => None,
        }
    }

    fn click(
        &mut self,
        map: &ScreenMap,
        mode: &Mode,
        x: u16,
        y: u16,
        now: Instant,
    ) -> Option<MouseAction> {
        let (target, cmd) = if let Some(row) = map.list.and_then(|l| l.row_at(x, y)) {
            (Some(Target::Row(row)), Command::SelectRow(row))
        } else if matches!(mode, Mode::Filer) {
            let (pane, list) = [(PaneType::Left, map.left), (PaneType::Right, map.right)]
                .into_iter()
                .find_map(|(p, l)| l.filter(|l| contains(l.area, x, y)).map(|l| (p, l)))?;
            let row = list.row_at(x, y);
            (
                row.map(|r| Target::Pane(pane, r)),
                Command::ClickPane { pane, row },
            )
        } else {
            self.last_click = None;
            return None;
        };
        let double = target.is_some()
            && self.last_click.is_some_and(|(t, last)| {
                Some(last) == target && now.duration_since(t) <= DOUBLE_CLICK
            });
        // A third click starts again.
        self.last_click = if double {
            None
        } else {
            target.map(|t| (now, t))
        };
        // `Enter` on the plan carries it out: a double click only chooses
        // the row there.
        let enter = double && !matches!(mode, Mode::Plan | Mode::SendTarget { .. });
        Some(MouseAction {
            commands: vec![cmd],
            enter,
        })
    }

    fn wheel(
        map: &ScreenMap,
        mode: &Mode,
        pages: bool,
        x: u16,
        y: u16,
        down: bool,
    ) -> Option<MouseAction> {
        let rows = |n: usize| {
            if down {
                Command::MoveDown(n)
            } else {
                Command::MoveUp(n)
            }
        };
        let cmd = match mode {
            // The previous / next image, or page of a document.
            Mode::Preview if pages => {
                if down {
                    Command::PageDown(1)
                } else {
                    Command::PageUp(1)
                }
            }
            Mode::Preview => rows(1),
            // Over the `P` preview: the previous / next entry.
            Mode::Filer if map.preview.is_some_and(|p| contains(p, x, y)) => rows(1),
            Mode::Filer => {
                let pane = [(PaneType::Left, map.left), (PaneType::Right, map.right)]
                    .into_iter()
                    .find_map(|(p, l)| l.filter(|l| contains(l.area, x, y)).map(|_| p))?;
                Command::ScrollPane {
                    pane,
                    rows: WHEEL_ROWS,
                    down,
                }
            }
            Mode::Sort { .. } | Mode::SendTarget { .. } => rows(1),
            _ => rows(WHEEL_ROWS),
        };
        MouseAction::of(cmd)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    fn ev(kind: MouseEventKind, x: u16, y: u16) -> MouseEvent {
        MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        }
    }

    fn down(x: u16, y: u16) -> MouseEvent {
        ev(MouseEventKind::Down(MouseButton::Left), x, y)
    }

    #[test]
    fn the_red_pen_draws_only_from_the_image() {
        let t = Instant::now();
        let map = ScreenMap {
            annotate: Some(Rect::new(45, 2, 30, 8)),
            ..two_panes()
        };
        let draw = Mode::Annotate {
            step: AnnotateStep::Draw,
        };
        let mut m = MouseState::default();
        let cmds = |a: Option<MouseAction>| a.map(|a| a.commands).unwrap_or_default();
        // Outside the image (on the file list): nothing, not even a drag.
        assert!(m
            .translate(&map, &draw, 500, false, down(5, 3), t)
            .is_none());
        let drag = |x, y| ev(MouseEventKind::Drag(MouseButton::Left), x, y);
        let up = |x, y| ev(MouseEventKind::Up(MouseButton::Left), x, y);
        assert!(m
            .translate(&map, &draw, 500, false, drag(50, 3), t)
            .is_none());
        assert_eq!(
            cmds(m.translate(&map, &draw, 500, false, down(46, 3), t)),
            [Command::PenDown { col: 46, row: 3 }]
        );
        // The line goes on outside the image (drawn at its edge).
        assert_eq!(
            cmds(m.translate(&map, &draw, 500, false, drag(79, 3), t)),
            [Command::PenDrag { col: 79, row: 3 }]
        );
        assert_eq!(
            cmds(m.translate(&map, &draw, 500, false, up(79, 3), t)),
            [Command::PenUp]
        );
        assert!(m
            .translate(&map, &draw, 500, false, drag(50, 3), t)
            .is_none());
        // The wheel does nothing; nor does the mouse while a note is typed.
        let wheel = ev(MouseEventKind::ScrollDown, 50, 3);
        assert!(m.translate(&map, &draw, 500, false, wheel, t).is_none());
        let note = Mode::Annotate {
            step: AnnotateStep::Note {
                buffer: String::new(),
            },
        };
        assert!(m
            .translate(&map, &note, 500, false, down(46, 3), t)
            .is_none());
    }

    /// Two panes of 40 columns side by side, 12 rows high from row 1.
    fn two_panes() -> ScreenMap {
        let split = Rect::new(0, 1, 80, 12);
        let (l, r) = split_panes(split, EQUAL_RATIO);
        ScreenMap {
            split: Some(split),
            left: Some(ListArea {
                area: l,
                offset: 0,
                len: 5,
            }),
            right: Some(ListArea {
                area: r,
                offset: 3,
                len: 30,
            }),
            ..ScreenMap::default()
        }
    }

    #[test]
    fn mouse_is_off_unless_turned_on() {
        assert!(!mouse_enabled(None));
        assert!(!mouse_enabled(Some("")));
        for on in ["on", "ON", "true", "1", "yes", " on "] {
            assert!(mouse_enabled(Some(on)), "{on}");
        }
        for off in ["off", "false", "0", "no", "maybe"] {
            assert!(!mouse_enabled(Some(off)), "{off}");
        }
    }

    #[test]
    fn panes_split_by_the_ratio_with_a_minimum_width() {
        assert_eq!(left_width(80, 500), 40);
        assert_eq!(left_width(81, 500), 41);
        assert_eq!(left_width(100, 300), 30);
        // Not narrower than the minimum on either side.
        assert_eq!(left_width(100, 50), MIN_PANE_WIDTH);
        assert_eq!(left_width(100, 990), 100 - MIN_PANE_WIDTH);
        // Too narrow for two minimum panes: halves.
        assert_eq!(left_width(20, 900), 10);
        let (l, r) = split_panes(Rect::new(2, 1, 100, 10), 300);
        assert_eq!(l, Rect::new(2, 1, 30, 10));
        assert_eq!(r, Rect::new(32, 1, 70, 10));
    }

    #[test]
    fn the_ratio_keeps_the_proportions_after_a_resize() {
        for width in [60, 120, 200] {
            let (l, r) = split_panes(Rect::new(0, 0, width, 5), 250);
            assert_eq!(l.width, width / 4);
            assert_eq!(l.width + r.width, width);
        }
    }

    #[test]
    fn dragging_the_border_follows_the_mouse() {
        let area = Rect::new(0, 1, 100, 10);
        // The border is the last column of the left pane and the first of
        // the right one.
        assert_eq!(on_border(area, 500, 49), Some(1));
        assert_eq!(on_border(area, 500, 50), Some(0));
        assert_eq!(on_border(area, 500, 48), None);
        assert_eq!(on_border(area, 500, 51), None);
        // Grabbed on the left pane's edge and moved to column 29: the left
        // pane ends at column 29, 30 wide.
        let r = ratio_at(area, 29, 1);
        assert_eq!(left_width(100, r), 30);
        // Grabbed on the right pane's edge: it starts at the mouse.
        let r = ratio_at(area, 70, 0);
        assert_eq!(split_panes(area, r).1.x, 70);
        // Not past the limits.
        assert_eq!(ratio_at(area, 0, 0), MIN_RATIO);
        assert_eq!(ratio_at(area, 99, 1), MAX_RATIO);
        // With an offset area and an odd width it rounds back exactly.
        let area = Rect::new(5, 0, 137, 3);
        for x in 25..115 {
            let r = ratio_at(area, x, 1);
            assert_eq!(area.x + left_width(137, r) - 1, x, "x = {x}");
        }
    }

    #[test]
    fn row_under_the_mouse_skips_the_border_and_the_scrolled_rows() {
        let area = Rect::new(10, 2, 20, 6); // 4 rows inside
        assert_eq!(row_at(area, 0, 10, 11, 3), Some(0));
        assert_eq!(row_at(area, 0, 10, 28, 6), Some(3));
        assert_eq!(row_at(area, 5, 10, 15, 4), Some(6));
        // Borders.
        assert_eq!(row_at(area, 0, 10, 10, 3), None);
        assert_eq!(row_at(area, 0, 10, 29, 3), None);
        assert_eq!(row_at(area, 0, 10, 15, 2), None);
        assert_eq!(row_at(area, 0, 10, 15, 7), None);
        // Below the last row.
        assert_eq!(row_at(area, 0, 2, 15, 5), None);
        assert_eq!(row_at(area, 0, 10, 15, 50), None);
    }

    #[test]
    fn image_pixels_under_a_cell() {
        let image = Rect::new(10, 5, 20, 10);
        assert_eq!(cell_to_image_px(image, (400, 300), 10, 5), Some((10, 15)));
        assert_eq!(
            cell_to_image_px(image, (400, 300), 29, 14),
            Some((390, 285))
        );
        assert_eq!(cell_to_image_px(image, (400, 300), 9, 5), None);
        assert_eq!(cell_to_image_px(image, (400, 300), 30, 5), None);
        // In screen pixels, with 8x16 cells.
        let px = |x, y| screen_px_to_image_px(image, (400, 300), (8, 16), (x, y));
        assert_eq!(px(80, 80), Some((0, 0)));
        assert_eq!(px(80 + 159, 80 + 159), Some((397, 298)));
        assert_eq!(px(79, 80), None);
        assert_eq!(px(80 + 160, 80), None);
        assert_eq!(
            screen_px_to_image_px(image, (400, 300), (0, 16), (80, 80)),
            None
        );
    }

    #[test]
    fn click_switches_the_pane_and_moves_the_cursor() {
        let map = two_panes();
        let mut m = MouseState::default();
        let now = Instant::now();
        let act = m.translate(&map, &Mode::Filer, 500, false, down(45, 3), now);
        assert_eq!(
            act.unwrap().commands,
            [Command::ClickPane {
                pane: PaneType::Right,
                row: Some(4)
            }]
        );
        // Below the last entry: only the pane.
        let act = m.translate(&map, &Mode::Filer, 500, false, down(5, 10), now);
        assert_eq!(
            act.unwrap().commands,
            [Command::ClickPane {
                pane: PaneType::Left,
                row: None
            }]
        );
        // The header and status line do nothing.
        assert_eq!(
            m.translate(&map, &Mode::Filer, 500, false, down(5, 0), now),
            None
        );
    }

    #[test]
    fn double_click_acts_as_enter() {
        let map = two_panes();
        let mut m = MouseState::default();
        let t0 = Instant::now();
        let first = m
            .translate(&map, &Mode::Filer, 500, false, down(5, 2), t0)
            .unwrap();
        assert!(!first.enter);
        let second = m
            .translate(
                &map,
                &Mode::Filer,
                500,
                false,
                down(6, 2),
                t0 + Duration::from_millis(200),
            )
            .unwrap();
        assert!(second.enter);
        // A third click starts a new one.
        let third = m
            .translate(
                &map,
                &Mode::Filer,
                500,
                false,
                down(6, 2),
                t0 + Duration::from_millis(300),
            )
            .unwrap();
        assert!(!third.enter);
        // Too slow, or on another row: two clicks.
        let late = m
            .translate(
                &map,
                &Mode::Filer,
                500,
                false,
                down(6, 2),
                t0 + Duration::from_secs(2),
            )
            .unwrap();
        assert!(!late.enter);
        let t1 = t0 + Duration::from_secs(10);
        m.translate(&map, &Mode::Filer, 500, false, down(6, 2), t1);
        let other = m
            .translate(
                &map,
                &Mode::Filer,
                500,
                false,
                down(6, 3),
                t1 + Duration::from_millis(100),
            )
            .unwrap();
        assert!(!other.enter);
    }

    #[test]
    fn clicks_in_a_list_choose_the_row_and_never_run_a_plan() {
        let map = ScreenMap {
            list: Some(ListArea {
                area: Rect::new(0, 1, 40, 10),
                offset: 2,
                len: 20,
            }),
            ..two_panes()
        };
        let mut m = MouseState::default();
        let t = Instant::now();
        let mode = Mode::Commands { selected: 0 };
        let act = m.translate(&map, &mode, 500, false, down(3, 4), t).unwrap();
        assert_eq!(act.commands, [Command::SelectRow(4)]);
        let act = m
            .translate(
                &map,
                &mode,
                500,
                false,
                down(3, 4),
                t + Duration::from_millis(100),
            )
            .unwrap();
        assert!(act.enter);
        // On the plan a double click only chooses.
        let mut m = MouseState::default();
        m.translate(&map, &Mode::Plan, 500, false, down(3, 4), t);
        let act = m
            .translate(
                &map,
                &Mode::Plan,
                500,
                false,
                down(3, 4),
                t + Duration::from_millis(100),
            )
            .unwrap();
        assert_eq!(act.commands, [Command::SelectRow(4)]);
        assert!(!act.enter);
        // Outside the list, the other pane does nothing.
        assert_eq!(m.translate(&map, &mode, 500, false, down(60, 4), t), None);
    }

    #[test]
    fn dialogs_and_text_input_ignore_the_mouse() {
        let map = two_panes();
        let mut m = MouseState::default();
        let t = Instant::now();
        for mode in [
            Mode::Search {
                query: String::new(),
            },
            Mode::ConfirmDelete {
                items: vec![],
                kind: crate::delete_confirm::DeleteKind::Normal,
            },
        ] {
            assert_eq!(m.translate(&map, &mode, 500, false, down(45, 3), t), None);
            let wheel = ev(MouseEventKind::ScrollDown, 45, 3);
            assert_eq!(m.translate(&map, &mode, 500, false, wheel, t), None);
        }
    }

    #[test]
    fn a_menu_over_the_border_takes_the_click() {
        // The sort menu, centred, lies over the border (columns 39 and 40).
        let map = ScreenMap {
            list: Some(ListArea {
                area: Rect::new(24, 3, 32, 9),
                offset: 0,
                len: 7,
            }),
            ..two_panes()
        };
        let mut m = MouseState::default();
        let t = Instant::now();
        let mode = Mode::Sort { selected: 0 };
        for x in [39, 40] {
            let act = m.translate(
                &map,
                &mode,
                500,
                false,
                down(x, 5),
                t + Duration::from_secs(u64::from(x)),
            );
            assert_eq!(act.unwrap().commands, [Command::SelectRow(1)]);
            let drag = ev(MouseEventKind::Drag(MouseButton::Left), 20, 5);
            assert_eq!(m.translate(&map, &mode, 500, false, drag, t), None);
        }
    }

    #[test]
    fn dragging_the_border_sets_the_ratio() {
        let map = two_panes();
        let mut m = MouseState::default();
        let t = Instant::now();
        // Grab the right pane's left edge (column 40).
        assert_eq!(
            m.translate(&map, &Mode::Filer, 500, false, down(40, 5), t),
            None
        );
        let drag = ev(MouseEventKind::Drag(MouseButton::Left), 20, 5);
        let act = m
            .translate(&map, &Mode::Filer, 500, false, drag, t)
            .unwrap();
        assert_eq!(act.commands, [Command::SetPaneRatio(250)]);
        // Not moved: nothing to do.
        let same = ev(MouseEventKind::Drag(MouseButton::Left), 20, 5);
        assert_eq!(m.translate(&map, &Mode::Filer, 250, false, same, t), None);
        let up = ev(MouseEventKind::Up(MouseButton::Left), 20, 5);
        assert_eq!(m.translate(&map, &Mode::Filer, 250, false, up, t), None);
        // After the release a drag does nothing.
        let drag = ev(MouseEventKind::Drag(MouseButton::Left), 30, 5);
        assert_eq!(m.translate(&map, &Mode::Filer, 250, false, drag, t), None);
        // No panes side by side (the full-screen viewer): no border.
        let viewer = ScreenMap::default();
        assert_eq!(
            m.translate(&viewer, &Mode::Filer, 500, false, down(40, 5), t),
            None
        );
        let drag = ev(MouseEventKind::Drag(MouseButton::Left), 30, 5);
        assert_eq!(
            m.translate(&viewer, &Mode::Filer, 500, false, drag, t),
            None
        );
    }

    #[test]
    fn the_wheel_scrolls_what_is_under_it() {
        let map = ScreenMap {
            preview: Some(Rect::new(40, 1, 40, 12)),
            ..two_panes()
        };
        let mut m = MouseState::default();
        let t = Instant::now();
        let wheel = |down: bool, x| {
            ev(
                if down {
                    MouseEventKind::ScrollDown
                } else {
                    MouseEventKind::ScrollUp
                },
                x,
                5,
            )
        };
        let cmds = |m: &mut MouseState, mode: &Mode, pages, e| {
            m.translate(&map, mode, 500, pages, e, t)
                .map(|a| a.commands)
        };
        assert_eq!(
            cmds(&mut m, &Mode::Filer, false, wheel(true, 5)),
            Some(vec![Command::ScrollPane {
                pane: PaneType::Left,
                rows: WHEEL_ROWS,
                down: true
            }])
        );
        // Over the `P` preview: the next entry.
        assert_eq!(
            cmds(&mut m, &Mode::Filer, false, wheel(false, 50)),
            Some(vec![Command::MoveUp(1)])
        );
        // The gallery: the next file, or the next page of a document.
        assert_eq!(
            cmds(&mut m, &Mode::Preview, false, wheel(true, 50)),
            Some(vec![Command::MoveDown(1)])
        );
        assert_eq!(
            cmds(&mut m, &Mode::Preview, true, wheel(true, 50)),
            Some(vec![Command::PageDown(1)])
        );
        assert_eq!(
            cmds(&mut m, &Mode::Preview, true, wheel(false, 50)),
            Some(vec![Command::PageUp(1)])
        );
        // Lists and the viewer scroll a few rows.
        assert_eq!(
            cmds(
                &mut m,
                &Mode::Commands { selected: 0 },
                false,
                wheel(true, 5)
            ),
            Some(vec![Command::MoveDown(WHEEL_ROWS)])
        );
        assert_eq!(
            cmds(&mut m, &Mode::Sort { selected: 0 }, false, wheel(true, 5)),
            Some(vec![Command::MoveDown(1)])
        );
    }
}
