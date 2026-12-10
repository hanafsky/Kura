//! Shared text renderer: turns file contents into display lines
//! (ratatui [`Line`] / [`Span`]) and draws them with wrapping and relative
//! line numbers.
//!
//! Used by the full-screen text viewer (`Enter`, `D`) and by the text
//! preview in the opposite pane (`P`). How the lines are produced is chosen
//! by a [`Renderer`]; Markdown is rendered by [`crate::markdown`].
//!
//! Language detection ([`detect_syntax`]), syntect → span conversion
//! ([`to_span`]), wrapping ([`wrap_line`], [`wrap_hanging`]) and row
//! selection ([`visible_rows`]) and the scroll limit ([`max_offset`],
//! [`clamp_offset`], counted in wrapped display rows) are pure functions.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::SystemTime;

use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
    Frame,
};
use syntect::{
    easy::HighlightLines,
    highlighting::{FontStyle, Theme, ThemeSet},
    parsing::{SyntaxReference, SyntaxSet},
    util::LinesWithEndings,
};
use unicode_width::UnicodeWidthChar;

use crate::diff::{self, LineKind};

/// Only the first this many lines are highlighted; the rest is shown plain
/// so that large files open without a noticeable pause.
pub const HIGHLIGHT_MAX_LINES: usize = 2000;
/// Highlighting stops at the first line longer than this (minified files
/// make the highlighter very slow); that line and the rest are plain.
const HIGHLIGHT_MAX_LINE_BYTES: usize = 4096;
/// Default colour theme. Only its foreground colours are used, so the
/// terminal's own background stays visible.
const THEME: &str = "base16-ocean.dark";

/// How a document's lines were produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Renderer {
    /// Unstyled text.
    Plain,
    /// Syntax highlighting with the named syntect syntax.
    Syntax(String),
    /// Unified diff coloured by line kind (`D`).
    Diff,
    /// Rendered Markdown (headings, lists, tables, …).
    Markdown,
}

/// Text ready to draw: one [`Line`] per source line (per paragraph, list
/// item, table row, … for rendered Markdown).
pub struct TextDoc {
    pub title: String,
    pub renderer: Renderer,
    pub lines: Vec<Line<'static>>,
    /// Prefix of the wrapped continuation rows of each line (Markdown list
    /// indents and quote bars), indexed like `lines`. Empty when no line
    /// has one; rows then wrap character by character as in source code.
    pub hangs: Vec<Line<'static>>,
    /// Whether each line holds a character drawn as a [`mark`], indexed
    /// like `lines` and found once when they are made ([`has_marks`]):
    /// counting rows is then as fast without one. A line past its end is
    /// counted as if it had one (exactly).
    marked: Vec<bool>,
    /// Whether the text starts with a byte order mark (U+FEFF as the
    /// first character of the first line): that one is not drawn as a
    /// [`mark`], as it says nothing but how the file is encoded. Never
    /// for a diff, whose first line is not the start of a file, nor for
    /// rendered Markdown, which is rendered without it
    /// ([`render_markdown`]): what its first line starts with need not
    /// be the start of the file.
    bom: bool,
    /// Markdown source, kept to switch between the rendered and the source
    /// view (`m`). `None` for other files.
    markdown_source: Option<String>,
    /// Different for every document made and every change of its lines
    /// ([`next_id`]): a text selection made on one is not applied to
    /// another ([`crate::text_select`]).
    pub id: u64,
}

/// A new [`TextDoc::id`].
fn next_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl TextDoc {
    /// A file's contents: rendered Markdown for `.md` / `.markdown`,
    /// otherwise highlighted when its language is known.
    pub fn for_file(title: String, path: &Path, text: &str) -> Self {
        if is_markdown(path) && !looks_binary(text) {
            return Self::markdown(title, text);
        }
        let first_line = text.lines().next().unwrap_or("");
        match detect_syntax(path, first_line) {
            Some(syntax) if !looks_binary(text) => Self::new(
                title,
                Renderer::Syntax(syntax.name.clone()),
                highlight(text, syntax),
            ),
            _ => Self::plain(title, text),
        }
    }

    fn new(title: String, renderer: Renderer, lines: Vec<Line<'static>>) -> Self {
        let bom = has_bom(&renderer, &lines);
        Self {
            title,
            renderer,
            marked: marks_of(&lines, bom),
            bom,
            lines,
            hangs: Vec::new(),
            markdown_source: None,
            id: next_id(),
        }
    }

    /// Number of rows line `i` takes in `width` columns
    /// ([`row_count_hanging`], with what is known of its marks).
    fn rows_of(&self, i: usize, width: usize) -> usize {
        let marked = self.marked.get(i).copied().unwrap_or(true);
        rows_counted(
            &self.lines[i],
            width,
            self.hangs.get(i),
            marked,
            self.bom_at(i),
        )
    }

    /// Whether line `i` starts with the byte order mark of the text: its
    /// first character is then drawn as it is (in no cell), not as a
    /// [`mark`].
    pub fn bom_at(&self, i: usize) -> bool {
        i == 0 && self.bom
    }

    pub fn plain(title: String, text: &str) -> Self {
        let lines = text.lines().map(|l| Line::raw(l.to_string())).collect();
        Self::new(title, Renderer::Plain, lines)
    }

    /// Markdown shown rendered; [`TextDoc::toggle_markdown`] switches to
    /// the source.
    pub fn markdown(title: String, text: &str) -> Self {
        let rendered = render_markdown(text);
        let mut doc = Self::new(title, Renderer::Markdown, rendered.lines);
        doc.hangs = rendered.hangs;
        doc.markdown_source = Some(text.to_string());
        doc
    }

    /// Whether this is a Markdown file (rendered or shown as source).
    pub fn is_markdown(&self) -> bool {
        self.markdown_source.is_some()
    }

    /// Whether a Markdown file is shown as its (highlighted) source.
    pub fn shows_markdown_source(&self) -> bool {
        self.is_markdown() && self.renderer != Renderer::Markdown
    }

    /// Switch a Markdown file between the rendered and the source view.
    /// Returns false (and does nothing) for other documents.
    pub fn toggle_markdown(&mut self) -> bool {
        if !self.is_markdown() {
            return false;
        }
        self.show_markdown_source(!self.shows_markdown_source());
        true
    }

    /// Show a Markdown file rendered (`false`) or as source (`true`).
    /// Does nothing for other documents.
    pub fn show_markdown_source(&mut self, source: bool) {
        if source == self.shows_markdown_source() {
            return;
        }
        let Some(text) = self.markdown_source.take() else {
            return;
        };
        if source {
            match syntax_set().find_syntax_by_extension("md") {
                Some(syntax) => {
                    self.renderer = Renderer::Syntax(syntax.name.clone());
                    self.lines = highlight(&text, syntax);
                }
                None => {
                    self.renderer = Renderer::Plain;
                    self.lines = text.lines().map(|l| Line::raw(l.to_string())).collect();
                }
            }
            self.hangs = Vec::new();
        } else {
            let rendered = render_markdown(&text);
            self.renderer = Renderer::Markdown;
            self.lines = rendered.lines;
            self.hangs = rendered.hangs;
        }
        self.bom = has_bom(&self.renderer, &self.lines);
        self.marked = marks_of(&self.lines, self.bom);
        self.markdown_source = Some(text);
        self.id = next_id();
    }

    /// `git diff` output coloured by line kind.
    pub fn diff(title: String, text: &str) -> Self {
        let lines = text
            .lines()
            .zip(diff::classify_lines(text))
            .map(|(l, kind)| Line::styled(l.to_string(), diff_style(kind)))
            .collect();
        Self::new(title, Renderer::Diff, lines)
    }

    /// Number of source lines.
    #[cfg(test)]
    pub fn line_count(&self) -> usize {
        self.lines.len()
    }
}

/// Colour of a diff line.
fn diff_style(kind: LineKind) -> Style {
    match kind {
        LineKind::Header => Style::default().add_modifier(Modifier::BOLD),
        LineKind::Hunk => Style::default().fg(Color::Cyan),
        LineKind::Added => Style::default().fg(Color::Green),
        LineKind::Removed => Style::default().fg(Color::Red),
        LineKind::Context => Style::default(),
    }
}

fn syntax_set() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

#[expect(clippy::expect_used, reason = "the theme is bundled with syntect")]
fn theme() -> &'static Theme {
    static THEME_CELL: OnceLock<Theme> = OnceLock::new();
    THEME_CELL.get_or_init(|| {
        let mut themes = ThemeSet::load_defaults().themes;
        themes.remove(THEME).expect("bundled syntect theme")
    })
}

/// Language of a file from its name / extension, or else from its first
/// line (shebang, `<?xml`, modelines). `None` for plain text.
pub fn detect_syntax(path: &Path, first_line: &str) -> Option<&'static SyntaxReference> {
    let ss = syntax_set();
    let by_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| ss.find_syntax_by_extension(n));
    let by_ext = || {
        path.extension()
            .and_then(|e| e.to_str())
            .and_then(|e| ss.find_syntax_by_extension(e))
    };
    by_name
        .or_else(by_ext)
        .or_else(|| ss.find_syntax_by_first_line(first_line))
        .filter(|s| s.name != "Plain Text")
}

/// Whether `path` is shown as rendered Markdown (`.md`, `.markdown`).
pub fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("md") || e.eq_ignore_ascii_case("markdown"))
}

/// Highlight a Markdown code block whose info string names `lang`
/// (`rust`, `py`, `sh`, …); unknown or missing languages stay plain.
pub fn highlight_code(code: &str, lang: &str) -> Vec<Line<'static>> {
    let ss = syntax_set();
    match ss
        .find_syntax_by_token(lang)
        .filter(|s| !lang.is_empty() && s.name != "Plain Text")
    {
        Some(syntax) => highlight(code, syntax),
        None => code.lines().map(|l| Line::raw(l.to_string())).collect(),
    }
}

/// Text with NUL bytes is not highlighted (UTF-8 that is really binary).
fn looks_binary(text: &str) -> bool {
    text.contains('\0')
}

/// Highlight `text` with `syntax`: the first [`HIGHLIGHT_MAX_LINES`] lines
/// get colours, the rest is plain.
fn highlight(text: &str, syntax: &SyntaxReference) -> Vec<Line<'static>> {
    let theme = theme();
    let default_fg = theme.settings.foreground;
    let mut h = HighlightLines::new(syntax, theme);
    let mut lines = Vec::new();
    let mut highlighting = true;
    for (i, line) in LinesWithEndings::from(text).enumerate() {
        if i >= HIGHLIGHT_MAX_LINES || line.len() > HIGHLIGHT_MAX_LINE_BYTES {
            highlighting = false;
        }
        // A Windows line ending ends the line, as for plain text: the
        // highlighter may leave its `\r` in a piece of its own, which
        // would be drawn as a mark. Only that `\r` goes (`\r\r\n` keeps
        // one, as `str::lines` does).
        let unix;
        let source = match line.strip_suffix("\r\n") {
            Some(l) => {
                unix = format!("{l}\n");
                unix.as_str()
            }
            None => line,
        };
        let ranges = if highlighting {
            h.highlight_line(source, syntax_set()).ok()
        } else {
            None
        };
        lines.push(match ranges {
            Some(ranges) => Line::from(
                ranges
                    .into_iter()
                    // Only the `\n` left: a `\r` before it is text.
                    .map(|(style, s)| to_span(style, s.strip_suffix('\n').unwrap_or(s), default_fg))
                    .filter(|s| !s.content.is_empty())
                    .collect::<Vec<_>>(),
            ),
            None => Line::raw(strip_newline(line).to_string()),
        });
    }
    lines
}

fn strip_newline(s: &str) -> &str {
    s.strip_suffix('\n')
        .map_or(s, |s| s.strip_suffix('\r').unwrap_or(s))
}

/// Convert one highlighted piece to a span. Only the foreground is kept
/// (the terminal background shows through); the theme's default text
/// colour becomes the terminal's own, and the line ending is dropped.
pub fn to_span(
    style: syntect::highlighting::Style,
    text: &str,
    default_fg: Option<syntect::highlighting::Color>,
) -> Span<'static> {
    let mut out = Style::default();
    let fg = style.foreground;
    if fg.a > 0 && Some(fg) != default_fg {
        out = out.fg(Color::Rgb(fg.r, fg.g, fg.b));
    }
    if style.font_style.contains(FontStyle::BOLD) {
        out = out.add_modifier(Modifier::BOLD);
    }
    if style.font_style.contains(FontStyle::ITALIC) {
        out = out.add_modifier(Modifier::ITALIC);
    }
    if style.font_style.contains(FontStyle::UNDERLINE) {
        out = out.add_modifier(Modifier::UNDERLINED);
    }
    Span::styled(strip_newline(text).to_string(), out)
}

/// Split a line into display rows of at most `width` columns, keeping each
/// span's style. A character wider than `width` gets a row of its own.
#[cfg(test)]
pub fn wrap_line(line: &Line, width: usize) -> Vec<Line<'static>> {
    wrap_hanging(line, width, None)
}

/// [`wrap_line`] for rendered Markdown: rows after the first start with
/// `hang` (list indent, quote bar) and break between words where possible
/// (after a space, or before / after a wide CJK character), dropping the
/// spaces at the break. Without `hang` it is [`wrap_line`].
#[cfg(test)]
pub fn wrap_hanging(line: &Line, width: usize, hang: Option<&Line>) -> Vec<Line<'static>> {
    wrapped(line, width, hang, false)
}

/// [`wrap_hanging`]; with `bom`, the first character of `line` is the
/// byte order mark of the text ([`TextDoc::bom_at`]).
fn wrapped(line: &Line, width: usize, hang: Option<&Line>, bom: bool) -> Vec<Line<'static>> {
    let (cells, rows, hang_width) = layout(line, width, hang, bom);
    rows.into_iter()
        .enumerate()
        .map(|(i, range)| {
            row_line(
                &cells,
                range,
                (i > 0).then_some(hang).flatten(),
                hang_width,
                bom,
            )
        })
        .collect()
}

/// How [`wrap_hanging`] lays `line` out: its characters with their
/// styles, the range of them on each row, and the columns `hang` takes in
/// front of the rows after the first (0 when it is not drawn). With
/// `bom`, the first character is the byte order mark of the text, which
/// takes no cell ([`TextDoc::bom_at`]).
fn layout(
    line: &Line,
    width: usize,
    hang: Option<&Line>,
    bom: bool,
) -> (Vec<(char, Style)>, Vec<std::ops::Range<usize>>, usize) {
    let cells: Vec<(char, Style)> = line
        .spans
        .iter()
        .flat_map(|span| {
            let style = line.style.patch(span.style);
            span.content.chars().map(move |ch| (ch, style))
        })
        .collect();
    let mut widths: Vec<usize> = cells.iter().map(|(ch, _)| char_width(*ch)).collect();
    if bom {
        if let Some(first) = widths.first_mut() {
            *first = 0;
        }
    }
    let hang_width = hang.map_or(0, ratatui::prelude::Line::width);
    let word = hang.is_some();
    let (rest_width, shown) = if hang_width < width {
        (width - hang_width, hang_width)
    } else {
        (width, 0)
    };
    let rows = split_rows(&cells, &widths, width, rest_width, word);
    (cells, rows, shown)
}

/// One row of [`layout`]: `hang` (when given and drawn) and the
/// characters in `range`, a span for each run of one style. With `bom`,
/// the first of `cells` is the byte order mark of the text, drawn as it
/// is.
fn row_line(
    cells: &[(char, Style)],
    range: std::ops::Range<usize>,
    hang: Option<&Line>,
    hang_width: usize,
    bom: bool,
) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    if hang_width > 0 {
        if let Some(hang) = hang {
            spans.extend(
                hang.spans
                    .iter()
                    .map(|s| Span::styled(s.content.to_string(), hang.style.patch(s.style))),
            );
        }
    }
    let mut piece = String::new();
    let mut piece_style = Style::default();
    for k in range {
        let (ch, style) = cells[k];
        if let Some(mark) = mark(ch).filter(|_| !(bom && k == 0)) {
            if !piece.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut piece), piece_style));
            }
            spans.push(Span::styled(mark, style.patch(mark_style())));
            continue;
        }
        if style != piece_style && !piece.is_empty() {
            spans.push(Span::styled(std::mem::take(&mut piece), piece_style));
        }
        piece_style = style;
        piece.push(ch);
    }
    if !piece.is_empty() {
        spans.push(Span::styled(piece, piece_style));
    }
    Line::from(spans)
}

/// Move a row break at `end` back so that Japanese closing punctuation
/// (`、` `。` `）` `」` …) does not start the next row and an opening
/// bracket (`（` `「` …) does not end this one. Gives up after a few
/// characters (a run of punctuation), keeping at least one per row.
fn kinsoku(cells: &[(char, Style)], start: usize, end: usize) -> usize {
    const NO_START: &str =
        "、。，．,.）)］]｝}」』】〕〉》！？!?：；ー～…・ゃゅょっぁぃぅぇぉャュョッァィゥェォ";
    const NO_END: &str = "（(［[｛{「『【〔〈《";
    let bad = |e: usize| NO_START.contains(cells[e].0) || NO_END.contains(cells[e - 1].0);
    let mut e = end;
    for _ in 0..3 {
        if e <= start + 1 || e >= cells.len() {
            return end;
        }
        if !bad(e) {
            return e;
        }
        e -= 1;
    }
    end
}

fn char_width(ch: char) -> usize {
    cell_width(ch)
}

/// What is drawn for a character of the text that cannot be drawn as
/// itself (#252), `None` for the others:
///
/// - A control character (an escape sequence would reach the terminal):
///   `^[` for ESC and the other C0 characters and DEL, `⟨U+0085⟩` for
///   the C1 ones. A tab is left out: it takes no cell, as before.
/// - A character that sets the writing direction
///   ([`crate::archive::is_direction`]), which could show the text in
///   another order than it is read (Trojan Source): `⟨U+202E⟩`.
/// - A character that takes no cell and so hides in the text
///   ([`is_unseen`], #268): `⟨U+200B⟩`. The byte order mark at the start
///   of the text is the exception, known by its place and not here
///   ([`TextDoc::bom_at`]).
///
/// Only the drawing changes: the document keeps the character, and a
/// choice copies it ([`crate::text_select`]).
pub fn mark(ch: char) -> Option<String> {
    if !is_marked(ch) {
        return None;
    }
    let code = u32::from(ch);
    match char::from_u32(code ^ 0x40) {
        Some(c) if code < 0x20 || code == 0x7f => Some(format!("^{c}")),
        _ => Some(format!("\u{27e8}U+{code:04X}\u{27e9}")),
    }
}

/// Whether [`mark`] draws `ch` as a mark.
fn is_marked(ch: char) -> bool {
    // Every one but U+FEFF is below U+2070: most text (Japanese, …) is
    // above and is told apart at once (rows are counted often).
    if ch >= MARKS_END {
        return ch == '\u{feff}';
    }
    is_marked_slow(ch)
}

/// The characters from here on are not drawn as a [`mark`], but U+FEFF.
const MARKS_END: char = '\u{2070}';

/// [`is_marked`] without its shortcut: what it means.
fn is_marked_slow(ch: char) -> bool {
    ch != '\t' && (ch.is_control() || crate::archive::is_direction(ch) || is_unseen(ch))
}

/// Whether `ch` takes no cell and has no business hiding in a text: the
/// soft hyphen, the zero width space, the word joiner and the invisible
/// operators (U+2060–2064), the deprecated format characters
/// (U+206A–206F) and U+FEFF. Not the zero width joiner and non-joiner
/// (U+200D, U+200C): emoji sequences and some scripts are written with
/// them.
fn is_unseen(ch: char) -> bool {
    matches!(
        ch,
        '\u{ad}' | '\u{200b}' | '\u{2060}'..='\u{2064}' | '\u{206a}'..='\u{206f}' | '\u{feff}'
    )
}

/// Whether a character starting with the UTF-8 byte `b` may be drawn as a
/// [`mark`] (every one that is starts with one of these: C0 and DEL, C1
/// and U+00AD `C2`, U+061C `D8`, U+200B… `E2`, U+FEFF `EF`). Kept in step
/// with [`is_marked`].
fn may_mark(b: u8) -> bool {
    b < 0x20 || b == 0x7f || matches!(b, 0xc2 | 0xd8 | 0xe2 | 0xef)
}

/// Style of a [`mark`] over the style of its text.
fn mark_style() -> Style {
    Style::default().fg(Color::Red)
}

/// Columns a character of the text takes as drawn: its [`mark`] for one
/// that has one. Laying the text out, choosing it with the mouse and
/// drawing the choice all count with this, so a mark never moves the
/// characters after it away from where they are chosen.
pub fn cell_width(ch: char) -> usize {
    if !is_marked(ch) {
        return ch.width().unwrap_or(0);
    }
    // Counted without making the mark (a log full of escapes is laid out
    // often): `^[`, or `⟨U+202E⟩` (every marked character is below
    // U+10000, so four digits). The byte order mark at the start of the
    // text takes no cell: the caller knows it by its place
    // ([`TextDoc::bom_at`]).
    let code = u32::from(ch);
    if code < 0x20 || code == 0x7f {
        2
    } else {
        8
    }
}

/// Index ranges of `cells` that make up each display row: the first row
/// holds at most `first` columns, the others `rest`. With `word`, rows
/// break at the last space or wide character that fits and continuation
/// rows skip leading spaces; otherwise they break at any character.
fn split_rows(
    cells: &[(char, Style)],
    widths: &[usize],
    first: usize,
    rest: usize,
    word: bool,
) -> Vec<std::ops::Range<usize>> {
    let is_space = |i: usize| cells[i].0 == ' ';
    let mut rows = Vec::new();
    let mut start = 0;
    let mut row_width = 0;
    // Where the current row could end at a word boundary.
    let mut boundary: Option<usize> = None;
    let mut i = 0;
    while i < cells.len() {
        if word && i == start && !rows.is_empty() && is_space(i) {
            start += 1;
            i += 1;
            continue;
        }
        let limit = if rows.is_empty() { first } else { rest };
        let cw = widths[i];
        if row_width + cw > limit && row_width > 0 {
            // Width of the word that would move to the next row.
            let word_width = |b: usize| {
                (b..cells.len())
                    .take_while(|&j| !is_space(j) && widths[j] <= 1)
                    .take(rest + 1)
                    .map(|j| widths[j])
                    .sum::<usize>()
            };
            let end = match boundary {
                // A space or a wide character can itself start the next row;
                // a word too long for any row is cut where it is.
                Some(b)
                    if word && b > start && !is_space(i) && cw <= 1 && word_width(b) <= rest =>
                {
                    b
                }
                _ => i,
            };
            let end = if word {
                kinsoku(cells, start, end)
            } else {
                end
            };
            let mut trimmed = end;
            while word && trimmed > start + 1 && is_space(trimmed - 1) {
                trimmed -= 1;
            }
            rows.push(start..trimmed);
            start = end;
            i = end;
            row_width = 0;
            boundary = None;
            continue;
        }
        row_width += cw;
        if is_space(i) || cw > 1 {
            boundary = Some(i + 1);
        } else if i > start && widths[i - 1] > 1 {
            // Break allowed between a wide character and narrow text.
            boundary = Some(i);
        }
        i += 1;
    }
    if start < cells.len() || rows.is_empty() {
        rows.push(start..cells.len());
    }
    rows
}

/// Columns the relative line numbers take on the left of an area
/// `height` rows high: as wide as the largest one (`height - 1`), and a
/// space.
pub fn number_cols(height: u16) -> usize {
    (height as usize).to_string().len().max(1) + 1
}

/// Columns left for text in an area of `width` × `height` cells, after
/// the line numbers ([`number_cols`]).
fn text_width(width: u16, height: u16) -> usize {
    (width as usize).saturating_sub(number_cols(height))
}

/// Largest scroll offset for `doc` in an area of `width` × `height` cells:
/// the one that puts the last wrapped row on the bottom row of the area
/// (0 when everything fits). Offsets count display rows, not lines.
pub fn max_offset(doc: &TextDoc, width: u16, height: u16) -> usize {
    let text_width = text_width(width, height);
    let total: usize = (0..doc.lines.len())
        .map(|i| doc.rows_of(i, text_width))
        .sum();
    total.saturating_sub(height as usize)
}

/// `offset` limited to [`max_offset`], so that scrolling never goes past
/// the last page. Only counts the rows up to the screen when the offset is
/// in range, so scrolling stays fast near the top of large files.
pub fn clamp_offset(doc: &TextDoc, width: u16, height: u16, offset: usize) -> usize {
    let text_width = text_width(width, height);
    let needed = offset.saturating_add(height as usize);
    let mut total = 0usize;
    for i in 0..doc.lines.len() {
        total += doc.rows_of(i, text_width);
        if total >= needed {
            return offset;
        }
    }
    offset.min(total.saturating_sub(height as usize))
}

/// Where a display row of a document drawn by [`visible_rows`] comes
/// from: the characters `chars` (indices into the characters of
/// `doc.lines[line]`), drawn from column `indent` of the text (after the
/// line numbers; a hanging indent of rendered Markdown before it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowSource {
    pub line: usize,
    pub chars: std::ops::Range<usize>,
    pub indent: usize,
}

/// The display rows of `doc` in an area of `width` × `height` cells
/// scrolled by `offset` rows, as [`visible_rows`] draws them: for each,
/// its [`RowSource`] and the row itself (without the line number).
fn visible(
    doc: &TextDoc,
    width: u16,
    height: u16,
    offset: usize,
) -> Vec<(RowSource, Line<'static>)> {
    #[cfg(test)]
    LAYOUTS.with(|n| n.set(n.get() + 1));
    let offset = clamp_offset(doc, width, height, offset);
    let text_width = text_width(width, height);
    let height = height as usize;
    // Only the lines on screen are wrapped, so scrolling stays fast in
    // large files: skip whole lines by counting their rows first.
    let mut skip = offset;
    let mut first = doc.lines.len();
    for i in 0..doc.lines.len() {
        let n = doc.rows_of(i, text_width);
        if skip < n {
            first = i;
            break;
        }
        skip -= n;
    }
    let mut rows = Vec::new();
    for i in first..doc.lines.len() {
        let hang = doc.hangs.get(i);
        let bom = doc.bom_at(i);
        let (cells, ranges, hang_width) = layout(&doc.lines[i], text_width, hang, bom);
        for (r, chars) in ranges.into_iter().enumerate() {
            let indent = if r > 0 { hang_width } else { 0 };
            let row = row_line(
                &cells,
                chars.clone(),
                (r > 0).then_some(hang).flatten(),
                indent,
                bom,
            );
            rows.push((
                RowSource {
                    line: i,
                    chars,
                    indent,
                },
                row,
            ));
        }
        if rows.len() >= skip + height {
            break;
        }
    }
    rows.into_iter().skip(skip).take(height).collect()
}

#[cfg(test)]
thread_local! {
    /// How many times [`visible`] laid out a document (in this test thread).
    pub static LAYOUTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Where each row [`visible_rows`] draws comes from ([`RowSource`]),
/// top to bottom.
pub fn visible_sources(doc: &TextDoc, width: u16, height: u16, offset: usize) -> Vec<RowSource> {
    visible(doc, width, height, offset)
        .into_iter()
        .map(|(source, _)| source)
        .collect()
}

/// Rows to show for `doc` in an area of `width` × `height` cells scrolled by
/// `offset` display rows: wrapped content with a relative line number
/// (the count to type before `j`) in front of each row. An offset past the
/// end shows the last full page (see [`clamp_offset`]).
#[cfg(test)]
pub fn visible_rows(doc: &TextDoc, width: u16, height: u16, offset: usize) -> Vec<Line<'static>> {
    numbered(visible(doc, width, height, offset), height).0
}

/// The rows of [`visible`] with their line numbers in front, and where
/// each comes from.
fn numbered(
    rows: Vec<(RowSource, Line<'static>)>,
    height: u16,
) -> (Vec<Line<'static>>, Vec<RowSource>) {
    let number_width = number_cols(height) - 1;
    rows.into_iter()
        .enumerate()
        .map(|(i, (source, row))| {
            let mut spans = vec![Span::styled(
                format!("{i:>number_width$} "),
                Style::default().fg(Color::DarkGray),
            )];
            spans.extend(row.spans);
            (Line::from(spans), source)
        })
        .unzip()
}

/// Number of rows [`wrap_line`] makes of `line`, without building them.
#[cfg(test)]
pub fn row_count(line: &Line, width: usize) -> usize {
    row_count_hanging(line, width, None)
}

/// Number of rows [`wrap_hanging`] makes of `line`.
#[cfg(test)]
pub fn row_count_hanging(line: &Line, width: usize, hang: Option<&Line>) -> usize {
    rows_counted(line, width, hang, has_marks(line), false)
}

/// Whether `lines`, made by `renderer`, start with the byte order mark of
/// a file: the first character of a text shown line by line. Not of a
/// diff or of rendered Markdown ([`TextDoc::bom_at`]).
fn has_bom(renderer: &Renderer, lines: &[Line]) -> bool {
    matches!(renderer, Renderer::Plain | Renderer::Syntax(_))
        && lines
            .first()
            .and_then(|l| l.spans.iter().find_map(|s| s.content.chars().next()))
            == Some('\u{feff}')
}

/// Markdown rendered without the byte order mark the file starts with:
/// the parser would take it for text, and the first block (a heading, a
/// table, a list, …) would be a paragraph. The source view keeps it.
fn render_markdown(text: &str) -> crate::markdown::Rendered {
    crate::markdown::render(text.strip_prefix('\u{feff}').unwrap_or(text))
}

/// [`has_marks`] of each of `lines`; with `bom`, not counting the byte
/// order mark the first one starts with.
fn marks_of(lines: &[Line], bom: bool) -> Vec<bool> {
    let mut marked: Vec<bool> = lines.iter().map(has_marks).collect();
    if let (true, Some(first), Some(line)) = (bom, marked.first_mut(), lines.first()) {
        *first = line
            .spans
            .iter()
            .flat_map(|s| s.content.chars())
            .skip(1)
            .any(is_marked);
    }
    marked
}

/// Whether `line` holds a character drawn as a [`mark`] (looked for by
/// its first byte first, [`may_mark`]: decoding every line is slow).
fn has_marks(line: &Line) -> bool {
    line.spans
        .iter()
        .any(|s| s.content.bytes().any(may_mark) && s.content.chars().any(is_marked))
}

/// [`row_count_hanging`] knowing whether `line` has marks
/// ([`has_marks`]) and whether it starts with the byte order mark of the
/// text ([`TextDoc::bom_at`]: not a mark, so not in `marked` either).
fn rows_counted(line: &Line, width: usize, hang: Option<&Line>, marked: bool, bom: bool) -> usize {
    // A character is never wider than its UTF-8 length, so a line with no
    // more bytes than columns fits in one row (the common case). A
    // [`mark`] is wider: a short line with one is counted.
    let bytes: usize = line.spans.iter().map(|s| s.content.len()).sum();
    if bytes <= width && !marked {
        return 1;
    }
    if hang.is_some() {
        return wrapped(line, width, hang, bom).len();
    }
    let chars = line.spans.iter().flat_map(|s| s.content.chars());
    // The common case is counted without the `skip`: it is slower.
    if bom {
        rows_of_chars(chars.skip(1), width)
    } else {
        rows_of_chars(chars, width)
    }
}

/// Number of rows `chars` take in `width` columns, broken at any
/// character.
fn rows_of_chars(chars: impl Iterator<Item = char>, width: usize) -> usize {
    let mut rows = 1;
    let mut row_width = 0;
    for ch in chars {
        let cw = char_width(ch);
        if row_width + cw > width && row_width > 0 {
            rows += 1;
            row_width = 0;
        }
        row_width += cw;
    }
    rows
}

/// Draw `doc` inside `block`, scrolled by `offset` display rows, with
/// the text chosen by `selection` reversed (when it was chosen in this
/// view). The highlighted language is named at the bottom left of the
/// border. Returns the size of the text area and the offset limited to it
/// ([`clamp_offset`]), for the caller to keep, and the view for the mouse.
pub fn draw(
    f: &mut Frame,
    area: Rect,
    block: Block,
    doc: &TextDoc,
    offset: usize,
    selection: Option<&crate::text_select::Selection>,
) -> ((u16, u16), usize, crate::text_select::TextView) {
    let block = match bottom_label(doc) {
        Some(label) => block.title_bottom(Line::from(label).left_aligned()),
        None => block,
    };
    let inner = block.inner(area);
    let offset = clamp_offset(doc, inner.width, inner.height, offset);
    // Laid out once, for the text and for the choice on it.
    let (rows, sources) = numbered(
        visible(doc, inner.width, inner.height, offset),
        inner.height,
    );
    f.render_widget(Paragraph::new(rows).block(block), area);
    let view = crate::text_select::TextView {
        inner,
        offset,
        doc: doc.id,
    };
    if let Some(sel) = selection.filter(|s| s.view == view) {
        crate::text_select::paint(f.buffer_mut(), doc, sel, &sources);
    }
    ((inner.width, inner.height), offset, view)
}

/// Label at the bottom left of the border: the highlighted language, or
/// for Markdown which view is shown.
fn bottom_label(doc: &TextDoc) -> Option<String> {
    match &doc.renderer {
        Renderer::Markdown => Some(" Markdown ".to_string()),
        Renderer::Syntax(_) | Renderer::Plain if doc.is_markdown() => {
            Some(" Markdown source ".to_string())
        }
        Renderer::Syntax(name) => Some(format!(" {name} ")),
        _ => None,
    }
}

/// Bytes read for the pane preview (`P`); longer files are cut here.
pub const PREVIEW_MAX_BYTES: usize = 256 * 1024;

/// What the pane preview shows for the entry under the cursor.
pub enum PreviewContent {
    Text(TextDoc),
    /// Not previewable as text; the reason is shown instead.
    Message(String),
}

/// Text preview in the pane opposite to the active one (`P`). It follows
/// the cursor; the last loaded file is cached until the cursor moves to
/// another entry or the file changes on disk. Files are read in the
/// background ([`crate::text_load`]); see [`App::sync_text_preview`].
///
/// [`App::sync_text_preview`]: crate::app::App::sync_text_preview
pub struct PanePreview {
    /// Entry the content was loaded for (see [`PreviewKey`]).
    source: Option<PreviewKey>,
    /// Entry being read in the background; its result replaces `content`.
    wanted: Option<PreviewKey>,
    pub content: PreviewContent,
    /// Markdown files are shown as source instead of rendered (`m`); kept
    /// while the cursor moves to other files.
    pub markdown_source: bool,
    /// HTML files are shown as text instead of drawn as images (`T`);
    /// kept while the cursor moves to other files.
    pub html_source: bool,
}

/// What the pane preview shows: the entry's ssh host (`None`: local),
/// path and modification time.
pub type PreviewKey = (Option<String>, PathBuf, Option<SystemTime>);

impl PanePreview {
    pub fn new() -> Self {
        Self {
            source: None,
            wanted: None,
            content: PreviewContent::Message(String::new()),
            markdown_source: false,
            html_source: false,
        }
    }

    /// `m`: switch a Markdown preview between rendered and source, without
    /// reading the file again. Returns whether the source is now shown, or
    /// `None` when the preview is not showing Markdown.
    pub fn toggle_markdown(&mut self) -> Option<bool> {
        let PreviewContent::Text(doc) = &mut self.content else {
            return None;
        };
        if !doc.toggle_markdown() {
            return None;
        }
        self.markdown_source = doc.shows_markdown_source();
        Some(self.markdown_source)
    }

    /// Show `text` instead of the file, and read the file at the next
    /// sync.
    pub fn hold(&mut self, text: String) {
        self.source = None;
        self.wanted = None;
        self.content = PreviewContent::Message(text);
    }

    /// Whether `key` is shown or being read (nothing to do for it).
    pub fn has(&self, key: &PreviewKey) -> bool {
        self.source.as_ref() == Some(key) || self.wanted.as_ref() == Some(key)
    }

    /// Show `content` for `key` (`None`: no entry).
    pub fn show(&mut self, key: Option<PreviewKey>, mut content: PreviewContent) {
        if let PreviewContent::Text(doc) = &mut content {
            doc.show_markdown_source(self.markdown_source);
        }
        self.content = content;
        self.source = key;
        self.wanted = None;
    }

    /// `key` is being read: show `loading` meanwhile, unless the same file
    /// is shown (changed on disk; its old contents stay until the new).
    pub fn wait_for(&mut self, key: PreviewKey, loading: &str) {
        let same_file = self
            .source
            .as_ref()
            .is_some_and(|(host, path, _)| *host == key.0 && *path == key.1);
        if !same_file {
            self.source = None;
            self.content = PreviewContent::Message(loading.to_string());
        }
        self.wanted = Some(key);
    }

    /// The entry being read, whose result is to be shown ([`PanePreview::show`]).
    pub fn wanted(&self) -> Option<&PreviewKey> {
        self.wanted.as_ref()
    }
}

/// Decode the start of a file read for the preview. A multi-byte character
/// cut at the end is dropped; any other invalid UTF-8 or a NUL byte means
/// the file is binary (`None`).
pub fn decode_prefix(bytes: &[u8]) -> Option<&str> {
    let text = match std::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) if e.error_len().is_none() => std::str::from_utf8(&bytes[..e.valid_up_to()]).ok()?,
        Err(_) => return None,
    };
    (!looks_binary(text)).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(path: &str, first: &str) -> Option<String> {
        detect_syntax(&PathBuf::from(path), first).map(|s| s.name.clone())
    }

    fn text_of(line: &Line) -> String {
        line.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn detects_language_from_extension_name_and_shebang() {
        assert_eq!(name("src/main.rs", "").as_deref(), Some("Rust"));
        assert_eq!(name("a.py", "").as_deref(), Some("Python"));
        assert_eq!(name("Makefile", "").as_deref(), Some("Makefile"));
        assert_eq!(
            name("run", "#!/usr/bin/env python3").as_deref(),
            Some("Python")
        );
        assert_eq!(
            name("run", "#!/bin/bash").as_deref(),
            Some("Bourne Again Shell (bash)")
        );
        assert_eq!(name("notes.txt", "hello"), None);
        assert_eq!(name("README", "hello"), None);
    }

    #[test]
    fn to_span_keeps_foreground_and_font_style_only() {
        use syntect::highlighting::{Color as C, Style as S};
        let red = C {
            r: 200,
            g: 10,
            b: 20,
            a: 255,
        };
        let style = S {
            foreground: red,
            background: C::WHITE,
            font_style: FontStyle::BOLD | FontStyle::ITALIC,
        };
        let span = to_span(style, "fn\n", None);
        assert_eq!(span.content, "fn");
        assert_eq!(span.style.fg, Some(Color::Rgb(200, 10, 20)));
        assert_eq!(span.style.bg, None);
        assert!(span.style.add_modifier.contains(Modifier::BOLD));
        assert!(span.style.add_modifier.contains(Modifier::ITALIC));
        // The theme's default text colour is left to the terminal.
        let plain = to_span(style, "x\r\n", Some(red));
        assert_eq!(plain.content, "x");
        assert_eq!(plain.style.fg, None);
    }

    #[test]
    fn highlighting_colours_code_and_keeps_text() {
        let doc = TextDoc::for_file(
            "a.rs".into(),
            Path::new("a.rs"),
            "fn main() {\n    // hi\n}\n",
        );
        assert_eq!(doc.renderer, Renderer::Syntax("Rust".into()));
        assert_eq!(doc.line_count(), 3);
        assert_eq!(text_of(&doc.lines[0]), "fn main() {");
        assert_eq!(text_of(&doc.lines[1]), "    // hi");
        assert!(doc.lines[0].spans.iter().any(|s| s.style.fg.is_some()));
    }

    #[test]
    fn only_the_first_lines_are_highlighted() {
        let text = "let x = 1;\n".repeat(HIGHLIGHT_MAX_LINES + 5);
        let doc = TextDoc::for_file("a.rs".into(), Path::new("a.rs"), &text);
        assert_eq!(doc.line_count(), HIGHLIGHT_MAX_LINES + 5);
        assert!(doc.lines[0].spans.len() > 1);
        let last = &doc.lines[HIGHLIGHT_MAX_LINES + 1];
        assert_eq!(last.spans.len(), 1);
        assert_eq!(last.spans[0].style, Style::default());
    }

    #[test]
    fn unknown_and_nul_text_stays_plain() {
        let doc = TextDoc::for_file("a.txt".into(), Path::new("a.txt"), "hello\n");
        assert_eq!(doc.renderer, Renderer::Plain);
        let doc = TextDoc::for_file("a.rs".into(), Path::new("a.rs"), "fn\0x\n");
        assert_eq!(doc.renderer, Renderer::Plain);
    }

    #[test]
    fn diff_lines_are_coloured_by_kind() {
        let doc = TextDoc::diff("d".into(), "@@ -1 +1 @@\n-a\n+b\n c\n");
        let fgs: Vec<_> = doc.lines.iter().map(|l| l.style.fg).collect();
        assert_eq!(
            fgs,
            [
                Some(Color::Cyan),
                Some(Color::Red),
                Some(Color::Green),
                None
            ]
        );
    }

    #[test]
    fn wrap_line_splits_spans_by_display_width() {
        let red = Style::default().fg(Color::Red);
        let line = Line::from(vec![Span::styled("abcd", red), Span::raw("日本語")]);
        let rows = wrap_line(&line, 5);
        let texts: Vec<String> = rows.iter().map(text_of).collect();
        // "abcd" + "日" would be 6 columns, so "日" moves to the next row.
        assert_eq!(texts, ["abcd", "日本", "語"]);
        assert_eq!(rows[0].spans[0].style, red);
        assert_eq!(rows[1].spans[0].style, Style::default());

        let rows = wrap_line(&Line::from(vec![Span::styled("abcdef", red)]), 4);
        assert_eq!(rows.iter().map(text_of).collect::<Vec<_>>(), ["abcd", "ef"]);
        assert!(rows.iter().all(|r| r.spans[0].style == red));
    }

    #[test]
    fn wrap_line_edge_cases() {
        // Empty line: one empty row.
        assert_eq!(wrap_line(&Line::raw(""), 10).len(), 1);
        // A wide character in a 1-column area still gets shown.
        let rows = wrap_line(&Line::raw("日本"), 1);
        assert_eq!(rows.iter().map(text_of).collect::<Vec<_>>(), ["日", "本"]);
        // Line-level style (diff colours) is kept on the wrapped rows.
        let rows = wrap_line(&Line::styled("abc", Style::default().fg(Color::Red)), 2);
        assert!(rows.iter().all(|r| r.spans[0].style.fg == Some(Color::Red)));
    }

    #[test]
    fn row_count_matches_wrap_line() {
        let lines = [
            Line::raw(""),
            Line::raw("abc"),
            Line::raw("abcdefghij"),
            Line::raw("日本語のテキスト"),
            Line::from(vec![Span::raw("ab"), Span::raw("日本"), Span::raw("cdefg")]),
        ];
        for line in &lines {
            for width in 0..12 {
                assert_eq!(
                    row_count(line, width),
                    wrap_line(line, width).len(),
                    "{line} at {width}"
                );
            }
        }
    }

    #[test]
    fn wrap_hanging_breaks_between_words_and_indents_continuations() {
        let hang = Line::raw("  ");
        let wrap = |text: &str, width| {
            wrap_hanging(&Line::raw(text.to_string()), width, Some(&hang))
                .iter()
                .map(text_of)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            wrap("- alpha beta gamma", 10),
            ["- alpha", "  beta", "  gamma"]
        );
        // A word longer than the row is cut.
        assert_eq!(wrap("- abcdefghijk", 8), ["- abcdef", "  ghijk"]);
        // Japanese breaks between any two characters, and before / after
        // wide text inside English.
        assert_eq!(wrap("- 日本語の文章", 8), ["- 日本語", "  の文章"]);
        assert_eq!(wrap("- ab日本語", 7), ["- ab日", "  本語"]);
        // Styles survive the break.
        let red = Style::default().fg(Color::Red);
        let line = Line::from(vec![Span::raw("- "), Span::styled("red words", red)]);
        let rows = wrap_hanging(&line, 7, Some(&hang));
        assert_eq!(rows[1].spans[1].style, red);
        assert_eq!(rows[1].spans[0].content, "  ");
        // Closing punctuation does not start a row, opening brackets do
        // not end one.
        assert_eq!(wrap("- あいう。えお", 8), ["- あい", "  う。え", "  お"]);
        assert_eq!(wrap("- あい（う）", 8), ["- あい", "  （う）"]);
        // A hang wider than the area is dropped.
        assert_eq!(wrap("abcdef", 2), ["ab", "cd", "ef"]);
    }

    #[test]
    fn row_count_hanging_matches_wrap_hanging() {
        let hang = Line::raw("│ ");
        let lines = [
            Line::raw("│ quoted words that wrap"),
            Line::raw("│ 日本語の引用文がここに続きます"),
            Line::raw("│ mixed 日本語 and English words"),
            Line::raw("    leading spaces stay"),
        ];
        for line in &lines {
            for width in 0..20 {
                assert_eq!(
                    row_count_hanging(line, width, Some(&hang)),
                    wrap_hanging(line, width, Some(&hang)).len(),
                    "{line} at {width}"
                );
            }
        }
    }

    #[test]
    fn markdown_files_render_and_switch_to_source() {
        let mut doc = TextDoc::for_file("r.md".into(), Path::new("R.MD"), "# T\n\n- a\n");
        assert_eq!(doc.renderer, Renderer::Markdown);
        assert!(doc.is_markdown() && !doc.shows_markdown_source());
        assert_eq!(doc.lines.len(), doc.hangs.len());
        assert_eq!(text_of(&doc.lines[2]), "• a");
        assert_eq!(bottom_label(&doc).unwrap(), " Markdown ");
        assert!(doc.toggle_markdown());
        assert_eq!(doc.renderer, Renderer::Syntax("Markdown".into()));
        assert!(doc.hangs.is_empty());
        assert_eq!(text_of(&doc.lines[2]), "- a");
        assert_eq!(bottom_label(&doc).unwrap(), " Markdown source ");
        let mut plain = TextDoc::plain("t".into(), "x\n");
        assert!(!plain.toggle_markdown());
        assert!(is_markdown(Path::new("a.markdown")));
        assert!(!is_markdown(Path::new("a.mdx")));
    }

    #[test]
    fn visible_rows_wraps_markdown_with_hanging_indent() {
        let doc = TextDoc::markdown("m".into(), "- one two three\n");
        let rows = visible_rows(&doc, 10, 3, 0);
        assert_eq!(
            rows.iter().map(text_of).collect::<Vec<_>>(),
            ["0 • one", "1   two", "2   three"]
        );
        let rows = visible_rows(&doc, 10, 2, 1);
        assert_eq!(
            rows.iter().map(text_of).collect::<Vec<_>>(),
            ["0   two", "1   three"]
        );
    }

    #[test]
    fn visible_rows_scrolls_by_wrapped_rows() {
        // Width 6 leaves 4 columns for text after "0 " / "1 " numbers.
        let doc = TextDoc::plain("t".into(), "abcdefgh\nij\nkl\n");
        let texts = |off| {
            visible_rows(&doc, 6, 2, off)
                .iter()
                .map(text_of)
                .collect::<Vec<_>>()
        };
        assert_eq!(texts(0), ["0 abcd", "1 efgh"]);
        assert_eq!(texts(1), ["0 efgh", "1 ij"]);
        assert_eq!(texts(2), ["0 ij", "1 kl"]);
        assert_eq!(texts(50), ["0 ij", "1 kl"]);
        let short = TextDoc::plain("t".into(), "x\n");
        let rows = visible_rows(&short, 6, 3, 5);
        assert_eq!(rows.iter().map(text_of).collect::<Vec<_>>(), ["0 x"]);
        // Offsets beyond u16 work (files with more than 65,535 rows).
        let big = TextDoc::plain("t".into(), &"y\n".repeat(70_000));
        let rows = visible_rows(&big, 10, 1, 69_999);
        assert_eq!(rows.iter().map(text_of).collect::<Vec<_>>(), ["0 y"]);
        let rows = visible_rows(&short, 6, 3, 5);
        assert_eq!(rows.iter().map(text_of).collect::<Vec<_>>(), ["0 x"]);
    }

    /// All display rows of `doc` at `width` × `height`, without numbers.
    fn all_rows(doc: &TextDoc, width: u16, height: u16) -> Vec<String> {
        let tw = text_width(width, height);
        (0..doc.lines.len())
            .flat_map(|i| wrap_hanging(&doc.lines[i], tw, doc.hangs.get(i)))
            .map(|l| text_of(&l))
            .collect()
    }

    /// At [`max_offset`] the last wrapped row is on the bottom row and the
    /// screen is full; larger offsets are clamped to it.
    fn assert_bottom(doc: &TextDoc, width: u16, height: u16) {
        let all = all_rows(doc, width, height);
        let max = max_offset(doc, width, height);
        assert_eq!(max, all.len().saturating_sub(height as usize));
        assert!(max > 0, "test document should not fit on one screen");
        let shown: Vec<String> = visible_rows(doc, width, height, max)
            .iter()
            .map(|l| {
                let t = text_of(l);
                t.split_once(' ')
                    .map_or(t.clone(), |(_, rest)| rest.to_string())
            })
            .collect();
        assert_eq!(shown, all[max..]);
        for off in [max, max + 1, usize::MAX] {
            assert_eq!(clamp_offset(doc, width, height, off), max);
        }
        assert_eq!(clamp_offset(doc, width, height, max - 1), max - 1);
    }

    #[test]
    fn row_count_uses_display_width_of_japanese() {
        let line = Line::raw("あいうえおかきくけこ");
        // 20 columns: 3 characters (6 columns) per row of 6 columns, and
        // only 2 per row of 5 (a wide character never straddles rows).
        assert_eq!(row_count(&line, 6), 4);
        assert_eq!(row_count(&line, 5), 5);
        assert_eq!(row_count(&line, 20), 1);
        assert_eq!(row_count(&line, 6), wrap_line(&line, 6).len());
        assert_eq!(row_count(&line, 5), wrap_line(&line, 5).len());
        assert_eq!(row_count(&Line::raw("aあb"), 3), 2);
    }

    #[test]
    fn max_offset_counts_wrapped_rows() {
        // Width 8 leaves 6 columns: the first line takes 4 rows.
        let doc = TextDoc::plain("t".into(), "あいうえおかきくけこ\nab\n");
        assert_eq!(max_offset(&doc, 8, 2), 3);
        assert_eq!(
            visible_rows(&doc, 8, 2, usize::MAX)
                .iter()
                .map(text_of)
                .collect::<Vec<_>>(),
            ["0 こ", "1 ab"]
        );
        // Everything fits: no scrolling.
        assert_eq!(max_offset(&doc, 8, 10), 0);
        assert_eq!(clamp_offset(&doc, 8, 10, 5), 0);
        // A narrower screen has more rows to scroll.
        assert_eq!(max_offset(&doc, 7, 2), 4);
        let empty = TextDoc::plain("t".into(), "");
        assert_eq!(max_offset(&empty, 8, 2), 0);
    }

    #[test]
    fn bottom_shows_last_wrapped_row_for_every_renderer() {
        let long = "word ".repeat(30);
        let ja = "日本語の文章を折り返して表示します。".repeat(4);
        let plain = TextDoc::plain("t".into(), &format!("{long}\n{ja}\nend\n"));
        assert_eq!(plain.renderer, Renderer::Plain);
        assert_bottom(&plain, 20, 5);
        let rust = TextDoc::for_file(
            "a.rs".into(),
            Path::new("a.rs"),
            &format!("// {ja}\nfn main() {{ let s = \"{long}\"; }}\n"),
        );
        assert_eq!(rust.renderer, Renderer::Syntax("Rust".into()));
        assert_bottom(&rust, 20, 5);
        let diff = TextDoc::diff(
            "d".into(),
            &format!("--- a/x\n+++ b/x\n@@ -1 +1 @@\n-{long}\n+{ja}\n"),
        );
        assert_eq!(diff.renderer, Renderer::Diff);
        assert_bottom(&diff, 20, 5);
        // One paragraph is one line of the document but many rows.
        let md = TextDoc::markdown(
            "m".into(),
            &format!("# Title\n\n{long}\n\n- {ja}\n\n> {long}\n"),
        );
        assert_eq!(md.renderer, Renderer::Markdown);
        assert!(md.line_count() < all_rows(&md, 20, 5).len());
        assert_bottom(&md, 20, 5);
        assert_bottom(&md, 33, 4);
    }

    #[test]
    fn visible_rows_numbers_relative_rows_and_clamps_offset() {
        let doc = TextDoc::plain("t".into(), "a\nb\nc\nd\n");
        let rows = visible_rows(&doc, 10, 2, 1);
        assert_eq!(rows.iter().map(text_of).collect::<Vec<_>>(), ["0 b", "1 c"]);
        // Scrolling past the end stops at the last full page.
        let rows = visible_rows(&doc, 10, 2, 99);
        assert_eq!(rows.iter().map(text_of).collect::<Vec<_>>(), ["0 c", "1 d"]);
    }

    #[test]
    fn decode_prefix_handles_cut_characters_and_binary() {
        assert_eq!(decode_prefix(b"abc"), Some("abc"));
        let cut = &"あ".as_bytes()[..2];
        let bytes = [b"ok".as_slice(), cut].concat();
        assert_eq!(decode_prefix(&bytes), Some("ok"));
        assert_eq!(decode_prefix(&[0xff, b'a', b'b']), None);
        assert_eq!(decode_prefix(b"a\0b"), None);
    }

    /// A line with an escape sequence and a right-to-left override.
    const EVIL: &str = "x\u{1b}[31my\u{202e}z";

    #[test]
    fn control_and_direction_characters_are_drawn_as_marks() {
        assert_eq!(mark('\u{1b}').as_deref(), Some("^["));
        assert_eq!(mark('\0').as_deref(), Some("^@"));
        assert_eq!(mark('\r').as_deref(), Some("^M"));
        assert_eq!(mark('\u{7f}').as_deref(), Some("^?"));
        assert_eq!(mark('\u{9b}').as_deref(), Some("\u{27e8}U+009B\u{27e9}"));
        assert_eq!(mark('\u{202e}').as_deref(), Some("\u{27e8}U+202E\u{27e9}"));
        for c in ['\u{200f}', '\u{061c}', '\u{2028}', '\u{2067}'] {
            assert!(mark(c).is_some(), "{c:?}");
        }
        // A tab takes no cell, as before; other text is itself.
        for c in ['\t', 'a', ' ', 'あ', '\u{301}', '\u{27e8}'] {
            assert_eq!(mark(c), None, "{c:?}");
        }
        // Laid out as wide as it is drawn.
        for c in ['\u{1b}', '\0', '\u{7f}', '\u{9b}', '\u{202e}', '\u{2066}'] {
            let drawn = Line::raw(mark(c).unwrap()).width();
            assert_eq!(cell_width(c), drawn, "{c:?}");
        }
    }

    /// The text of the rows of `doc` drawn in `w` × `h` cells, and
    /// whether a cell holds ESC or U+202E.
    fn drawn_rows(doc: &TextDoc, w: u16, h: u16) -> (Vec<String>, bool) {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        term.draw(|f| {
            let _ = draw(f, f.area(), Block::default(), doc, 0, None);
        })
        .unwrap();
        let buf = term.backend().buffer();
        let mut raw = false;
        let rows = (0..h)
            .map(|y| {
                (0..w)
                    .map(|x| {
                        let s = buf[(x, y)].symbol();
                        raw |= s.contains(['\u{1b}', '\u{202e}']);
                        s
                    })
                    .collect()
            })
            .collect();
        (rows, raw)
    }

    #[test]
    fn every_renderer_draws_the_marks_and_keeps_the_text() {
        let docs = [
            TextDoc::plain("p".into(), EVIL),
            TextDoc::for_file("r".into(), Path::new("a.rs"), &format!("// {EVIL}\n")),
            TextDoc::diff("d".into(), &format!("@@ -1 +1 @@\n+{EVIL}\n")),
            TextDoc::markdown("m".into(), &format!("{EVIL}\n")),
        ];
        for doc in &docs {
            let (rows, raw) = drawn_rows(doc, 40, 4);
            assert!(!raw, "{}: {rows:?}", doc.title);
            assert!(
                rows.iter()
                    .any(|r| r.contains("x^[[31my\u{27e8}U+202E\u{27e9}z")),
                "{}: {rows:?}",
                doc.title
            );
            // The document keeps the characters (what is copied or sent).
            let text: String = doc.lines.iter().map(text_of).collect();
            assert!(text.contains(EVIL), "{}: {text:?}", doc.title);
        }
    }

    #[test]
    fn marks_are_counted_as_wide_as_they_are_drawn() {
        let lines = [
            Line::raw("a\u{202e}b"),
            Line::raw("\u{1b}\u{1b}\u{1b}"),
            Line::from(vec![Span::raw("ab\u{2066}"), Span::raw("日本\u{7f}")]),
        ];
        for line in &lines {
            for width in 0..20 {
                let rows = wrap_line(line, width);
                assert_eq!(row_count(line, width), rows.len(), "{line} at {width}");
                // A row is wider than the area only for a mark that does
                // not fit any row.
                for row in &rows {
                    assert!(row.width() <= width.max(8), "{row} at {width}");
                }
            }
        }
        // Scrolled to the bottom, the last row shows (5 columns of text:
        // the mark wraps).
        let doc = TextDoc::plain("t".into(), "a\u{202e}b\nc\n");
        assert_eq!(max_offset(&doc, 7, 1), 3);
    }

    #[test]
    fn windows_line_endings_show_no_marks() {
        let code = "fn a() {}\r\n// x\r\nlet s = \"y\";\r\n";
        let md = "# T\r\n\r\npara\r\n\r\n```rust\r\nfn a() {}\r\n```\r\n";
        let mut source = TextDoc::markdown("s".into(), md);
        source.show_markdown_source(true);
        let docs = [
            TextDoc::for_file("r".into(), Path::new("a.rs"), code),
            TextDoc::for_file("y".into(), Path::new("a.py"), "x = 1\r\n# c\r\n"),
            TextDoc::plain("p".into(), code),
            TextDoc::diff("d".into(), "@@ -1 +1 @@\r\n-a\r\n+b\r\n"),
            TextDoc::markdown("m".into(), md),
            source,
        ];
        for doc in &docs {
            let (rows, _) = drawn_rows(doc, 40, 10);
            assert!(
                rows.iter().all(|r| !r.contains("^M")),
                "{}: {rows:?}",
                doc.title
            );
        }
    }

    #[test]
    fn the_shortcut_marks_the_same_characters() {
        for c in (0..=u32::from(char::MAX)).filter_map(char::from_u32) {
            assert_eq!(is_marked(c), is_marked_slow(c), "{c:?}");
        }
    }

    #[test]
    fn the_first_byte_finds_every_marked_character() {
        let marked: Vec<char> = (0..=u32::from(char::MAX))
            .filter_map(char::from_u32)
            .filter(|&c| is_marked(c))
            .collect();
        assert!(marked.len() > 60, "{}", marked.len());
        for &c in &marked {
            let mut buf = [0; 4];
            let first = c.encode_utf8(&mut buf).as_bytes()[0];
            assert!(may_mark(first), "{c:?}");
            // So a short line with one is counted as it is wrapped.
            let line = Line::raw(format!("a{c}b"));
            for width in [3, 4, 6, 9, 10] {
                assert_eq!(
                    row_count(&line, width),
                    wrap_line(&line, width).len(),
                    "{c:?} at {width}"
                );
            }
        }
    }

    /// The characters drawn as marks since #268.
    const UNSEEN: [char; 14] = [
        '\u{ad}', '\u{200b}', '\u{2060}', '\u{2061}', '\u{2062}', '\u{2063}', '\u{2064}',
        '\u{206a}', '\u{206b}', '\u{206c}', '\u{206d}', '\u{206e}', '\u{206f}', '\u{feff}',
    ];

    /// The rows of `doc` as drawn, and whether a character of [`UNSEEN`]
    /// reached the screen.
    fn drawn_unseen(doc: &TextDoc, w: u16, h: u16) -> (Vec<String>, bool) {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
        term.draw(|f| {
            let _ = draw(f, f.area(), Block::default(), doc, 0, None);
        })
        .unwrap();
        let buf = term.backend().buffer();
        let rows: Vec<String> = (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect())
            .collect();
        let raw = rows.iter().any(|r| r.contains(UNSEEN));
        (rows, raw)
    }

    #[test]
    fn unseen_characters_are_drawn_as_marks() {
        for c in UNSEEN {
            let code = u32::from(c);
            let want = format!("\u{27e8}U+{code:04X}\u{27e9}");
            assert_eq!(mark(c).as_deref(), Some(want.as_str()), "{c:?}");
            // Laid out as wide as it is drawn, not in no cell.
            assert_eq!(cell_width(c), Line::raw(want).width(), "{c:?}");
        }
        // The joiners are part of emoji and of some scripts: themselves.
        for c in ['\u{200c}', '\u{200d}'] {
            assert_eq!(mark(c), None, "{c:?}");
            assert_eq!(cell_width(c), 0, "{c:?}");
        }
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467} \u{0646}\u{200c}\u{0647}";
        let doc = TextDoc::plain("p".into(), family);
        assert_eq!(doc.marked, [false]);
        assert!(!drawn_unseen(&doc, 40, 2).0[0].contains("U+"));
    }

    #[test]
    fn every_renderer_draws_the_unseen_characters_as_marks_and_keeps_the_text() {
        let evil = "a\u{200b}b\u{ad}c\u{feff}d\u{2062}";
        let docs = [
            TextDoc::plain("p".into(), evil),
            TextDoc::for_file("r".into(), Path::new("a.rs"), &format!("// {evil}\n")),
            TextDoc::diff("d".into(), &format!("@@ -1 +1 @@\n+{evil}\n")),
            TextDoc::markdown("m".into(), &format!("{evil}\n")),
        ];
        for doc in &docs {
            let (rows, raw) = drawn_unseen(doc, 60, 4);
            let all = rows.concat();
            assert!(!raw, "{}: {rows:?}", doc.title);
            for code in ["200B", "00AD", "FEFF", "2062"] {
                let want = format!("\u{27e8}U+{code}\u{27e9}");
                assert!(all.contains(&want), "{}: {code} in {rows:?}", doc.title);
            }
            // The document keeps the characters themselves.
            let text: String = doc.lines.iter().map(text_of).collect();
            assert!(text.contains(evil), "{}: {text:?}", doc.title);
            assert_marks_kept(doc);
        }
    }

    #[test]
    fn unseen_characters_are_counted_as_wide_as_they_are_drawn() {
        for c in UNSEEN {
            let line = Line::raw(format!("a{c}b"));
            for width in 0..20 {
                let rows = wrap_line(&line, width);
                assert_eq!(row_count(&line, width), rows.len(), "{c:?} at {width}");
                for row in &rows {
                    assert!(row.width() <= width.max(8), "{row} at {width}");
                }
            }
            // 5 columns of text: `a`, the mark (a row of its own) and `b`,
            // then `c`. Scrolled to the bottom, the last row shows.
            let doc = TextDoc::plain("t".into(), &format!("a{c}b\nc\n"));
            assert_eq!(max_offset(&doc, 7, 1), 3, "{c:?}");
        }
        // The joiners take no cell and no row.
        let doc = TextDoc::plain("t".into(), "a\u{200d}b\nc\n");
        assert_eq!(max_offset(&doc, 7, 1), 1);
    }

    #[test]
    fn the_byte_order_mark_at_the_start_of_the_text_is_not_a_mark() {
        let text = "\u{feff}# abc\n\n\u{feff}de\n";
        let mut source = TextDoc::markdown("s".into(), text);
        source.show_markdown_source(true);
        let docs = [
            TextDoc::plain("p".into(), text),
            TextDoc::for_file("r".into(), Path::new("a.rs"), text),
            source,
        ];
        let mark = "\u{27e8}U+FEFF\u{27e9}";
        for doc in &docs {
            let (rows, _) = drawn_unseen(doc, 40, 6);
            // Only the one in the middle of the text is marked.
            assert!(!rows[0].contains("U+"), "{}: {rows:?}", doc.title);
            assert!(rows[0].contains("abc"), "{}: {rows:?}", doc.title);
            assert_eq!(rows.concat().matches(mark).count(), 1, "{}", doc.title);
            assert!(
                rows.iter().any(|r| r.contains(&format!("{mark}de"))),
                "{}: {rows:?}",
                doc.title
            );
            // The document keeps it, and its line is counted as it is
            // drawn: in one row where the text without it fits.
            assert!(
                text_of(&doc.lines[0]).starts_with('\u{feff}'),
                "{}",
                doc.title
            );
            assert!(!doc.marked[0], "{}", doc.title);
            for (i, line) in doc.lines.iter().enumerate() {
                for width in [0, 1, 3, 5, 8, 9, 12, 40] {
                    assert_eq!(
                        doc.rows_of(i, width),
                        wrapped(line, width, doc.hangs.get(i), doc.bom_at(i)).len(),
                        "{} line {i} at {width}",
                        doc.title
                    );
                }
            }
            assert_eq!(doc.rows_of(0, 5), 1, "{}", doc.title);
        }
        // 3 columns of text: `abc` is one row with the mark before it.
        let doc = TextDoc::plain("t".into(), "\u{feff}abc\nd\n");
        assert_eq!(max_offset(&doc, 5, 1), 1);
        // A second one at the start is text, and so is one that starts
        // another line or a line of a diff (not the start of a file).
        let doc = TextDoc::plain("t".into(), "\u{feff}\u{feff}a\n\u{feff}b\n");
        assert_eq!(doc.marked, [true, true]);
        let (rows, _) = drawn_unseen(&doc, 40, 2);
        assert_eq!(rows[0].trim_end(), format!("0 {mark}a"));
        assert_eq!(rows[1].trim_end(), format!("1 {mark}b"));
        let doc = TextDoc::diff("d".into(), "\u{feff}a\n");
        assert_eq!(doc.marked, [true]);
        assert!(drawn_unseen(&doc, 40, 2).0[0].contains(mark));
    }

    /// The style of the cell where `what` starts in the drawn `doc`.
    fn style_of(doc: &TextDoc, what: &str) -> Style {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 8)).unwrap();
        term.draw(|f| {
            let _ = draw(f, f.area(), Block::default(), doc, 0, None);
        })
        .unwrap();
        let buf = term.backend().buffer();
        for y in 0..8 {
            let row: Vec<&str> = (0..40).map(|x| buf[(x, y)].symbol()).collect();
            if let Some(at) = row.concat().find(what) {
                // Only ASCII before it in these rows: a byte is a cell.
                return buf[(u16::try_from(at).unwrap(), y)].style();
            }
        }
        panic!("{what} is not drawn");
    }

    #[test]
    fn rendered_markdown_is_made_without_the_byte_order_mark() {
        let mark = "\u{27e8}U+FEFF\u{27e9}";
        // The first block is what it is without the mark: a heading (in
        // its colour, as without the mark), a table, a list.
        let with = TextDoc::markdown("m".into(), "\u{feff}# abc\n\ntext\n");
        let without = TextDoc::markdown("m".into(), "# abc\n\ntext\n");
        assert_ne!(style_of(&without, "abc"), style_of(&without, "text"));
        assert_eq!(style_of(&with, "abc"), style_of(&without, "abc"));
        for body in [
            "# abc\n\ntext\n",
            "| a | b |\n|---|---|\n| c | d |\n",
            "- one\n- two\n",
            "> quote\n",
        ] {
            let mut with = TextDoc::markdown("m".into(), &format!("\u{feff}{body}"));
            let without = TextDoc::markdown("m".into(), body);
            let texts = |d: &TextDoc| d.lines.iter().map(text_of).collect::<Vec<_>>();
            assert_eq!(texts(&with), texts(&without), "{body:?}");
            assert_eq!(with.hangs, without.hangs, "{body:?}");
            let (rows, raw) = drawn_unseen(&with, 40, 6);
            assert!(!raw && !rows.concat().contains("U+"), "{body:?}: {rows:?}");
            assert_marks_kept(&with);
            // The source keeps the mark, unmarked; and back again.
            with.show_markdown_source(true);
            assert!(text_of(&with.lines[0]).starts_with('\u{feff}'), "{body:?}");
            assert!(with.bom_at(0) && !with.marked[0], "{body:?}");
            assert!(!drawn_unseen(&with, 40, 6).0.concat().contains("U+"));
            with.show_markdown_source(false);
            assert_eq!(texts(&with), texts(&without), "{body:?}");
            assert!(!with.bom_at(0), "{body:?}");
            assert_marks_kept(&with);
        }
        // One that is not the start of the file is marked, also where it
        // starts the first line drawn; as in the source.
        for text in [
            "\n\n\u{feff}hidden\n",
            "[a]: http://x\n\n\u{feff}hidden\n",
            "   \u{feff}hidden\n",
            "*\u{feff}x* y\n",
            "\u{feff}\u{feff}hidden\n",
        ] {
            let mut doc = TextDoc::markdown("m".into(), text);
            for _ in 0..2 {
                let (rows, raw) = drawn_unseen(&doc, 40, 6);
                assert!(!raw, "{text:?}: {rows:?}");
                assert_eq!(rows.concat().matches(mark).count(), 1, "{text:?}: {rows:?}");
                for i in 0..doc.lines.len() {
                    for width in [0, 3, 5, 9, 12, 40] {
                        assert_eq!(
                            doc.rows_of(i, width),
                            wrapped(&doc.lines[i], width, doc.hangs.get(i), doc.bom_at(i)).len(),
                            "{text:?} line {i} at {width}"
                        );
                    }
                }
                doc.show_markdown_source(true);
            }
        }
    }

    #[test]
    fn a_carriage_return_before_the_line_ending_shows_in_every_renderer() {
        let text = "let a = 1;\r\r\n";
        for doc in [
            TextDoc::for_file("r".into(), Path::new("a.rs"), text),
            TextDoc::plain("p".into(), text),
        ] {
            let (rows, _) = drawn_rows(&doc, 30, 3);
            assert!(rows[0].contains("let a = 1;^M"), "{}: {rows:?}", doc.title);
            assert_eq!(text_of(&doc.lines[0]), "let a = 1;\r", "{}", doc.title);
        }
    }

    /// What a document keeps of each line's marks is what counting the
    /// line again finds, however it was made, and its rows are counted
    /// as they are wrapped.
    fn assert_marks_kept(doc: &TextDoc) {
        let found: Vec<bool> = doc
            .lines
            .iter()
            .map(|l| l.spans.iter().any(|s| s.content.chars().any(is_marked)))
            .collect();
        assert_eq!(doc.marked, found, "{}", doc.title);
        for (i, line) in doc.lines.iter().enumerate() {
            for width in [0, 3, 5, 9, 12, 40] {
                assert_eq!(
                    doc.rows_of(i, width),
                    wrap_hanging(line, width, doc.hangs.get(i)).len(),
                    "{} line {i} at {width}",
                    doc.title
                );
            }
        }
    }

    #[test]
    fn every_document_keeps_the_marks_of_its_lines() {
        let text =
            format!("plain\n{EVIL}\n\tx\n- a \u{2066}b\n\n| a | \u{1b} |\n|---|---|\n| c | d |\n");
        let mut md = TextDoc::markdown("m".into(), &text);
        assert_marks_kept(&md);
        assert!(md.marked.iter().any(|&m| m) && md.marked.iter().any(|&m| !m));
        md.show_markdown_source(true);
        assert_marks_kept(&md);
        md.show_markdown_source(false);
        assert_marks_kept(&md);
        for doc in [
            TextDoc::plain("p".into(), &text),
            TextDoc::for_file("r".into(), Path::new("a.rs"), &text),
            TextDoc::for_file("b".into(), Path::new("a.rs"), &format!("\0{text}")),
            TextDoc::diff("d".into(), &format!("@@ -1 +1 @@\n+{EVIL}\n-x\n")),
        ] {
            assert_marks_kept(&doc);
        }
    }
}
