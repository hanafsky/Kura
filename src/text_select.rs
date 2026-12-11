//! Choosing text with the mouse and copying it (#247): in the text
//! preview (`P`) and the text viewer (`Enter`, the diff `D`), when kura
//! takes the mouse (`[general] mouse = true`).
//!
//! - Pressing the left button on the text and moving it chooses the
//!   characters between where it went down and where it is, across rows
//!   and lines; they are shown reversed. Letting go copies them the way
//!   `t` copies names ([`crate::clipboard::copy_text_for`]). A move of
//!   less than [`crate::mouse::SELECT_CELLS`] is a click, as before (it
//!   does nothing on the text).
//! - Which characters are under a cell is worked out from the same layout
//!   the text is drawn with ([`crate::text_view::visible_sources`]): the
//!   wrapping, the line numbers and the hanging indent of rendered
//!   Markdown are not part of what is copied. A cell on either half of a
//!   wide character means the whole character; a combining mark goes with
//!   the character before it. The spaces a wrap of rendered Markdown hides
//!   are copied; a line break is copied between lines. Characters with no
//!   cell on the screen (a tab: the text views do not expand tabs) are
//!   copied when they lie inside the choice.
//! - What is copied is the text as it is (not made harmless); the reversed
//!   cells are the cells as drawn. A control, direction or unseen character is
//!   drawn as a mark ([`text_view::mark`]): its cells choose the character
//!   itself, and the characters after it are chosen where they are drawn.
//! - A choice belongs to one view of one document ([`TextView`]: where it
//!   was drawn, how far it was scrolled and [`TextDoc::id`]). When the view
//!   changes (scrolled, the next entry, read again, `m`, a resize), the
//!   choice is dropped and nothing is copied: an old choice never copies
//!   new text. A key press drops it too.
//! - At most [`MAX_BYTES`] are copied; a longer choice is not copied at
//!   all, and the status line says so. A row of the screen holds any
//!   number of characters with no width, so the screen does not limit it.
//! - There is no scrolling while choosing: the choice stops at the edge of
//!   the view.

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};
use unicode_width::UnicodeWidthChar;

use crate::app::App;
use crate::i18n::tt;
use crate::mode::Mode;
use crate::text_view::{self, PreviewContent, RowSource, TextDoc};

/// Most bytes of text copied at once. OSC 52 carries the text in base64
/// (4/3 as long), and some terminals take no more than about 100 KB of it
/// (hterm, for one); 64 KiB stays below that.
pub const MAX_BYTES: usize = 64 * 1024;

/// A document as drawn: the area inside its border (line numbers
/// included), the rows scrolled off the top and the document's
/// [`TextDoc::id`]. Kept in [`crate::mouse::ScreenMap::text`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextView {
    pub inner: Rect,
    pub offset: usize,
    pub doc: u64,
}

/// Text being chosen or chosen: the view it was chosen in and the cells
/// where the button went down (`anchor`) and is now (`head`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub view: TextView,
    pub anchor: (u16, u16),
    pub head: (u16, u16),
    /// The mouse moved off the cell it went down on: a choice, not a click.
    pub moved: bool,
}

/// A place between two characters: before character `ch` (counted in
/// characters, not bytes) of `doc.lines[line]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Point {
    pub line: usize,
    pub ch: usize,
}

/// The choice is longer than [`MAX_BYTES`].
#[derive(Debug, PartialEq, Eq)]
pub struct TooLong;

/// The characters of the lines of a document, each split out once (a
/// line may be megabytes long: a minified file).
struct Lines<'a> {
    doc: &'a TextDoc,
    split: Vec<(usize, Vec<char>)>,
}

#[cfg(test)]
thread_local! {
    /// How many lines were split into characters (in this test thread).
    static SPLITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl<'a> Lines<'a> {
    fn new(doc: &'a TextDoc) -> Self {
        Lines {
            doc,
            split: Vec::new(),
        }
    }

    fn get(&mut self, line: usize) -> &[char] {
        let at = match self.split.iter().position(|(l, _)| *l == line) {
            Some(at) => at,
            None => {
                #[cfg(test)]
                SPLITS.with(|n| n.set(n.get() + 1));
                let chars = self.doc.lines.get(line).map_or_else(Vec::new, |l| {
                    l.spans.iter().flat_map(|s| s.content.chars()).collect()
                });
                self.split.push((line, chars));
                self.split.len() - 1
            }
        };
        &self.split[at].1
    }
}

/// Columns a character takes, as the text views draw it (a mark for a
/// control, direction or unseen character: [`text_view::mark`]).
fn width(ch: char) -> usize {
    text_view::cell_width(ch)
}

/// [`width`] of character `k` of a line; with `bom`, the line starts
/// with the byte order mark of the text, which takes no cell
/// ([`TextDoc::bom_at`]).
fn width_at(chars: &[char], k: usize, bom: bool) -> usize {
    if bom && k == 0 {
        return 0;
    }
    chars.get(k).copied().map_or(0, width)
}

/// Where the text of a row starts on the screen.
fn text_x(inner: Rect, row: &RowSource) -> usize {
    usize::from(inner.x) + text_view::number_cols(inner.height) + row.indent
}

/// Where row `r` ends: where the next row of its line starts (taking the
/// spaces a wrap hid), or the end of its characters.
fn row_end(rows: &[RowSource], r: usize) -> Point {
    let row = &rows[r];
    let ch = match rows.get(r + 1) {
        Some(next) if next.line == row.line => next.chars.start,
        _ => row.chars.end,
    };
    Point { line: row.line, ch }
}

/// The characters under the cell `(x, y)` of a document drawn in `inner`
/// as `rows`: the places before and after them. Off the text, an empty
/// place: the start of the row (left of it), its end (right of it), the
/// start of the first row (above) or the end of the last (below).
fn cell_bounds(
    lines: &mut Lines,
    rows: &[RowSource],
    inner: Rect,
    (x, y): (u16, u16),
) -> Option<(Point, Point)> {
    let first = rows.first()?;
    if y < inner.y {
        let p = Point {
            line: first.line,
            ch: first.chars.start,
        };
        return Some((p, p));
    }
    let r = usize::from(y - inner.y);
    let Some(row) = rows.get(r) else {
        let p = row_end(rows, rows.len() - 1);
        return Some((p, p));
    };
    let start = Point {
        line: row.line,
        ch: row.chars.start,
    };
    let x = usize::from(x);
    let mut col = text_x(inner, row);
    if x < col {
        return Some((start, start));
    }
    let bom = lines.doc.bom_at(row.line);
    let chars = lines.get(row.line);
    for k in row.chars.clone() {
        let w = width_at(chars, k, bom);
        if w > 0 && x < col + w {
            // Combining marks after it go with it.
            let mut end = k + 1;
            while chars
                .get(end)
                .is_some_and(|&c| c.width() == Some(0) && width(c) == 0)
            {
                end += 1;
            }
            return Some((
                Point {
                    line: row.line,
                    ch: k,
                },
                Point {
                    line: row.line,
                    ch: end,
                },
            ));
        }
        col += w;
    }
    let p = row_end(rows, r);
    Some((p, p))
}

/// The places the choice `sel` starts and ends at in `doc` laid out as
/// `rows` (`None` when nothing is drawn).
fn range_in(lines: &mut Lines, rows: &[RowSource], sel: &Selection) -> Option<(Point, Point)> {
    let a = cell_bounds(lines, rows, sel.view.inner, sel.anchor)?;
    let h = cell_bounds(lines, rows, sel.view.inner, sel.head)?;
    Some((a.0.min(h.0), a.1.max(h.1)))
}

fn rows_of(doc: &TextDoc, view: &TextView) -> Vec<RowSource> {
    text_view::visible_sources(doc, view.inner.width, view.inner.height, view.offset)
}

/// The text between `start` and `end` in `doc`, a line break between
/// lines; [`TooLong`] past `max` bytes (found without building more).
pub fn text_between(
    doc: &TextDoc,
    start: Point,
    end: Point,
    max: usize,
) -> Result<String, TooLong> {
    let mut out = String::new();
    let push = |c: char, out: &mut String| {
        if out.len().saturating_add(c.len_utf8()) > max {
            return Err(TooLong);
        }
        out.push(c);
        Ok(())
    };
    let lines = doc
        .lines
        .iter()
        .enumerate()
        .skip(start.line)
        .take_while(|(i, _)| *i <= end.line);
    for (i, line) in lines {
        if i > start.line {
            push('\n', &mut out)?;
        }
        let from = if i == start.line { start.ch } else { 0 };
        let to = if i == end.line { end.ch } else { usize::MAX };
        let chars = line.spans.iter().flat_map(|s| s.content.chars());
        for c in chars.skip(from).take(to.saturating_sub(from)) {
            push(c, &mut out)?;
        }
    }
    Ok(out)
}

/// The text chosen by `sel` in `doc` (drawn as `sel.view`).
pub fn selected_text(doc: &TextDoc, sel: &Selection, max: usize) -> Result<String, TooLong> {
    let rows = rows_of(doc, &sel.view);
    match range_in(&mut Lines::new(doc), &rows, sel) {
        Some((start, end)) if start < end => text_between(doc, start, end, max),
        _ => Ok(String::new()),
    }
}

/// Show the characters chosen by `sel` reversed in `buf`, where `doc`
/// was just drawn as `sel.view` laid out as `rows`. Only the text: not
/// the line numbers or the hanging indent.
pub fn paint(buf: &mut Buffer, doc: &TextDoc, sel: &Selection, rows: &[RowSource]) {
    let inner = sel.view.inner;
    let mut lines = Lines::new(doc);
    let Some((start, end)) = range_in(&mut lines, rows, sel) else {
        return;
    };
    let reversed = Style::default().add_modifier(Modifier::REVERSED);
    for (r, row) in rows.iter().enumerate() {
        let (Ok(dy), true) = (
            u16::try_from(r),
            row.line >= start.line && row.line <= end.line,
        ) else {
            continue;
        };
        let chars = lines.get(row.line);
        let y = inner.y.saturating_add(dy);
        let mut col = text_x(inner, row);
        let bom = doc.bom_at(row.line);
        for k in row.chars.clone() {
            let w = width_at(chars, k, bom);
            let p = Point {
                line: row.line,
                ch: k,
            };
            if w > 0 && start <= p && p < end {
                for c in col..col + w {
                    let Ok(x) = u16::try_from(c) else { break };
                    if x >= inner.right() {
                        break;
                    }
                    if let Some(cell) = buf.cell_mut((x, y)) {
                        cell.set_style(reversed);
                    }
                }
            }
            col += w;
        }
    }
}

impl App {
    /// The document shown with this [`TextDoc::id`]: in the text viewer
    /// or the `P` preview.
    fn shown_text(&self, id: u64) -> Option<&TextDoc> {
        if let Mode::Viewer { doc, .. } = &self.mode {
            if doc.id == id {
                return Some(doc);
            }
        }
        match self.text.preview.as_ref().map(|p| &p.content) {
            Some(PreviewContent::Text(doc)) if doc.id == id && matches!(self.mode, Mode::Filer) => {
                Some(doc)
            }
            _ => None,
        }
    }

    /// The choice, if it still belongs to what is drawn.
    fn live_selection(&mut self) -> Option<Selection> {
        let sel = self.text.selection?;
        if Some(sel.view) == self.layout.screen.text && self.shown_text(sel.view.doc).is_some() {
            Some(sel)
        } else {
            self.text.selection = None;
            None
        }
    }

    /// The left button went down at `(col, row)` on the text.
    pub fn select_text_start(&mut self, col: u16, row: u16) {
        self.text.selection = self
            .layout
            .screen
            .text
            .filter(|v| crate::mouse::contains(v.inner, col, row))
            .filter(|v| self.shown_text(v.doc).is_some())
            .map(|view| Selection {
                view,
                anchor: (col, row),
                head: (col, row),
                moved: false,
            });
    }

    /// The mouse moved to `(col, row)` with the button down.
    pub fn select_text_to(&mut self, col: u16, row: u16) {
        if let Some(mut sel) = self.live_selection() {
            if sel.head != (col, row) {
                sel.head = (col, row);
                sel.moved = true;
            }
            self.text.selection = Some(sel);
        }
    }

    /// The button went up: copy what was chosen. A click (no move) only
    /// drops the choice.
    pub fn select_text_end(&mut self) {
        let Some(sel) = self.live_selection() else {
            return;
        };
        if !sel.moved {
            self.text.selection = None;
            return;
        }
        let text = match self.shown_text(sel.view.doc) {
            Some(doc) => selected_text(doc, &sel, MAX_BYTES),
            None => return,
        };
        match text {
            Ok(text) if text.is_empty() => {}
            Ok(text) => {
                if crate::clipboard::copy_text_for(self, &text) {
                    let n = text.chars().count();
                    self.notify_info(tt!("Copied {n} character(s)", "{n} 文字をコピーした"));
                }
            }
            Err(TooLong) => {
                self.text.selection = None;
                self.notify_error(tt!(
                    "Not copied: more than {} KiB chosen",
                    "コピーしない：選んだ文字が {} KiB を超える",
                    MAX_BYTES / 1024
                ));
            }
        }
    }
}

impl crate::app::TextViews {
    /// Drop the choice (a key was pressed, or the button went down
    /// elsewhere). Returns whether one was shown.
    pub fn clear_selection(&mut self) -> bool {
        self.selection.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Command;
    use ratatui::{backend::TestBackend, widgets::Block, widgets::Borders, Terminal};

    /// Draw `doc` in a bordered box of `w` × `h` cells (with `sel`).
    fn drawn(doc: &TextDoc, w: u16, h: u16, sel: Option<&Selection>) -> (TextView, Buffer) {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let mut view = None;
        term.draw(|f| {
            let block = Block::default().borders(Borders::ALL);
            view = Some(text_view::draw(f, f.area(), block, doc, 0, sel).2);
        })
        .unwrap();
        (view.unwrap(), term.backend().buffer().clone())
    }

    /// Where the text starts in a view (after the line numbers).
    fn tx(view: &TextView) -> u16 {
        view.inner.x + u16::try_from(text_view::number_cols(view.inner.height)).unwrap()
    }

    fn chosen(doc: &TextDoc, view: TextView, anchor: (u16, u16), head: (u16, u16)) -> String {
        let sel = Selection {
            view,
            anchor,
            head,
            moved: true,
        };
        selected_text(doc, &sel, MAX_BYTES).unwrap()
    }

    #[test]
    fn every_cell_of_text_maps_back_to_the_character_drawn_there() {
        let long = "日本語のテキストを折り返す、とても長い行です abc def";
        let docs = [
            TextDoc::plain("t".into(), &format!("a\tb c\ne\u{301}x\n{long}\n")),
            TextDoc::markdown(
                "m".into(),
                "- alpha beta gamma delta epsilon zeta eta theta\n\n> quote quote quote quote quote\n",
            ),
            TextDoc::diff("d".into(), "--- a\n+++ b\n@@ -1 +1 @@\n-old line\n+新しい行です\n"),
        ];
        for doc in &docs {
            let (view, buf) = drawn(doc, 20, 12, None);
            let rows = rows_of(doc, &view);
            let mut lines = Lines::new(doc);
            let mut on_text = 0;
            for (y, row) in (view.inner.y..view.inner.bottom()).zip(&rows) {
                let mut last: Option<(Point, Point)> = None;
                // After the hanging indent.
                let from = text_x(view.inner, row);
                for x in u16::try_from(from).unwrap()..view.inner.right() {
                    let (s, e) = cell_bounds(&mut lines, &rows, view.inner, (x, y)).unwrap();
                    let symbol = buf[(x, y)].symbol();
                    if s < e {
                        on_text += 1;
                        let text: String = text_between(doc, s, e, MAX_BYTES)
                            .unwrap()
                            .chars()
                            .filter(|c| !c.is_control())
                            .collect();
                        if last == Some((s, e)) {
                            // The right half of a wide character.
                            assert_eq!(text.chars().map(width).sum::<usize>(), 2, "{text}");
                        } else {
                            assert_eq!(symbol, text, "cell ({x}, {y}) of {}", doc.title);
                        }
                    } else {
                        assert_eq!(symbol, " ", "cell ({x}, {y}) of {} is blank", doc.title);
                    }
                    last = Some((s, e));
                }
            }
            assert!(on_text > 20, "{}: {on_text}", doc.title);
        }
    }

    #[test]
    fn a_mark_chooses_the_character_it_stands_for() {
        // Drawn `a⟨U+202E⟩b^[c`: a mark for the override and for ESC.
        let line = "a\u{202e}b\u{1b}c";
        let doc = TextDoc::plain("t".into(), &format!("{line}\n"));
        let (view, buf) = drawn(&doc, 30, 5, None);
        let (x, y) = (tx(&view), view.inner.y);
        let at = |dx: u16| chosen(&doc, view, (x + dx, y), (x + dx, y));
        // Every cell of a mark chooses the character itself.
        assert_eq!(at(0), "a");
        for dx in 1..9 {
            assert_eq!(at(dx), "\u{202e}", "cell {dx}");
        }
        // The characters after a mark are chosen where they are drawn.
        assert_eq!(buf[(x + 9, y)].symbol(), "b");
        assert_eq!(at(9), "b");
        assert_eq!(at(10), "\u{1b}");
        assert_eq!(at(11), "\u{1b}");
        assert_eq!(buf[(x + 12, y)].symbol(), "c");
        assert_eq!(at(12), "c");
        // What is copied is the text as it is, not the marks.
        assert_eq!(chosen(&doc, view, (x, y), (x + 12, y)), line);
        // The choice is reversed over the whole mark, and only there.
        let sel = Selection {
            view,
            anchor: (x + 3, y),
            head: (x + 3, y),
            moved: true,
        };
        let (_, buf) = drawn(&doc, 30, 5, Some(&sel));
        let reversed: Vec<u16> = (x..x + 14)
            .filter(|&c| buf[(c, y)].modifier.contains(Modifier::REVERSED))
            .map(|c| c - x)
            .collect();
        assert_eq!(reversed, (1..9).collect::<Vec<_>>());
    }

    #[test]
    fn an_unseen_character_is_chosen_by_its_mark_and_the_byte_order_mark_takes_no_cell() {
        // Drawn `a⟨U+200B⟩b` and `⟨U+FEFF⟩c`: the byte order mark at the
        // start of the text is not drawn.
        let text = "\u{feff}a\u{200b}b\n\u{feff}c\n";
        let doc = TextDoc::plain("t".into(), text);
        let (view, buf) = drawn(&doc, 30, 5, None);
        let (x, y) = (tx(&view), view.inner.y);
        let at = |dx: u16, dy: u16| chosen(&doc, view, (x + dx, y + dy), (x + dx, y + dy));
        // `a` is where it is drawn, and alone: the zero width space after
        // it is a mark of its own, each cell of which chooses it.
        assert!(buf[(x, y)].symbol().ends_with('a'));
        assert_eq!(at(0, 0), "a");
        for dx in 1..9 {
            assert_eq!(at(dx, 0), "\u{200b}", "cell {dx}");
        }
        assert_eq!(buf[(x + 9, y)].symbol(), "b");
        assert_eq!(at(9, 0), "b");
        assert_eq!(at(10, 0), "");
        // In the middle of the text, U+FEFF is a mark.
        for dx in 0..8 {
            assert_eq!(at(dx, 1), "\u{feff}", "cell {dx}");
        }
        assert_eq!(buf[(x + 8, y + 1)].symbol(), "c");
        assert_eq!(at(8, 1), "c");
        // What is copied is the text as it is: the marks' characters, and
        // the byte order mark with the start of the line.
        assert_eq!(
            chosen(&doc, view, (x, y), (x + 8, y + 1)),
            "a\u{200b}b\n\u{feff}c"
        );
        assert_eq!(
            chosen(&doc, view, (view.inner.x, y), (x + 8, y + 1)),
            text.trim_end()
        );
        // The choice is reversed over the whole mark, and only there.
        let sel = Selection {
            view,
            anchor: (x + 3, y),
            head: (x + 3, y),
            moved: true,
        };
        let (_, buf) = drawn(&doc, 30, 5, Some(&sel));
        let reversed: Vec<u16> = (x..x + 14)
            .filter(|&c| buf[(c, y)].modifier.contains(Modifier::REVERSED))
            .map(|c| c - x)
            .collect();
        assert_eq!(reversed, (1..9).collect::<Vec<_>>());
    }

    #[test]
    fn a_choice_runs_across_rows_and_lines_by_whole_characters() {
        let doc = TextDoc::plain("t".into(), "abcdef\n日本語\nxyz\nabcdefghijKLMN\n");
        // 8 columns of text: the last line wraps after `h`.
        let (view, _) = drawn(&doc, 12, 8, None);
        let (x, y) = (tx(&view), view.inner.y);
        // From `c` to the right half of `本`, either way round.
        assert_eq!(chosen(&doc, view, (x + 2, y), (x + 3, y + 1)), "cdef\n日本");
        assert_eq!(chosen(&doc, view, (x + 3, y + 1), (x + 2, y)), "cdef\n日本");
        // The left half of `日` to the left half of `語`.
        assert_eq!(chosen(&doc, view, (x, y + 1), (x + 4, y + 1)), "日本語");
        // From the line numbers to the right of the text.
        assert_eq!(
            chosen(
                &doc,
                view,
                (view.inner.x, y),
                (view.inner.right() - 1, y + 1)
            ),
            "abcdef\n日本語"
        );
        // Across a wrap: no line break.
        assert_eq!(chosen(&doc, view, (x + 6, y + 3), (x + 1, y + 4)), "ghij");
        // Below the last row: to the end.
        assert_eq!(
            chosen(&doc, view, (x + 1, y + 2), (x, y + 30)),
            "yz\nabcdefghijKLMN"
        );
        // One cell, and a blank only.
        assert_eq!(chosen(&doc, view, (x, y), (x, y)), "a");
        assert_eq!(chosen(&doc, view, (x + 7, y), (x + 7, y)), "");
    }

    #[test]
    fn markdown_hangs_are_not_copied_and_wrapped_spaces_are() {
        let doc = TextDoc::markdown("m".into(), "- alpha beta gamma delta epsilon zeta\n");
        let (view, buf) = drawn(&doc, 16, 8, None);
        let rows = rows_of(&doc, &view);
        assert!(rows.len() > 2 && rows[1].indent > 0, "{rows:?}");
        // The hang is drawn, but a choice from it starts the row's text.
        let y = view.inner.y + 1;
        let hang_x = tx(&view);
        assert_eq!(buf[(hang_x, y)].symbol(), " ");
        let all = chosen(&doc, view, (view.inner.x, view.inner.y), (99, 99));
        assert_eq!(all, doc.lines[0].to_string());
        assert!(all.contains("alpha beta gamma"), "{all}");
        let from_hang = chosen(&doc, view, (hang_x, y), (99, y));
        assert!(!from_hang.starts_with(' '), "{from_hang:?}");
    }

    #[test]
    fn the_choice_is_reversed_on_the_text_only() {
        let doc = TextDoc::plain("t".into(), "abcdef\n日本語\n");
        let (view, _) = drawn(&doc, 12, 6, None);
        let (x, y) = (tx(&view), view.inner.y);
        let sel = Selection {
            view,
            anchor: (view.inner.x, y),
            head: (x + 1, y + 1),
            moved: true,
        };
        let (_, buf) = drawn(&doc, 12, 6, Some(&sel));
        let reversed = |x: u16, y: u16| buf[(x, y)].modifier.contains(Modifier::REVERSED);
        assert!(!reversed(view.inner.x, y), "not the line number");
        assert!((x..x + 6).all(|x| reversed(x, y)));
        assert!(!reversed(x + 6, y), "not past the text");
        // `日` (its right half is drawn with its left).
        assert!(reversed(x, y + 1), "日");
        assert!(!reversed(x + 2, y + 1));
        // Chosen in another view (scrolled): nothing is reversed.
        let other = Selection {
            view: TextView { offset: 1, ..view },
            ..sel
        };
        let (_, buf) = drawn(&doc, 12, 6, Some(&other));
        assert!(!buf[(x, y)].modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn a_long_line_is_laid_out_and_split_once_per_draw() {
        // One line of a minified file, wrapped over the whole view.
        let doc = TextDoc::plain("t".into(), &"abcdefgh ".repeat(200_000));
        let (view, _) = drawn(&doc, 40, 12, None);
        let sel = Selection {
            view,
            anchor: (tx(&view) + 3, view.inner.y + 1),
            head: (tx(&view) + 20, view.inner.y + 8),
            moved: true,
        };
        let count = |n: &'static std::thread::LocalKey<std::cell::Cell<usize>>| {
            n.with(std::cell::Cell::take)
        };
        count(&text_view::LAYOUTS);
        count(&SPLITS);
        let (_, buf) = drawn(&doc, 40, 12, Some(&sel));
        assert!(buf[(tx(&view) + 3, view.inner.y + 1)]
            .modifier
            .contains(Modifier::REVERSED));
        assert_eq!(count(&text_view::LAYOUTS), 1, "laid out once");
        assert_eq!(count(&SPLITS), 1, "the line is split once");
        // Copying: laid out and split once too.
        assert!(!selected_text(&doc, &sel, MAX_BYTES).unwrap().is_empty());
        assert_eq!(count(&text_view::LAYOUTS), 1);
        assert_eq!(count(&SPLITS), 1);
    }

    #[test]
    fn a_long_choice_stops_at_the_limit() {
        let doc = TextDoc::plain("t".into(), "abc\ndef\n");
        let start = Point { line: 0, ch: 0 };
        let end = Point { line: 1, ch: 3 };
        assert_eq!(text_between(&doc, start, end, 7).as_deref(), Ok("abc\ndef"));
        assert_eq!(text_between(&doc, start, end, 6), Err(TooLong));
        // Characters with no width (joiners: not drawn as marks): any
        // number of them fit on one row.
        let many = "\u{200D}".repeat(MAX_BYTES);
        let doc = TextDoc::plain("t".into(), &format!("{many}a\n"));
        let (view, _) = drawn(&doc, 12, 6, None);
        let sel = Selection {
            view,
            anchor: (view.inner.x, view.inner.y),
            head: (view.inner.right() - 1, view.inner.y),
            moved: true,
        };
        assert_eq!(selected_text(&doc, &sel, MAX_BYTES), Err(TooLong));
    }

    // In the app: the commands the mouse sends.

    fn last_copy() -> Option<String> {
        crate::clipboard::LAST_COPY.with(|c| c.borrow_mut().take())
    }

    fn app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            dir.path().to_path_buf(),
        )
        .unwrap();
        (dir, app)
    }

    fn draw(app: &mut App) {
        let mut term = Terminal::new(TestBackend::new(40, 12)).unwrap();
        term.draw(|f| crate::ui::ui(f, app)).unwrap();
    }

    fn view_doc(app: &mut App, text: &str) {
        app.mode = Mode::Viewer {
            doc: TextDoc::plain("t".into(), text),
            offset: 0,
            at_end: false,
            diff: false,
        };
        draw(app);
    }

    /// Where the text starts on the screen.
    fn origin(app: &App) -> (u16, u16) {
        let view = app.layout.screen.text.expect("text on the screen");
        (tx(&view), view.inner.y)
    }

    fn message(app: &App) -> String {
        app.message
            .as_ref()
            .map(|m| m.en.clone())
            .unwrap_or_default()
    }

    #[test]
    fn dragging_over_the_viewer_copies_the_text() {
        let (_dir, mut app) = app();
        view_doc(&mut app, "abcdef\n日本語\n");
        let (x, y) = origin(&app);
        let _ = last_copy();
        let _ = app.apply(Command::SelectTextStart { col: x + 2, row: y });
        let _ = app.apply(Command::SelectTextTo {
            col: x + 3,
            row: y + 1,
        });
        draw(&mut app);
        assert!(app.text.selection.is_some(), "kept while drawn the same");
        let _ = app.apply(Command::SelectTextEnd);
        assert_eq!(last_copy().as_deref(), Some("cdef\n日本"));
        assert_eq!(message(&app), "Copied 7 character(s)");
    }

    #[test]
    fn the_diff_and_the_pane_preview_copy_too() {
        let (dir, mut app) = app();
        app.mode = Mode::Viewer {
            doc: TextDoc::diff("d".into(), "+added\n-gone\n"),
            offset: 0,
            at_end: false,
            diff: true,
        };
        draw(&mut app);
        let (x, y) = origin(&app);
        let _ = last_copy();
        let _ = app.apply(Command::SelectTextStart { col: x, row: y });
        let _ = app.apply(Command::SelectTextTo {
            col: x + 2,
            row: y + 1,
        });
        let _ = app.apply(Command::SelectTextEnd);
        assert_eq!(last_copy().as_deref(), Some("+added\n-go"));

        std::fs::write(dir.path().join("a.txt"), "first line\nsecond\n").unwrap();
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
        let _ = app.apply(Command::Refresh);
        let _ = app.apply(Command::ToggleTextPreview);
        draw(&mut app);
        let (x, y) = origin(&app);
        let _ = app.apply(Command::SelectTextStart { col: x + 6, row: y });
        let _ = app.apply(Command::SelectTextTo { col: x + 9, row: y });
        let _ = app.apply(Command::SelectTextEnd);
        assert_eq!(last_copy().as_deref(), Some("line"));
    }

    #[test]
    fn a_click_on_the_text_copies_nothing() {
        let (_dir, mut app) = app();
        view_doc(&mut app, "abcdef\n");
        let (x, y) = origin(&app);
        let _ = last_copy();
        let _ = app.apply(Command::SelectTextStart { col: x, row: y });
        let _ = app.apply(Command::SelectTextTo { col: x, row: y });
        let _ = app.apply(Command::SelectTextEnd);
        assert_eq!(last_copy(), None);
        assert!(app.text.selection.is_none());
        // Off the text: no choice starts.
        let _ = app.apply(Command::SelectTextStart { col: 0, row: 0 });
        assert!(app.text.selection.is_none());
    }

    #[test]
    fn an_old_choice_never_copies_new_text() {
        let text: String = (0..40).map(|i| format!("line {i}\n")).collect();
        let (_dir, mut app) = app();
        let start = |app: &mut App| {
            let (x, y) = origin(app);
            let _ = app.apply(Command::SelectTextStart { col: x, row: y });
            let _ = app.apply(Command::SelectTextTo { col: x + 5, row: y });
        };
        // Scrolled while choosing.
        view_doc(&mut app, &text);
        let _ = last_copy();
        start(&mut app);
        let _ = app.apply(Command::MoveDown(3));
        draw(&mut app);
        assert!(app.text.selection.is_none(), "dropped when drawn");
        let _ = app.apply(Command::SelectTextEnd);
        assert_eq!(last_copy(), None);
        // Another document (read again) in its place, not drawn yet.
        view_doc(&mut app, &text);
        start(&mut app);
        if let Mode::Viewer { doc, .. } = &mut app.mode {
            *doc = TextDoc::plain("t".into(), &text);
        }
        let _ = app.apply(Command::SelectTextEnd);
        assert_eq!(last_copy(), None);
        assert!(app.text.selection.is_none());
        // Drawn at another size.
        view_doc(&mut app, &text);
        start(&mut app);
        let mut term = Terminal::new(TestBackend::new(50, 12)).unwrap();
        term.draw(|f| crate::ui::ui(f, &mut app)).unwrap();
        let _ = app.apply(Command::SelectTextEnd);
        assert_eq!(last_copy(), None);
        // The same view: copied (the control for the cases above).
        view_doc(&mut app, &text);
        start(&mut app);
        draw(&mut app);
        let _ = app.apply(Command::SelectTextEnd);
        assert_eq!(last_copy().as_deref(), Some("line 0"));
    }

    #[test]
    fn too_long_a_choice_is_not_copied_and_says_so() {
        let (_dir, mut app) = app();
        view_doc(&mut app, &format!("{}a\n", "\u{200D}".repeat(MAX_BYTES)));
        let view = app.layout.screen.text.unwrap();
        let _ = last_copy();
        let _ = app.apply(Command::SelectTextStart {
            col: view.inner.x,
            row: view.inner.y,
        });
        let _ = app.apply(Command::SelectTextTo {
            col: view.inner.right() - 1,
            row: view.inner.y,
        });
        let _ = app.apply(Command::SelectTextEnd);
        assert_eq!(last_copy(), None);
        assert_eq!(message(&app), "Not copied: more than 64 KiB chosen");
        assert!(app.text.selection.is_none());
    }
}
