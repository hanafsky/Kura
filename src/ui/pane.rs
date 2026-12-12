//! The file list of a pane.

use crate::{
    app::{App, Pane},
    columns::{self, Columns},
    git::FileStatus,
    i18n::{tf, Tr},
    line_numbers::{self, LineNumbers},
    mode::{Mode, PaneType},
    mouse::{ListArea, ScreenMap},
    watch::{self, Recency},
};
use ratatui::{
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, ListState, Paragraph},
    Frame,
};
use std::{path::PathBuf, time::SystemTime};

/// The file list of `pane` drawn in `area`: where it is, for the mouse.
fn draw_pane_list(f: &mut Frame, area: Rect, app: &App, pane: &Pane, active: bool) -> ListArea {
    let offset = draw_pane(
        f,
        area,
        pane,
        active,
        app.session_start,
        &app.homes,
        pane_extras(app, pane),
    );
    ListArea {
        area,
        offset,
        len: pane.items.len(),
    }
}

/// One of the two panes on its side of `panes` (left, right), while the
/// mode draws something else on the other side: the active pane
/// (`active`) beside a preview, or the other pane beside a list of the
/// mode.
pub(super) fn draw_one_pane(
    f: &mut Frame,
    app: &App,
    panes: [Rect; 2],
    active: bool,
    screen: &mut ScreenMap,
) {
    let left = (app.active == PaneType::Left) == active;
    let (area, pane) = if left {
        (panes[0], &app.left)
    } else {
        (panes[1], &app.right)
    };
    let list = draw_pane_list(f, area, app, pane, active);
    // Where the side of `area` goes in the map.
    if area == panes[0] {
        screen.left = Some(list);
    } else {
        screen.right = Some(list);
    }
}

/// Both file lists, in `panes` (left, right).
pub(super) fn draw_both_panes(f: &mut Frame, app: &App, panes: [Rect; 2], screen: &mut ScreenMap) {
    let left_active = app.active == PaneType::Left;
    screen.left = Some(draw_pane_list(f, panes[0], app, &app.left, left_active));
    screen.right = Some(draw_pane_list(f, panes[1], app, &app.right, !left_active));
    // An entry dragged with the mouse would be dropped here, or
    // the files dropped from outside go here.
    let outside_to = match &app.mode {
        Mode::Drop { offer, .. } if offer.from == crate::drop::DropFrom::Outside => Some(offer.to),
        _ => None,
    };
    match app.drag_hover.or(outside_to) {
        Some(PaneType::Left) => highlight_border(f, panes[0]),
        Some(PaneType::Right) => highlight_border(f, panes[1]),
        None => {}
    }
}

/// Colour the border lines of the pane in `area` (not its titles), where
/// an entry dragged with the mouse would be dropped.
fn highlight_border(f: &mut Frame, area: Rect) {
    let buf = f.buffer_mut();
    let area = area.intersection(buf.area);
    if area.width < 2 || area.height < 2 {
        return;
    }
    let (right, bottom) = (area.right() - 1, area.bottom() - 1);
    for y in area.top()..=bottom {
        for x in area.left()..=right {
            let edge = y == area.top() || y == bottom || x == area.left() || x == right;
            if !edge {
                continue;
            }
            let cell = &mut buf[(x, y)];
            if matches!(cell.symbol(), "─" | "│" | "┌" | "┐" | "└" | "┘") {
                cell.set_fg(Color::Cyan);
            }
        }
    }
}

/// Color of a git status symbol.
fn git_status_style(status: FileStatus) -> Style {
    let color = match status {
        FileStatus::Modified | FileStatus::DirtyDir => Color::Yellow,
        FileStatus::Added => Color::Green,
        FileStatus::Deleted | FileStatus::Conflicted => Color::Red,
        FileStatus::Renamed => Color::Cyan,
        FileStatus::Untracked => Color::Magenta,
        FileStatus::Ignored => Color::DarkGray,
    };
    Style::default().fg(color)
}

/// Extra style for a file changed recently (keeps the type colour).
pub(super) fn recency_style(recency: Option<Recency>) -> Style {
    match recency {
        Some(Recency::Recent) => Style::default()
            .bg(Color::DarkGray)
            .add_modifier(Modifier::BOLD),
        Some(Recency::SinceStart) => Style::default().add_modifier(Modifier::UNDERLINED),
        None => Style::default(),
    }
}

/// What a pane shows besides its listing: the folder totals (`I`) and
/// the free space of its disk.
#[derive(Clone, Copy)]
pub(super) struct PaneExtras<'a> {
    pub(super) sizes: Option<&'a crate::dir_size::Sizes>,
    pub(super) free: Option<u64>,
    /// `[general] line_numbers` (#228).
    pub(super) numbers: LineNumbers,
}

/// Nothing besides the listing; no line numbers (the setting's default
/// comes from [`pane_extras`]).
impl Default for PaneExtras<'_> {
    fn default() -> Self {
        PaneExtras {
            sizes: None,
            free: None,
            numbers: LineNumbers::Off,
        }
    }
}

fn pane_extras<'a>(app: &'a App, pane: &Pane) -> PaneExtras<'a> {
    PaneExtras {
        sizes: Some(&app.background.sizes),
        free: app
            .config_file
            .settings
            .free_space()
            .then(|| app.background.free_space.of(&pane.location))
            .flatten(),
        numbers: app.config_file.settings.line_numbers(),
    }
}

pub(super) fn draw_pane(
    f: &mut Frame,
    area: Rect,
    pane: &Pane,
    active: bool,
    session_start: SystemTime,
    homes: &[PathBuf],
    extras: PaneExtras,
) -> usize {
    let now = SystemTime::now();
    let mut title = format!(" {} ", crate::archive::shown(&pane.location.display(homes)));
    // Inside an archive (#204): which kind, and that it is read-only.
    if let Some(kind) = pane
        .location
        .archive()
        .and_then(|outer| crate::archive::kind(outer.path()))
    {
        let kind = kind.label();
        title.push_str(&tf!("[{kind}, read-only] ", "[{kind}・読み取り専用] "));
    }
    if pane.git_filter_active() {
        title.push_str(Tr::new("[changed only] ", "[変更のみ] ").get());
    }
    match pane.hiding {
        crate::app::Hiding::All => title.push_str(Tr::new("[no hidden] ", "[隠しなし] ").get()),
        // Also the names of `[startup] hide` (#214).
        crate::app::Hiding::Nothing if !pane.hide.is_empty() => {
            title.push_str(Tr::new("[all shown] ", "[すべて表示] ").get());
        }
        _ => {}
    }
    if pane.ignore_filter_active() {
        title.push_str(Tr::new("[no ignored] ", "[無視なし] ").get());
    }
    if let Some(mask) = &pane.mask {
        let m = mask.as_str();
        title.push_str(&tf!("[mask: {m}] ", "[絞り込み: {m}] "));
    }
    let title_style = Style::default()
        .fg(if active { Color::Yellow } else { Color::White })
        .add_modifier(Modifier::BOLD);
    // On the right, so a long path does not hide it.
    let order = format!(
        " {} ",
        crate::fs_utils::sort_indicator(pane.sort, pane.reverse)
    );
    let mut block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(title, title_style))
        .title(Line::from(Span::styled(order, title_style)).right_aligned());
    if let Some(free) = extras.free {
        let free = format!(" {} ", crate::dir_size::free_text(free));
        let style = Style::default().fg(Color::DarkGray);
        block = block.title_bottom(Line::from(Span::styled(free, style)).right_aligned());
    }
    // The rows shown: scrolled only as far as needed to show the cursor.
    let inner = block.inner(area);
    let height = usize::from(inner.height);
    let len = pane.items.len();
    let cursor = pane.selected.min(len.saturating_sub(1));
    let first = line_numbers::first_row(cursor, height);
    // Cells left for the name: the borders, `>> `, the marker and the git
    // status column (inside a repository) are fixed.
    let fixed = 2 + 3 + 2 + if pane.git_column() { 2 } else { 0 };
    let avail = (area.width as usize).saturating_sub(fixed);
    // The line numbers (#228) go before the columns, but not when they
    // would leave the name hardly any room.
    let numbers_width = match line_numbers::width(extras.numbers, len) {
        w if avail.saturating_sub(w) >= line_numbers::NAME_ROOM => w,
        _ => 0,
    };
    let avail = avail.saturating_sub(numbers_width);
    let columns = if pane.show_columns {
        Columns::fit(avail)
    } else {
        Columns {
            size: false,
            date: false,
        }
    };
    let this_year = columns::local_time(now).map_or(0, |t| t.year);
    let items: Vec<ListItem> = pane
        .items
        .iter()
        .map(|e| {
            let name = crate::archive::shown(&e.file_name().to_string_lossy());
            let path = e.path();
            let style = if e.is_dir {
                Style::default().fg(Color::Blue)
            } else if name.starts_with('.') {
                Style::default().fg(Color::Red)
            } else {
                let is_executable = {
                    #[cfg(unix)]
                    {
                        e.is_executable()
                    }
                    #[cfg(windows)]
                    {
                        path.extension().map_or(false, |ext| ext == "exe")
                    }
                };
                if is_executable {
                    Style::default().fg(Color::Green)
                } else {
                    Style::default()
                }
            };
            let marker = if pane.marked.contains(path) { "*" } else { " " };
            let mut spans = vec![Span::raw(format!("{marker} "))];
            // The status column only appears inside a repository (and
            // while the status of a folder entered from one is read).
            if pane.git_column() {
                spans.push(match pane.git_status_of(e) {
                    Some(s) => Span::styled(format!("{} ", s.symbol()), git_status_style(s)),
                    None => Span::raw("  "),
                });
            }
            let recency = e
                .modified()
                .and_then(|m| watch::classify(m, now, session_start));
            let name_style = style.patch(recency_style(recency));
            // With or without the columns, a long name keeps both ends
            // (#225); without them, it takes the whole row.
            let room = avail.saturating_sub(columns.width());
            let (name, pad) = columns::fit_name(&name, room, e.is_dir);
            spans.push(Span::styled(name, name_style));
            spans.push(Span::raw(pad));
            if columns.size {
                let size = match &e.meta {
                    Some(m) if !e.is_dir => columns::format_size(m.len),
                    _ => match extras.sizes.and_then(|s| s.fresh(pane.location.host(), e)) {
                        Some(total) => columns::format_size(total.bytes),
                        None => "-".to_string(),
                    },
                };
                spans.push(Span::raw(format!(" {size:>w$}", w = columns::SIZE_WIDTH)));
            }
            if columns.date {
                let date = e
                    .modified()
                    .and_then(columns::local_time)
                    .map_or_else(|| "-".to_string(), |t| columns::format_date(t, this_year));
                spans.push(Span::raw(format!(" {date:>w$}", w = columns::DATE_WIDTH)));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let mut state = ListState::default().with_offset(first);
    state.select(Some(pane.selected));
    let list = List::new(items)
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .highlight_symbol(">> ");
    f.render_widget(block, area);
    // The numbers on the left, outside the highlighted row; the list keeps
    // the rows (and so the mouse, which only looks at them) as they were.
    let numbers_width = u16::try_from(numbers_width).unwrap_or(0).min(inner.width);
    let [numbers_area, list_area] =
        Layout::horizontal([Constraint::Length(numbers_width), Constraint::Fill(1)]).areas(inner);
    f.render_stateful_widget(list, list_area, &mut state);
    if numbers_width > 0 {
        let lines: Vec<Line> = (first..len.min(first.saturating_add(height)))
            .filter_map(|row| {
                let n = line_numbers::number(extras.numbers, row, cursor)?;
                let style = if row == cursor {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::DarkGray)
                };
                Some(Line::from(Span::styled(
                    line_numbers::label(n, usize::from(numbers_width)),
                    style,
                )))
            })
            .collect();
        f.render_widget(Paragraph::new(lines), numbers_area);
    }
    state.offset()
}
