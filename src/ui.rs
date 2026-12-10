use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph},
    Frame,
};

use crate::{
    agent_changes,
    app::{App, MessageLevel, Pane},
    columns::{self, Columns},
    delete_confirm::{dialog_lines, dialog_title, DeleteKind},
    git::FileStatus,
    i18n::{tf, Tr},
    line_numbers::{self, LineNumbers},
    mode::Mode,
    mode::PaneType,
    mode::PatternKind,
    mouse::{self, ListArea, ScreenMap},
    text_view::{self, PreviewContent},
    watch::{self, Recency},
};
use std::{path::PathBuf, time::SystemTime};
use unicode_width::UnicodeWidthStr;

pub fn ui(f: &mut Frame, app: &mut App) {
    app.sync_text_preview();
    app.report_fetch_error();
    fill_draw_cache(app);
    // What the mouse can point at, filled while drawing.
    let mut screen = ScreenMap::default();
    let size = f.area();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .split(size);

    let header = Paragraph::new(Line::from(vec![
        Span::styled(
            "蔵",
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled("kura", Style::default().add_modifier(Modifier::BOLD)),
    ]))
    .alignment(Alignment::Center);
    f.render_widget(header, chunks[0]);

    let (content_area, footer_area) = if matches!(
        app.mode,
        Mode::Search { .. }
            | Mode::Rename { .. }
            | Mode::MakeDir { .. }
            | Mode::Pattern { .. }
            | Mode::Preview
            | Mode::Annotate { .. }
    ) {
        let v = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(0), Constraint::Length(1)])
            .split(chunks[1]);
        (v[0], Some(v[1]))
    } else {
        (chunks[1], None)
    };

    if matches!(app.mode, Mode::Plan) {
        app.list_height = Some(content_area.height.saturating_sub(4));
        screen.list = draw_plan(f, content_area, app);
    } else if app.preview_fullscreen && matches!(app.mode, Mode::Preview | Mode::Annotate { .. }) {
        // The preview over the whole screen (`f`): no file list, so the
        // mouse finds no list or border to act on.
        if matches!(app.mode, Mode::Preview) {
            app.preview.draw(f, content_area);
            screen.preview = Some(content_area);
        } else {
            screen.annotate = draw_annotation(f, content_area, app);
        }
    } else if let Mode::Viewer {
        doc,
        offset,
        at_end,
        ..
    } = &mut app.mode
    {
        let block = Block::default()
            .borders(Borders::ALL)
            .title(crate::archive::shown(&doc.title));
        // The offset is limited to the current size here, so that it also
        // follows a terminal resize; at the end it stays at the end.
        let wanted = if *at_end { usize::MAX } else { *offset };
        let (size, clamped, view) = text_view::draw(
            f,
            content_area,
            block,
            doc,
            wanted,
            app.text_selection.as_ref(),
        );
        *offset = clamped;
        screen.text = Some(view);
        app.viewer_size = Some(size);
    } else {
        let (left_area, right_area) = mouse::split_panes(content_area, app.pane_ratio);
        let panes = [left_area, right_area];
        screen.split = Some(content_area);
        // Inside the borders; both panes are equally high.
        app.list_height = Some(panes[0].height.saturating_sub(2));
        let left_active = app.active == PaneType::Left;
        // The file list of a pane drawn in `area` (scrolled `offset` rows).
        let pane_list = |pane: &Pane, area: Rect, offset: usize| ListArea {
            area,
            offset,
            len: pane.items.len(),
        };
        // Where the side of `pane_area` goes in the map.
        let set_pane = |screen: &mut ScreenMap, pane_area: Rect, list: ListArea| {
            if pane_area == panes[0] {
                screen.left = Some(list);
            } else {
                screen.right = Some(list);
            }
        };
        // A list of the current mode drawn in `area`.
        let mode_list =
            |area: Rect, offset: usize, len: usize| Some(ListArea { area, offset, len });
        match &app.mode {
            // Preview replaces the pane opposite to the active one.
            Mode::Preview => {
                let (pane_area, preview_area) = if left_active {
                    (panes[0], panes[1])
                } else {
                    (panes[1], panes[0])
                };
                let pane = if left_active { &app.left } else { &app.right };
                let offset = draw_pane(
                    f,
                    pane_area,
                    pane,
                    true,
                    app.session_start,
                    &app.homes,
                    pane_extras(app, pane),
                );
                set_pane(&mut screen, pane_area, pane_list(pane, pane_area, offset));
                app.preview.draw(f, preview_area);
                screen.preview = Some(preview_area);
            }
            // The red pen, where the preview was.
            Mode::Annotate { .. } => {
                let (pane_area, preview_area) = if left_active {
                    (panes[0], panes[1])
                } else {
                    (panes[1], panes[0])
                };
                let pane = if left_active { &app.left } else { &app.right };
                let offset = draw_pane(
                    f,
                    pane_area,
                    pane,
                    true,
                    app.session_start,
                    &app.homes,
                    pane_extras(app, pane),
                );
                set_pane(&mut screen, pane_area, pane_list(pane, pane_area, offset));
                screen.annotate = draw_annotation(f, preview_area, app);
            }
            // Agent changes (`A`) replace the active pane.
            Mode::Changes { items, selected } => {
                let (list_area, pane_area) = if left_active {
                    (panes[0], panes[1])
                } else {
                    (panes[1], panes[0])
                };
                let other = if left_active { &app.right } else { &app.left };
                let offset = draw_changes(f, list_area, app, items, *selected);
                screen.list = mode_list(list_area, offset, items.len());
                let offset = draw_pane(
                    f,
                    pane_area,
                    other,
                    false,
                    app.session_start,
                    &app.homes,
                    pane_extras(app, other),
                );
                set_pane(&mut screen, pane_area, pane_list(other, pane_area, offset));
            }
            // What the user did (`Tab` in the agent changes) replaces the
            // active pane too.
            Mode::MyChanges { items, selected } => {
                let (list_area, pane_area) = if left_active {
                    (panes[0], panes[1])
                } else {
                    (panes[1], panes[0])
                };
                let other = if left_active { &app.right } else { &app.left };
                let offset = draw_my_changes(f, list_area, app, items, *selected);
                screen.list = mode_list(list_area, offset, items.len());
                let offset = draw_pane(
                    f,
                    pane_area,
                    other,
                    false,
                    app.session_start,
                    &app.homes,
                    pane_extras(app, other),
                );
                set_pane(&mut screen, pane_area, pane_list(other, pane_area, offset));
            }
            // Worktrees (`W`) replace the active pane.
            Mode::Worktrees { items, selected } => {
                let (list_area, pane_area) = if left_active {
                    (panes[0], panes[1])
                } else {
                    (panes[1], panes[0])
                };
                let other = if left_active { &app.right } else { &app.left };
                let offset = draw_worktrees(f, list_area, app, items, *selected);
                screen.list = mode_list(list_area, offset, items.len());
                let offset = draw_pane(
                    f,
                    pane_area,
                    other,
                    false,
                    app.session_start,
                    &app.homes,
                    pane_extras(app, other),
                );
                set_pane(&mut screen, pane_area, pane_list(other, pane_area, offset));
            }
            // The host list (`S`) replaces the active pane.
            Mode::Hosts { items, selected } => {
                let (list_area, pane_area) = if left_active {
                    (panes[0], panes[1])
                } else {
                    (panes[1], panes[0])
                };
                let other = if left_active { &app.right } else { &app.left };
                let offset = draw_hosts(f, list_area, app, items, *selected);
                screen.list = mode_list(list_area, offset, items.len() + 1);
                let offset = draw_pane(
                    f,
                    pane_area,
                    other,
                    false,
                    app.session_start,
                    &app.homes,
                    pane_extras(app, other),
                );
                set_pane(&mut screen, pane_area, pane_list(other, pane_area, offset));
            }
            // Directory lists (`H`, `B`, `z`) replace the active pane.
            Mode::Dirs {
                kind,
                items,
                selected,
            } => {
                let (list_area, pane_area) = if left_active {
                    (panes[0], panes[1])
                } else {
                    (panes[1], panes[0])
                };
                let other = if left_active { &app.right } else { &app.left };
                let offset = draw_dirs(f, list_area, app, *kind, items, *selected);
                screen.list = mode_list(list_area, offset, items.len());
                let offset = draw_pane(
                    f,
                    pane_area,
                    other,
                    false,
                    app.session_start,
                    &app.homes,
                    pane_extras(app, other),
                );
                set_pane(&mut screen, pane_area, pane_list(other, pane_area, offset));
            }
            // The command menu (`:`) replaces the active pane.
            Mode::Commands { selected } => {
                let (list_area, pane_area) = if left_active {
                    (panes[0], panes[1])
                } else {
                    (panes[1], panes[0])
                };
                let other = if left_active { &app.right } else { &app.left };
                let offset = draw_commands(f, list_area, &app.externals, &app.keymap, *selected);
                screen.list = mode_list(list_area, offset, app.command_menu_len());
                let offset = draw_pane(
                    f,
                    pane_area,
                    other,
                    false,
                    app.session_start,
                    &app.homes,
                    pane_extras(app, other),
                );
                set_pane(&mut screen, pane_area, pane_list(other, pane_area, offset));
            }
            // The compare menu (`=`) replaces the active pane.
            Mode::Compare { selected } => {
                let (list_area, pane_area) = if left_active {
                    (panes[0], panes[1])
                } else {
                    (panes[1], panes[0])
                };
                let other = if left_active { &app.right } else { &app.left };
                let offset = draw_compare(f, list_area, &app.keymap, *selected);
                screen.list = mode_list(list_area, offset, crate::compare::CompareBy::ALL.len());
                let offset = draw_pane(
                    f,
                    pane_area,
                    other,
                    false,
                    app.session_start,
                    &app.homes,
                    pane_extras(app, other),
                );
                set_pane(&mut screen, pane_area, pane_list(other, pane_area, offset));
            }
            // The key help (`?`) replaces the active pane.
            Mode::Help {
                of, rows, selected, ..
            } => {
                let (list_area, pane_area) = if left_active {
                    (panes[0], panes[1])
                } else {
                    (panes[1], panes[0])
                };
                let other = if left_active { &app.right } else { &app.left };
                draw_help(f, list_area, *of, rows, *selected);
                let offset = draw_pane(
                    f,
                    pane_area,
                    other,
                    false,
                    app.session_start,
                    &app.homes,
                    pane_extras(app, other),
                );
                set_pane(&mut screen, pane_area, pane_list(other, pane_area, offset));
            }
            // Text preview (`P`) of the entry under the cursor.
            _ if app.text_preview.is_some() => {
                let (pane_area, preview_area) = if left_active {
                    (panes[0], panes[1])
                } else {
                    (panes[1], panes[0])
                };
                let pane = if left_active { &app.left } else { &app.right };
                let offset = draw_pane(
                    f,
                    pane_area,
                    pane,
                    true,
                    app.session_start,
                    &app.homes,
                    pane_extras(app, pane),
                );
                set_pane(&mut screen, pane_area, pane_list(pane, pane_area, offset));
                screen.preview = Some(preview_area);
                if app.pane_preview_shows_media() {
                    draw_media_preview(f, preview_area, app);
                } else if let Some(preview) = &app.text_preview {
                    screen.text = draw_text_preview(
                        f,
                        preview_area,
                        &preview.content,
                        &app.keymap,
                        app.text_selection.as_ref(),
                    );
                }
            }
            _ => {
                let offset = draw_pane(
                    f,
                    panes[0],
                    &app.left,
                    left_active,
                    app.session_start,
                    &app.homes,
                    pane_extras(app, &app.left),
                );
                screen.left = Some(pane_list(&app.left, panes[0], offset));
                let offset = draw_pane(
                    f,
                    panes[1],
                    &app.right,
                    !left_active,
                    app.session_start,
                    &app.homes,
                    pane_extras(app, &app.right),
                );
                screen.right = Some(pane_list(&app.right, panes[1], offset));
                // An entry dragged with the mouse would be dropped here, or
                // the files dropped from outside go here.
                let outside_to = match &app.mode {
                    Mode::Drop { offer, .. } if offer.from == crate::drop::DropFrom::Outside => {
                        Some(offer.to)
                    }
                    _ => None,
                };
                match app.drag_hover.or(outside_to) {
                    Some(PaneType::Left) => highlight_border(f, panes[0]),
                    Some(PaneType::Right) => highlight_border(f, panes[1]),
                    None => {}
                }
            }
        }
    }

    if let Mode::ConfirmDelete { items, kind } = &app.mode {
        draw_delete_dialog(f, items, *kind, app.current_pane().location.host());
    }

    if let Mode::PasteConflict { pending } = &app.mode {
        draw_paste_conflict(f, pending);
    }

    if let Mode::ConfirmTransfer { pending, reason } = &app.mode {
        draw_confirm_transfer(f, pending, reason);
    }

    if let Mode::ConfirmQuit { running, tasks, .. } = &app.mode {
        draw_confirm_quit(f, *running, *tasks);
    }

    if let Mode::ConfirmReload { changes, .. } = &app.mode {
        draw_confirm_reload(f, changes);
    }

    if let Mode::ConfirmUndo { question } = &app.mode {
        draw_confirm_undo(f, question);
    }

    if let (Mode::AskEdit, Some(ask)) = (&app.mode, app.ask.as_deref()) {
        draw_ask_edit(f, ask, app);
    }

    if let Mode::ConfirmBulkRename { renames, .. } = &app.mode {
        draw_confirm_bulk_rename(f, renames, app.current_pane().location.host());
    }

    if let Mode::Sort { selected } = &app.mode {
        // Tall enough for every row (borders included), within the screen.
        let area = f.area();
        let mut popup = centered_rect(40, 20, area);
        popup.height = u16::try_from(crate::fs_utils::SORT_MENU_ROWS)
            .unwrap_or(u16::MAX)
            .saturating_add(2)
            .min(area.height);
        popup.y = area.y + (area.height - popup.height) / 2;
        let block = Block::default()
            .title(Tr::new("Sort By", "ソート").get())
            .borders(Borders::ALL);
        let on_off = |on: bool| {
            if on {
                Tr::new("on", "オン").get()
            } else {
                Tr::new("off", "オフ").get()
            }
        };
        let pane = app.current_pane();
        let reverse = tf!("Reverse order: {}", "逆順: {}", on_off(pane.reverse));
        let dirs_first = tf!(
            "Directories first: {}",
            "フォルダを先に: {}",
            on_off(pane.dirs_first)
        );
        let labels: Vec<String> = crate::fs_utils::SORT_OPTIONS
            .iter()
            .map(|(_, label)| label.get().to_string())
            .chain([reverse, dirs_first])
            .collect();
        // Wide enough for every label (borders included).
        let longest = labels.iter().map(|l| l.width()).max().unwrap_or(0);
        popup = with_width(
            popup,
            dialog_width(area, 40, longest.saturating_add(2)),
            area,
        );
        let items: Vec<ListItem> = labels
            .into_iter()
            .enumerate()
            .map(|(i, option)| {
                let style = if i == *selected {
                    Style::default().add_modifier(Modifier::REVERSED)
                } else {
                    Style::default()
                };
                ListItem::new(Line::from(Span::styled(option, style)))
            })
            .collect();
        let list = List::new(items).block(block);
        f.render_widget(Clear, popup);
        f.render_widget(list, popup);
        screen.list = Some(ListArea {
            area: popup,
            offset: 0,
            len: crate::fs_utils::SORT_MENU_ROWS,
        });
    }

    if let Mode::Drop { offer, selected } = &app.mode {
        let to = match offer.to {
            PaneType::Left => &app.left,
            PaneType::Right => &app.right,
        };
        let to = to.location.display(&app.homes);
        screen.list = Some(draw_drop_menu(f, offer, *selected, &to));
    }

    if let Mode::CopyNames { offer, selected } = &app.mode {
        screen.list = Some(draw_copy_names(f, offer, *selected));
    }

    if let Mode::SendTarget {
        targets, selected, ..
    } = &app.mode
    {
        screen.list = Some(draw_send_target(f, targets, *selected));
    }

    draw_status_line(f, chunks[2], app);
    // A choice made in a view that is no longer drawn is dropped.
    if app
        .text_selection
        .is_some_and(|s| Some(s.view) != screen.text)
    {
        app.text_selection = None;
    }
    app.screen = screen;

    if let Some(footer) = footer_area {
        let prompt = match &app.mode {
            // What is typed (or pasted) shows harmless; it stays as it is.
            Mode::Search { query } => format!("/{}", crate::archive::shown(query)),
            Mode::Rename { original, buffer } => {
                let (original, buffer) = (
                    crate::archive::shown(original),
                    crate::archive::shown(buffer),
                );
                tf!(
                    "rename: {original} -> {buffer}",
                    "名前を変更: {original} -> {buffer}"
                )
            }
            Mode::MakeDir { buffer } => {
                let buffer = crate::archive::shown(buffer);
                tf!("new folder: {buffer}", "新しいフォルダ: {buffer}")
            }
            Mode::Pattern { kind, buffer } => pattern_prompt(*kind, &crate::archive::shown(buffer)),
            Mode::Annotate { step } => {
                let placing = app.annotation.as_ref().is_some_and(|s| s.placing);
                let number = app.annotation.as_ref().map_or(1, |s| {
                    crate::annotate::next_number(&s.marks).saturating_sub(1)
                });
                crate::annotate::footer(step, placing, number)
            }
            Mode::Preview => {
                // Page keys only for a document with more than one page.
                let pages = matches!(app.preview.page(), Some((_, total)) if total > 1);
                let video = app.preview.current().is_some_and(crate::media::is_video);
                let on_disk = app.current_pane().location.archive().is_none();
                let keys = crate::hints::preview_of(
                    &app.keymap,
                    pages,
                    app.preview_fullscreen,
                    video,
                    on_disk,
                );
                // What to do about the missing cell size goes first, where a
                // narrow pane does not cut it off; not while Kitty is drawn
                // with a guessed size (nothing is wrong, and a popup is
                // never resized: the keys would stay cut off).
                let info = format!("[{}]", app.graphics_info);
                let stuck = app.graphics_retry.is_some()
                    && app.preview.picker().protocol_type()
                        == ratatui_image::picker::ProtocolType::Halfblocks;
                if keys.is_empty() {
                    info
                } else if stuck {
                    format!("{info}   {keys}")
                } else {
                    format!("{keys}   {info}")
                }
            }
            _ => String::new(),
        };
        let paragraph = Paragraph::new(prompt);
        f.render_widget(paragraph, footer);
    }
}

/// The prompt line while a name pattern is typed (`+`, `-`, `|`).
fn pattern_prompt(kind: PatternKind, buffer: &str) -> String {
    match kind {
        PatternKind::Mark => tf!("mark: {buffer}", "印を付ける: {buffer}"),
        PatternKind::Unmark => tf!("unmark: {buffer}", "印を外す: {buffer}"),
        PatternKind::Mask => tf!(
            "mask (empty: show all): {buffer}",
            "絞り込み (空で解除): {buffer}"
        ),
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

/// The drop menu ([`Mode::Drop`]): what was dropped, where to, and
/// its choices ([`crate::drop::DropOffer::choices`]). Returns where the
/// list is, for the mouse.
fn draw_drop_menu(
    f: &mut Frame,
    offer: &crate::drop::DropOffer,
    selected: usize,
    to: &str,
) -> ListArea {
    let choices = offer.choices();
    let area = f.area();
    let mut popup = centered_rect(50, 20, area);
    popup.height = u16::try_from(choices.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2)
        .min(area.height);
    popup.y = area.y + (area.height - popup.height) / 2;
    let n = offer.paths.len();
    let what = match offer.paths.as_slice() {
        [one] => crate::archive::shown(&crate::actions::display_name(one)),
        _ => tf!("{n} items", "{n} 件"),
    };
    let title = tf!(" Drop {what} into {to} ", " {what} を {to} へ ");
    let bottom = (offer.from == crate::drop::DropFrom::Outside)
        .then(|| Tr::new(" h/l: choose the pane ", " h/l: ペインを選ぶ ").get());
    let texts: Vec<String> = choices
        .iter()
        .map(|choice| format!("{:<4}{}", choice.key(), choice.label().get()))
        .collect();
    // Wide enough for the rows and the titles (borders included).
    let longest = texts
        .iter()
        .map(|t| t.width())
        .chain([title.width(), bottom.map_or(0, UnicodeWidthStr::width)])
        .max()
        .unwrap_or(0);
    popup = with_width(
        popup,
        dialog_width(area, 50, longest.saturating_add(2)),
        area,
    );
    let mut block = Block::default().title(title).borders(Borders::ALL);
    if let Some(bottom) = bottom {
        block = block.title_bottom(bottom);
    }
    let rows: Vec<ListItem> = texts
        .into_iter()
        .enumerate()
        .map(|(i, text)| {
            let style = if i == selected {
                Style::default().add_modifier(Modifier::REVERSED)
            } else {
                Style::default()
            };
            ListItem::new(Line::from(Span::styled(text, style)))
        })
        .collect();
    f.render_widget(Clear, popup);
    f.render_widget(List::new(rows).block(block), popup);
    ListArea {
        area: popup,
        offset: 0,
        len: choices.len(),
    }
}

/// The menu of what to copy as text ([`Mode::CopyNames`]): one row per
/// way, with its key and what it copies (the first entry), and Cancel.
/// Returns where the list is, for the mouse.
fn draw_copy_names(
    f: &mut Frame,
    offer: &crate::copy_names::CopyOffer,
    selected: usize,
) -> ListArea {
    use crate::copy_names::{CopyAs, CANCEL};
    let area = f.area();
    let mut popup = centered_rect(50, 20, area);
    popup.height = u16::try_from(CopyAs::ROWS)
        .unwrap_or(u16::MAX)
        .saturating_add(2)
        .min(area.height);
    popup.y = area.y + (area.height - popup.height) / 2;
    let n = offer.count();
    let title = if n == 1 {
        Tr::new(" Copy as text ", " 文字としてコピー ")
            .get()
            .to_string()
    } else {
        tf!(" Copy {n} items as text ", " {n} 件を文字としてコピー ")
    };
    let bottom = Tr::new(" Enter: copy, Esc: cancel ", " Enter: コピー, Esc: やめる ").get();
    let label_width = CopyAs::ALL
        .iter()
        .map(|how| how.label().get().width())
        .max()
        .unwrap_or(0);
    // Key and label, then what is copied (shown harmless; the first line
    // of several, with `…`).
    let mut texts: Vec<(String, String)> = CopyAs::ALL
        .iter()
        .map(|&how| {
            let label = how.label().get();
            let head = format!(
                "{:<4}{label}{}  ",
                how.key(),
                " ".repeat(label_width - label.width())
            );
            // A line break in a name shows as `?`, not as another entry.
            let first = crate::archive::shown(offer.first(how));
            let sample = if offer.count() > 1 {
                format!("{first} …")
            } else {
                first
            };
            (head, sample)
        })
        .collect();
    texts.push((format!("{:<4}{}", "Esc", CANCEL.get()), String::new()));
    // Wide enough for the keys and labels and the titles (borders
    // included); what is copied fills the rest, cut at the border.
    let longest = texts
        .iter()
        .map(|(head, sample)| head.width() + sample.width())
        .chain([title.width(), bottom.width()])
        .max()
        .unwrap_or(0);
    popup = with_width(
        popup,
        dialog_width(area, 50, longest.saturating_add(2)),
        area,
    );
    let block = Block::default()
        .title(title)
        .title_bottom(bottom)
        .borders(Borders::ALL);
    let rows: Vec<ListItem> = texts
        .into_iter()
        .enumerate()
        .map(|(i, (head, sample))| {
            let style = if i == selected {
                Style::default().add_modifier(Modifier::REVERSED)
            } else {
                Style::default()
            };
            ListItem::new(Line::from(vec![
                Span::styled(head, style),
                Span::styled(sample, style.fg(Color::DarkGray)),
            ]))
        })
        .collect();
    f.render_widget(Clear, popup);
    f.render_widget(List::new(rows).block(block), popup);
    ListArea {
        area: popup,
        offset: 0,
        len: CopyAs::ROWS,
    }
}

/// Agent choice for `Y` in herdr: one row per agent pane.
/// Returns where the list is, for the mouse.
fn draw_send_target(f: &mut Frame, targets: &[crate::ade::Agent], selected: usize) -> ListArea {
    let area = f.area();
    let mut popup = centered_rect(50, 20, area);
    popup.height = u16::try_from(targets.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2)
        .min(area.height);
    popup.y = area.y + (area.height - popup.height) / 2;
    let title = Tr::new(
        " Send to (Enter: send, Esc/q: cancel) ",
        " 送り先 (Enter: 送る, Esc/q: やめる) ",
    )
    .get();
    let labels: Vec<String> = targets.iter().map(crate::ade::Agent::label).collect();
    // Wide enough for the keys in the title and the rows (borders included).
    let longest = labels
        .iter()
        .map(|l| l.width())
        .chain([title.width()])
        .max()
        .unwrap_or(0);
    popup = with_width(
        popup,
        dialog_width(area, 50, longest.saturating_add(2)),
        area,
    );
    let block = Block::default().title(title).borders(Borders::ALL);
    let items: Vec<ListItem> = labels
        .into_iter()
        .enumerate()
        .map(|(i, label)| {
            let style = if i == selected {
                Style::default().add_modifier(Modifier::REVERSED)
            } else {
                Style::default()
            };
            ListItem::new(Line::from(Span::styled(label, style)))
        })
        .collect();
    let mut state = ListState::default().with_selected(Some(selected));
    f.render_widget(Clear, popup);
    f.render_stateful_widget(List::new(items).block(block), popup, &mut state);
    ListArea {
        area: popup,
        offset: state.offset(),
        len: targets.len(),
    }
}

/// Warning before `c` / `m` / `p` bring a place denied to AI into a
/// folder AI may use.
fn draw_confirm_transfer(f: &mut Frame, pending: &crate::paste::PendingPaste, reason: &str) {
    // The reason names the entry ([`crate::actions`]).
    let reason = crate::archive::shown(reason);
    let reason = reason.as_str();
    let verb = pending.transfer.verb_tr().get();
    let plain = Style::default();
    let paras = [
        Para::new(reason, Style::default().add_modifier(Modifier::BOLD), 1),
        Para::blank(),
        Para::new(
            Tr::new(
                "The destination is a folder AI may use,",
                "送り先は AI が使えるフォルダなので、",
            )
            .get(),
            plain,
            2,
        ),
        Para::new(
            Tr::new(
                "so an agent could read it there.",
                "エージェントが読めるようになる。",
            )
            .get(),
            plain,
            2,
        ),
        Para::blank(),
        Para::new(
            tf!(
                "y: {} anyway   other keys: cancel",
                "y: それでも{}   ほかのキー: やめる",
                verb.to_lowercase()
            ),
            plain,
            Para::KEEP,
        ),
    ];
    let (popup, lines) = fit_dialog(f.area(), 60, 40, &paras);
    let block = dialog_block(tf!(
        " {verb} into the agent's folder? ",
        " エージェントのフォルダへ{verb}? "
    ))
    .border_style(Style::default().fg(Color::Yellow));
    let paragraph = Paragraph::new(lines)
        .block(block)
        .alignment(Alignment::Center);
    f.render_widget(Clear, popup);
    f.render_widget(paragraph, popup);
}

/// Quitting while external commands run in the background.
fn draw_confirm_quit(f: &mut Frame, running: usize, tasks: usize) {
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let plain = Style::default();
    let mut paras = Vec::new();
    if tasks > 0 {
        paras.push(Para::new(
            tf!(
                "{tasks} task(s) (copy, move, delete, compare) running or waiting.",
                "{tasks} 件の作業（コピー・移動・削除・比較）が実行中または待ち。"
            ),
            bold,
            1,
        ));
        paras.push(Para::new(
            Tr::new(
                "Quitting cancels them; what was done stays.",
                "終了すると止める。済んだものは残る。",
            )
            .get(),
            plain,
            2,
        ));
    }
    if running > 0 {
        paras.push(Para::new(
            tf!(
                "{running} command(s) still running.",
                "{running} 個のコマンドが実行中。"
            ),
            bold,
            1,
        ));
        paras.push(Para::new(
            Tr::new(
                "They keep running after kura quits.",
                "kura の終了後も動き続ける。",
            )
            .get(),
            plain,
            2,
        ));
    }
    paras.push(Para::blank());
    paras.push(Para::new(
        Tr::new("Quit anyway? (y/n)", "それでも終了? (y/n)").get(),
        bold,
        Para::KEEP,
    ));
    let (popup, lines) = fit_dialog(f.area(), 60, 30, &paras);
    let block = dialog_block(Tr::new(" Quit? ", " 終了? ").get())
        .border_style(Style::default().fg(Color::Yellow));
    let paragraph = Paragraph::new(lines)
        .block(block)
        .alignment(Alignment::Center);
    f.render_widget(Clear, popup);
    f.render_widget(paragraph, popup);
}

/// `u`: what would be undone; `y` undoes it.
fn draw_confirm_undo(f: &mut Frame, question: &str) {
    // The question names files ([`crate::undo::Record::question`]).
    let question = crate::archive::shown(question);
    let question = question.as_str();
    let paras = [
        Para::new(question, Style::default().add_modifier(Modifier::BOLD), 1),
        Para::blank(),
        Para::new(
            Tr::new(
                "Moves go back; copies and new folders go to the Trash.",
                "移動は元に戻し、コピーと作ったフォルダはゴミ箱へ移す。",
            )
            .get(),
            Style::default(),
            2,
        ),
        Para::blank(),
        Para::new(
            Tr::new(
                "y: undo   other keys: cancel",
                "y: 取り消す   ほかのキー: やめる",
            )
            .get(),
            Style::default(),
            Para::KEEP,
        ),
    ];
    let (popup, lines) = fit_dialog(f.area(), 70, 30, &paras);
    let block = dialog_block(Tr::new(" Undo? ", " 取り消す? ").get())
        .border_style(Style::default().fg(Color::Yellow));
    let paragraph = Paragraph::new(lines)
        .block(block)
        .alignment(Alignment::Center);
    f.render_widget(Clear, popup);
    f.render_widget(paragraph, popup);
}

/// An AI asks the user to fill in a file (`kura mcp` `ask_edit`).
fn draw_ask_edit(f: &mut Frame, ask: &crate::ask_edit::Ask, app: &App) {
    let path = plan_path(Some(&ask.path), app);
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let plain = Style::default();
    let mut paras = vec![
        Para::new(
            tf!(
                "An AI asks you to fill in {path}",
                "AI が {path} の記入を頼んでいます"
            ),
            bold,
            1,
        ),
        Para::blank(),
    ];
    if !ask.message.is_empty() {
        // Cut first when the screen is small: the keys below must show.
        paras.push(Para::new(
            format!("\u{201c}{}\u{201d}", ask.message),
            plain,
            2,
        ));
        paras.push(Para::blank());
    }
    paras.push(Para::new(
        Tr::new(
            "y: open it in the editor   other keys: decline",
            "y: エディタで開く   ほかのキー: 断る",
        )
        .get(),
        plain,
        Para::KEEP,
    ));
    paras.push(Para::new(
        Tr::new(
            "The AI is told only saved / cancelled / timeout, never what you write.",
            "AI に伝えるのは saved / cancelled / timeout だけ。書いた中身は伝えない。",
        )
        .get(),
        plain,
        Para::KEEP,
    ));
    let (popup, lines) = fit_dialog(f.area(), 70, 40, &paras);
    let block = dialog_block(Tr::new(" Fill in a file? ", " 記入する? ").get())
        .border_style(Style::default().fg(Color::Yellow));
    let paragraph = Paragraph::new(lines)
        .block(block)
        .alignment(Alignment::Center);
    f.render_widget(Clear, popup);
    f.render_widget(paragraph, popup);
}

/// A path of a plan for the screen: relative to the start folder when it
/// is inside it, else with `~`; control characters replaced.
fn plan_path(path: Option<&std::path::Path>, app: &App) -> String {
    let Some(path) = path else {
        return String::new();
    };
    let shown = match path.strip_prefix(&app.launch_dir) {
        Ok(rest) if !rest.as_os_str().is_empty() => rest.display().to_string(),
        _ => crate::home::tilde_path(path, &app.homes),
    };
    crate::plan::clean(&shown)
}

/// The approval screen of a plan from an AI: the title and sender on
/// top, the steps on one side, the folder of the step under the cursor as
/// it will be on the other.
/// Returns the list of steps, for the mouse.
/// Read from the disk what this frame shows outside the panes, unless it
/// was read already ([`crate::draw_cache`]).
fn fill_draw_cache(app: &mut App) {
    if let Mode::Changes { items, .. } = &app.mode {
        app.draw_cache.changes(items, crate::draw_cache::Stat::of);
    }
    let Some(review) = app.plan.as_deref() else {
        return;
    };
    let Some(dir) = review.shown_dir() else {
        return;
    };
    let guard = &app.guard;
    // What is in it now, without what the AI guard keeps from AI (the
    // screen can be read by an agent in the same terminal).
    app.draw_cache.after(dir, review.selected, || {
        std::fs::read_dir(dir)
            .map(|rd| {
                rd.flatten()
                    .take(5000)
                    .filter(|e| guard.check_local(&e.path()).is_ok())
                    .map(|e| {
                        let is_dir = e.path().is_dir();
                        (e.file_name().to_string_lossy().into_owned(), is_dir)
                    })
                    .collect()
            })
            .unwrap_or_default()
    });
}

fn draw_plan(f: &mut Frame, area: Rect, app: &App) -> Option<ListArea> {
    use crate::plan::{Change, Outcome2};
    let review = app.plan.as_deref()?;
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(2), Constraint::Min(0)])
        .split(area);
    let (chosen, refused, warned) = review.counts();
    let title = if review.title.is_empty() {
        Tr::new("(no title)", "(題なし)").get().to_string()
    } else {
        review.title.clone()
    };
    let from = review.sender.as_deref().map_or(
        Tr::new("an AI (sender unknown)", "AI (送り主は不明)")
            .get()
            .to_string(),
        |s| tf!("{s} (as it says)", "{s} (自己申告)"),
    );
    let state = match review.running {
        Some(i) => tf!(
            "Running step {}/{}...   Esc: stop",
            "手順 {}/{} を実行中...   Esc: 止める",
            (i + 1).min(review.rows.len()),
            review.rows.len()
        ),
        None => tf!(
            "{} step(s): {chosen} chosen, {refused} refused by the AI guard, {warned} with warnings",
            "手順 {}: 選択 {chosen}・AI ガードが拒否 {refused}・警告 {warned}",
            review.rows.len()
        ),
    };
    let header = vec![
        Line::from(vec![
            Span::styled(
                Tr::new("Plan from AI: ", "AI からの計画: ").get(),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(title, Style::default().add_modifier(Modifier::BOLD)),
            Span::styled(
                tf!("   from {from}", "   送り主: {from}"),
                Style::default().fg(Color::Gray),
            ),
        ]),
        Line::from(Span::styled(state, Style::default().fg(Color::Gray))),
    ];
    f.render_widget(Paragraph::new(header), rows[0]);
    let halves = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(rows[1]);

    let items: Vec<ListItem> = review
        .rows
        .iter()
        .map(|row| {
            let mark = match (&row.outcome, row.chosen) {
                (Some(Outcome2::Done), _) => "[✓]",
                (Some(Outcome2::Failed(_) | Outcome2::Refused(..)), _) => "[✗]",
                (Some(Outcome2::Cancelled), _) => "[-]",
                (_, true) => "[x]",
                (_, false) => "[ ]",
            };
            let step = &row.step;
            let what = match step.op {
                crate::plan::Op::Mkdir | crate::plan::Op::Trash => {
                    plan_path(step.dst.as_deref().or(step.src.as_deref()), app)
                }
                _ => format!(
                    "{} → {}",
                    plan_path(step.src.as_deref(), app),
                    plan_path(step.dst.as_deref(), app)
                ),
            };
            let mut spans = vec![
                Span::raw(format!("{mark} ")),
                Span::styled(
                    format!("{:<6} ", step.op.name()),
                    Style::default().add_modifier(Modifier::BOLD),
                ),
            ];
            let note = match (&row.outcome, &row.refusal, row.problem) {
                (Some(Outcome2::Failed(e)), _, _) => Some((format!("  ✗ {e}"), Color::Red)),
                (Some(Outcome2::Refused(_, e)), _, _) => {
                    Some((format!("  ✗ {}", e.get()), Color::Red))
                }
                (_, Some(r), _) => Some((
                    tf!("  ✗ AI guard: {}", "  ✗ AI ガード: {}", r.label().get()),
                    Color::Red,
                )),
                (_, None, Some(p)) => Some((format!("  ! {}", p.text().get()), Color::Yellow)),
                _ => None,
            }
            // A failed step's error names files, as the OS or an sftp
            // server said it.
            .map(|(text, color)| (crate::archive::shown(&text), color));
            match &note {
                Some((_, Color::Red)) => {
                    spans.push(Span::styled(what, Style::default().fg(Color::Red)));
                }
                _ => spans.push(Span::raw(what)),
            }
            if let Some((text, color)) = note {
                spans.push(Span::styled(
                    text,
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ));
            }
            if !row.chosen && row.outcome.is_none() {
                for s in &mut spans {
                    s.style = s.style.add_modifier(Modifier::DIM);
                }
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let keys = if review.running.is_some() {
        Tr::new(" Esc: stop ", " Esc: 止める ").get()
    } else {
        // Run first and reject last: they stay when the pane is narrow.
        Tr::new(
            " y/Enter: run  Space: choose  n/Esc: reject ",
            " y/Enter: 実行  Space: 選ぶ  n/Esc: 却下 ",
        )
        .get()
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Yellow))
        .title(Tr::new(" Steps ", " 手順 ").get())
        .title_bottom(hint_footer(keys, halves[0]));
    let mut state = ListState::default();
    state.select(Some(review.selected));
    let list = List::new(items)
        .block(block)
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .highlight_symbol(">> ");
    f.render_stateful_widget(list, halves[0], &mut state);
    let steps = Some(ListArea {
        area: halves[0],
        offset: state.offset(),
        len: review.rows.len(),
    });

    // The folder of the step under the cursor, as it will be.
    let Some(dir) = review.shown_dir() else {
        let block = Block::default()
            .borders(Borders::ALL)
            .title(Tr::new(" After ", " 実行後 ").get());
        let text = Span::styled(
            Tr::new(
                "Not shown: the AI guard refused this step",
                "出さない: AI ガードがこの手順を拒否",
            )
            .get(),
            Style::default().fg(Color::Gray),
        );
        f.render_widget(Paragraph::new(text).block(block), halves[1]);
        return steps;
    };
    // Read once ([`fill_draw_cache`]); what is in `dir` is answered from
    // that too, only other places are looked at.
    let names = app
        .draw_cache
        .after_of(dir, review.selected)
        .unwrap_or_default();
    let world = review.world();
    let by_name: std::collections::HashMap<&str, bool> =
        names.iter().map(|(n, d)| (n.as_str(), *d)).collect();
    let known = |path: &std::path::Path| -> Option<bool> {
        if path.parent() == Some(dir) {
            let name = path.file_name()?.to_string_lossy();
            if let Some(is_dir) = by_name.get(name.as_ref()) {
                return Some(*is_dir);
            }
        }
        crate::plan::on_disk(path)
    };
    let after = crate::plan::after_listing(dir, names, &world, &known);
    let step = &review.rows[review.selected].step;
    let involved = |name: &str| {
        [&step.src, &step.dst]
            .into_iter()
            .flatten()
            .any(|p| p.parent() == Some(dir) && p.file_name().is_some_and(|n| n == name))
    };
    let lines: Vec<ListItem> = after
        .iter()
        .map(|(name, is_dir, change)| {
            let (sign, color) = match change {
                Change::Same => ("  ", None),
                Change::New => ("+ ", Some(Color::Green)),
                Change::Gone => ("- ", Some(Color::Red)),
                Change::Replaced => ("~ ", Some(Color::Yellow)),
            };
            let mut style = Style::default();
            if let Some(c) = color {
                style = style.fg(c);
            }
            if *is_dir {
                style = style.add_modifier(Modifier::BOLD);
            }
            if involved(name) {
                style = style.add_modifier(Modifier::UNDERLINED);
            }
            let slash = if *is_dir { "/" } else { "" };
            ListItem::new(Line::from(Span::styled(
                format!("{sign}{}{slash}", crate::plan::clean(name)),
                style,
            )))
        })
        .collect();
    let first = after.iter().position(|(n, _, _)| involved(n)).unwrap_or(0);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(tf!(
            " After: {} ",
            " 実行後: {} ",
            plan_path(Some(dir), app)
        ))
        .title_bottom(hint_footer(
            Tr::new(" +new  -gone  ~replaced ", " +新規  -消える  ~置き換え ").get(),
            halves[1],
        ));
    let mut state = ListState::default();
    state.select(Some(first));
    let list = List::new(lines).block(block);
    f.render_stateful_widget(list, halves[1], &mut state);
    steps
}

/// The config file read again changes `[ai]` or the external commands:
/// list the changes; `y` uses it.
fn draw_confirm_reload(f: &mut Frame, changes: &[String]) {
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let mut paras = vec![
        Para::new(
            Tr::new("The config file now changes:", "設定ファイルの変更:").get(),
            bold,
            1,
        ),
        Para::blank(),
    ];
    paras.extend(
        changes
            .iter()
            .map(|c| Para::new(c.as_str(), Style::default(), 2)),
    );
    paras.push(Para::blank());
    paras.push(Para::new(
        Tr::new(
            "Use it? (y: reload / other key: keep the current config)",
            "使う? (y: 読み直す / ほかのキー: 今の設定のまま)",
        )
        .get(),
        bold,
        Para::KEEP,
    ));
    let (popup, lines) = fit_dialog(f.area(), 80, 60, &paras);
    let block = dialog_block(Tr::new(" Reload config? ", " 設定を読み直す? ").get())
        .border_style(Style::default().fg(Color::Yellow));
    f.render_widget(Clear, popup);
    f.render_widget(Paragraph::new(lines).block(block), popup);
}

/// Collision dialog shown while pasting (or copying / moving to the other
/// pane): names the colliding entry and lists the answers.
fn draw_paste_conflict(f: &mut Frame, pending: &crate::paste::PendingPaste) {
    let planner = &pending.planner;
    let place = match &pending.transfer {
        crate::paste::Transfer::Paste => Tr::new("here", "ここ"),
        _ => Tr::new("in the other pane", "反対のペイン"),
    }
    .get();
    let verb = pending.transfer.verb_tr().get().to_lowercase();
    let Some(item) = planner.current() else {
        return;
    };
    let (pos, total) = planner.progress();
    // Control and writing-direction characters made harmless.
    let name = crate::archive::shown(&item.file_name.to_string_lossy());
    let kind = if item.is_dir {
        Tr::new("folder", "フォルダ")
    } else {
        Tr::new("file", "ファイル")
    }
    .get();
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let plain = Style::default();
    let name = || Para::new(name.clone(), bold, 1);
    let mut paras = crate::i18n::pick(
        || {
            vec![
                Para::new(format!("A {kind} named"), plain, 2),
                name(),
                Para::new(format!("already exists {place}."), plain, 2),
            ]
        },
        || {
            vec![
                Para::new(format!("{place}に同じ名前の{kind}がある:"), plain, 2),
                name(),
            ]
        },
    );
    paras.extend([
        Para::blank(),
        Para::new(
            Tr::new(
                "o: Overwrite   s: Skip   b: Keep both",
                "o: 上書き   s: 飛ばす   b: 両方残す",
            )
            .get(),
            plain,
            Para::KEEP,
        ),
        Para::new(
            Tr::new(
                "O / S / B: apply to all remaining",
                "O / S / B: 残りすべてに同じ答え",
            )
            .get(),
            plain,
            Para::KEEP,
        ),
        Para::new(
            tf!("Esc: cancel {verb}", "Esc: {verb}をやめる"),
            plain,
            Para::KEEP,
        ),
    ]);
    let (popup, lines) = fit_dialog(f.area(), 50, 40, &paras);
    let block = dialog_block(tf!(
        " Already exists ({pos}/{total}) ",
        " 同じ名前がある ({pos}/{total}) "
    ));
    let paragraph = Paragraph::new(lines)
        .block(block)
        .alignment(Alignment::Center);
    f.render_widget(Clear, popup);
    f.render_widget(paragraph, popup);
}

/// Bottom status line: the latest message on the left, cursor position and
/// selection count on the right.
fn draw_status_line(f: &mut Frame, area: Rect, app: &App) {
    let pane = app.current_pane();
    let (selected, len) = match &app.mode {
        Mode::Changes { items, selected } => (*selected, items.len()),
        Mode::MyChanges { items, selected } => (*selected, items.len()),
        Mode::Worktrees { items, selected } => (*selected, items.len()),
        Mode::Hosts { items, selected } => (*selected, items.len() + 1),
        Mode::Dirs {
            items, selected, ..
        } => (*selected, items.len()),
        Mode::Help { rows, selected, .. } => (*selected, rows.len()),
        Mode::Commands { selected } => (*selected, app.command_menu_len()),
        Mode::Compare { selected } => (*selected, crate::compare::CompareBy::ALL.len()),
        Mode::Plan => app
            .plan
            .as_ref()
            .map_or((0, 0), |r| (r.selected, r.rows.len())),
        _ => (pane.selected, pane.items.len()),
    };
    let mut tail = if len == 0 {
        "0/0".to_string()
    } else {
        format!("{}/{}", selected + 1, len)
    };
    // Whether what the user does is being logged for AI.
    if app.journal.is_private() {
        tail = tf!("🔒 private  {tail}", "🔒 記録しない  {tail}");
    } else if app.journal.error.is_some() {
        tail = tf!("log failed  {tail}", "記録に失敗  {tail}");
    }
    let filer = matches!(app.mode, Mode::Filer | Mode::Visual { .. });
    // The size of the entry under the cursor (a folder once added up, `I`).
    let cursor = pane
        .items
        .get(pane.selected)
        .filter(|_| filer)
        .and_then(|e| match &e.meta {
            Some(m) if !e.is_dir => Some(m.len),
            _ => app.dir_size(pane, e).map(|t| t.bytes),
        })
        .map(crate::columns::format_size);
    let marked = pane.marked_count();
    let sum = (marked > 0).then(|| {
        crate::dir_size::marked_sum(
            pane.items
                .iter()
                .filter(|e| pane.marked.contains(e.path()))
                .map(|e| {
                    let size = if e.is_dir {
                        app.dir_size(pane, e).map(|t| t.bytes)
                    } else {
                        e.meta.as_ref().map(|m| m.len)
                    };
                    (e.is_dir, size)
                }),
        )
    });
    let git = pane
        .git
        .as_ref()
        .map(|g| crate::archive::shown(g.branch.as_deref().unwrap_or("(detached)")));
    let info = status_info(
        git.as_deref(),
        marked,
        sum.as_ref(),
        cursor.as_deref(),
        &tail,
        (area.width / 2) as usize,
    );
    let info_width = u16::try_from(UnicodeWidthStr::width(info.as_str()))
        .unwrap_or(u16::MAX)
        .min(area.width);
    let parts = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(0), Constraint::Length(info_width + 1)])
        .split(area);

    // An error first, then the progress of a copy running in the
    // background ([`crate::task`]), then any other message.
    let error = app
        .message
        .as_ref()
        .filter(|m| m.level == MessageLevel::Error);
    // Adding up folders (`I`) first: `Esc` stops that first.
    // Reading an archive to enter it (`Esc` stops it before the rest).
    // Reading a folder to go there, likewise.
    let task = [
        app.archives.line(),
        app.dir_open.line(),
        app.sizes.line(),
        app.tasks.line(),
        app.git_line(),
    ]
    .into_iter()
    .flatten()
    .reduce(|a, b| format!("{a}  |  {b}"))
    .filter(|_| error.is_none());
    if let Some(line) = task {
        let style = Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD);
        f.render_widget(Paragraph::new(Span::styled(line, style)), parts[0]);
    } else if let Some(message) = &app.message {
        let style = match message.level {
            MessageLevel::Error => Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            MessageLevel::Info => Style::default().fg(Color::Green),
        };
        f.render_widget(
            Paragraph::new(Span::styled(message.text.as_str(), style)),
            parts[0],
        );
    }
    f.render_widget(
        Paragraph::new(Span::styled(info, Style::default().fg(Color::DarkGray)))
            .alignment(Alignment::Right),
        parts[1],
    );
}

/// The right part of the status line: `git:main  3 selected 12M  4.2K
/// 5/20` (the branch, the marks and their total size, the size of the
/// entry under the cursor, `tail`: the position and more). Past `budget`
/// cells the sizes are left out, the details first, so that a narrow
/// status line keeps room for its message.
fn status_info(
    git: Option<&str>,
    marked: usize,
    sum: Option<&crate::dir_size::MarkedSum>,
    cursor: Option<&str>,
    tail: &str,
    budget: usize,
) -> String {
    let build = |marks: Option<String>, cursor: Option<&str>| {
        let mut info = tail.to_string();
        if let Some(size) = cursor {
            info = format!("{size}  {info}");
        }
        if let Some(marks) = marks {
            info = format!("{marks}  {info}");
        }
        if let Some(branch) = git {
            info = format!("git:{branch}  {info}");
        }
        info
    };
    let plain = (marked > 0).then(|| tf!("{marked} selected", "{marked} 件選択"));
    // With marks, their total says more than the cursor's size.
    let candidates = match sum {
        Some(sum) => vec![
            build(Some(crate::dir_size::marked_text(sum, false)), None),
            build(Some(crate::dir_size::marked_text(sum, true)), None),
        ],
        None => vec![build(plain.clone(), cursor)],
    };
    candidates
        .into_iter()
        .find(|info| UnicodeWidthStr::width(info.as_str()) <= budget)
        .unwrap_or_else(|| build(plain, None))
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
fn recency_style(recency: Option<Recency>) -> Style {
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
struct PaneExtras<'a> {
    sizes: Option<&'a crate::dir_size::Sizes>,
    free: Option<u64>,
    /// `[general] line_numbers` (#228).
    numbers: LineNumbers,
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
        sizes: Some(&app.sizes),
        free: app
            .config_file
            .settings
            .free_space()
            .then(|| app.free_space.of(&pane.location))
            .flatten(),
        numbers: app.config_file.settings.line_numbers(),
    }
}

fn draw_pane(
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

/// A key hint line for the bottom border of a list `area` wide, on the
/// right: the hints (separated by two spaces) that fit, measured in
/// display cells, so that a narrow pane drops hints whole rather than
/// cutting one in the middle (see [`fit_hints`]).
fn hint_footer(line: &str, area: Rect) -> Line<'static> {
    Line::from(fit_hints(line, area.width.saturating_sub(2) as usize)).right_aligned()
}

/// The hints of ` a  b  c ` that fit in `width` cells, framed the same way.
/// The first (what `Enter` does) and the last (how to close or go back)
/// stay longest: the ones before the last go first, then the first.
/// Empty when not even the last fits.
fn fit_hints(line: &str, width: usize) -> String {
    let fits = |hints: &[&str]| {
        let shown = format!(" {} ", hints.join("  "));
        (UnicodeWidthStr::width(shown.as_str()) <= width).then_some(shown)
    };
    if UnicodeWidthStr::width(line) <= width {
        return line.to_string();
    }
    let mut hints: Vec<&str> = line.trim().split("  ").map(str::trim).collect();
    while hints.len() > 2 {
        hints.remove(hints.len() - 2);
        if let Some(shown) = fits(&hints) {
            return shown;
        }
    }
    if hints.len() == 2 {
        hints.remove(0);
    }
    fits(&hints).unwrap_or_default()
}

/// Key hints under the agent changes list. `Y` sends to an agent where the
/// ADE can type into it (TUI herdr, tmux) and copies to the clipboard
/// everywhere else ([`crate::ade::send_at_paths`]).
/// `ide`: Claude Code is connected with `/ide` ([`crate::claude_ide`]).
fn changes_footer(ade: &crate::ade::Ade, ide: bool, keymap: &crate::keymap::Keymap) -> String {
    let send = ide || ade.supports(crate::ade::Feature::SendText);
    crate::hints::changes(keymap, send)
}

/// Agent changes list (`A`): the changed files, newest first, relative to
/// the directory kura was started in. Recently changed files are
/// highlighted like in the file list; files that are gone are dimmed.
fn draw_changes(f: &mut Frame, area: Rect, app: &App, items: &[PathBuf], selected: usize) -> usize {
    let now = SystemTime::now();
    let roots = app.change_roots();
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            tf!(
                " Agent changes: {} ",
                " エージェントの変更: {} ",
                crate::archive::shown(&crate::home::tilde_path(&app.launch_dir, &app.homes))
            ),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ))
        .title_bottom(hint_footer(
            &changes_footer(
                &app.ade,
                app.claude_ide_route() == crate::claude_ide::Route::Ide,
                &app.keymap,
            ),
            area,
        ));
    if items.is_empty() {
        let text = Span::styled(
            Tr::new(
                "No changes logged yet (the hook: docs › Agent terminals › Files changed by the agent)",
                "まだ変更の記録がない (フックはドキュメントの「エージェント用ターミナルとの連携」›「エージェントが変更したファイル」)",
            )
            .get(),
            Style::default().fg(Color::Gray),
        );
        f.render_widget(Paragraph::new(text).block(block), area);
        return 0;
    }
    // Looked at once ([`fill_draw_cache`]).
    let stats = app.draw_cache.changes_of(items).unwrap_or_default();
    let rows: Vec<ListItem> = items
        .iter()
        .enumerate()
        .map(|(i, path)| {
            // The paths come from the agents' hook log.
            let shown = crate::archive::shown(&agent_changes::display_path(path, &roots));
            let line = match stats.get(i).copied().flatten() {
                Some(stat) => {
                    let style = if stat.is_dir {
                        Style::default().fg(Color::Blue)
                    } else {
                        Style::default()
                    };
                    let recency = stat
                        .modified
                        .and_then(|m| watch::classify(m, now, app.session_start));
                    Line::from(Span::styled(shown, style.patch(recency_style(recency))))
                }
                None => Line::from(vec![
                    Span::styled(shown, Style::default().fg(Color::DarkGray)),
                    Span::styled(
                        Tr::new(" (deleted)", " (削除済み)").get(),
                        Style::default().fg(Color::DarkGray),
                    ),
                ]),
            };
            ListItem::new(line)
        })
        .collect();
    let mut state = ListState::default();
    state.select(Some(selected));
    let list = List::new(rows)
        .block(block)
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .highlight_symbol(">> ");
    f.render_stateful_widget(list, area, &mut state);
    state.offset()
}

/// What the user did under the start folder (`Tab` in the agent changes),
/// newest first: the time, the operation and the paths, as `kura log`
/// prints them for AI. The title says when nothing is being logged.
fn draw_my_changes(
    f: &mut Frame,
    area: Rect,
    app: &App,
    items: &[crate::human_log::Entry],
    selected: usize,
) -> usize {
    let dir = crate::archive::shown(&crate::home::tilde_path(&app.launch_dir, &app.homes));
    let title = if app.journal.is_private() {
        tf!(
            " My changes: {dir} (🔒 private: not logging) ",
            " 自分の操作: {dir} (🔒 プライベート: 記録しない) "
        )
    } else {
        tf!(" My changes: {dir} ", " 自分の操作: {dir} ")
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            title,
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ))
        .title_bottom(hint_footer(&crate::hints::my_changes(&app.keymap), area));
    if items.is_empty() {
        let text = Span::styled(
            Tr::new(
                "Nothing logged here yet (what you copy, move, rename or delete in kura shows up here and in `kura log`)",
                "まだ記録がない (kura でコピー・移動・名前変更・削除したものがここと `kura log` に出る)",
            )
            .get(),
            Style::default().fg(Color::Gray),
        );
        f.render_widget(
            Paragraph::new(text)
                .block(block)
                .wrap(ratatui::widgets::Wrap { trim: false }),
            area,
        );
        return 0;
    }
    let roots = [crate::human_log::Under::new(&crate::vfs::Location::Local(
        app.launch_dir.clone(),
    ))];
    let offset = crate::human_log::local_offset;
    let today = crate::human_log::local_today(&offset);
    let rows: Vec<ListItem> = items
        .iter()
        .map(|e| {
            // The paths come from the log file.
            let text =
                crate::archive::shown(&crate::human_log::format_row(e, &roots, &today, &offset));
            let style = if e.result == "failed" {
                Style::default().fg(Color::Red)
            } else {
                Style::default()
            };
            ListItem::new(Line::from(Span::styled(text, style)))
        })
        .collect();
    let mut state = ListState::default();
    state.select(Some(selected));
    let list = List::new(rows)
        .block(block)
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .highlight_symbol(">> ");
    f.render_stateful_widget(list, area, &mut state);
    state.offset()
}

/// Worktree list (`W`): `*` marks the worktree the pane is in; each row
/// shows the checkout, the path and the agents working there.
fn draw_worktrees(
    f: &mut Frame,
    area: Rect,
    app: &App,
    items: &[crate::worktrees::Worktree],
    selected: usize,
) -> usize {
    let current = app.current_worktree(items);
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            Tr::new(" Worktrees ", " worktree ").get(),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ))
        .title_bottom(hint_footer(&crate::hints::worktrees(&app.keymap), area));
    // Branches and paths from git, agents' names from herdr or tmux.
    let shown = crate::archive::shown;
    let width = items
        .iter()
        .map(|w| UnicodeWidthStr::width(shown(&w.checkout()).as_str()))
        .max()
        .unwrap_or(0);
    let rows: Vec<ListItem> = items
        .iter()
        .enumerate()
        .map(|(i, wt)| {
            let checkout = shown(&wt.checkout());
            let pad = width.saturating_sub(UnicodeWidthStr::width(checkout.as_str()));
            let mark = if current == Some(i) { "* " } else { "  " };
            let mut spans = vec![
                Span::raw(mark),
                Span::styled(
                    format!("{checkout}{}  ", " ".repeat(pad)),
                    Style::default().fg(Color::Green),
                ),
                Span::styled(
                    shown(&crate::home::tilde_path(&wt.path, &app.homes)),
                    Style::default().fg(Color::Blue),
                ),
            ];
            for (flag, text) in [
                (wt.locked, Tr::new(" (locked)", " (ロック中)").get()),
                (wt.prunable, Tr::new(" (prunable)", " (prune できる)").get()),
            ] {
                if flag {
                    spans.push(Span::styled(text, Style::default().fg(Color::DarkGray)));
                }
            }
            if !wt.agents.is_empty() {
                spans.push(Span::styled(
                    format!("  {}", shown(&crate::worktrees::agents_label(&wt.agents))),
                    Style::default().fg(Color::Magenta),
                ));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let mut state = ListState::default();
    state.select(Some(selected));
    let list = List::new(rows)
        .block(block)
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .highlight_symbol(">> ");
    f.render_stateful_widget(list, area, &mut state);
    state.offset()
}

/// Host list (`S`): "Local" (back to the local disk), then the hosts of
/// `~/.ssh/config`; `*` marks where the active pane is.
fn draw_hosts(f: &mut Frame, area: Rect, app: &App, items: &[String], selected: usize) -> usize {
    let pane = app.current_pane();
    let here = pane.location.host();
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            Tr::new(" ssh hosts ", " ssh の接続先 ").get(),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ))
        .title_bottom(hint_footer(&crate::hints::hosts(&app.keymap), area));
    let local = pane
        .local_dir()
        .map(std::path::Path::to_path_buf)
        .or_else(|| pane.last_local.clone())
        .unwrap_or_else(|| app.launch_dir.clone());
    let mark = |on: bool| if on { "* " } else { "  " };
    let mut rows = vec![ListItem::new(Line::from(vec![
        Span::raw(mark(here.is_none())),
        Span::styled("Local  ", Style::default().fg(Color::Green)),
        Span::styled(
            crate::archive::shown(&crate::home::tilde_path(&local, &app.homes)),
            Style::default().fg(Color::Blue),
        ),
    ]))];
    rows.extend(items.iter().map(|h| {
        ListItem::new(Line::from(vec![
            Span::raw(mark(here == Some(h.as_str()))),
            // From `~/.ssh/config` and the files it includes.
            Span::styled(crate::archive::shown(h), Style::default().fg(Color::Cyan)),
        ]))
    }));
    let mut state = ListState::default();
    state.select(Some(selected));
    let list = List::new(rows)
        .block(block)
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .highlight_symbol(">> ");
    f.render_stateful_widget(list, area, &mut state);
    state.offset()
}

/// The selection mark of the folder lists.
const DIR_HIGHLIGHT: &str = ">> ";

/// Directory list (`H`, `B`, `z`): `*` marks where the active pane is; folders that
/// no longer exist are dimmed.
fn draw_dirs(
    f: &mut Frame,
    area: Rect,
    app: &App,
    kind: crate::history::DirListKind,
    items: &[crate::history::DirRow],
    selected: usize,
) -> usize {
    let current = app.dir_list_current(kind, items.len());
    let mut title = vec![Span::styled(
        kind.title().get(),
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD),
    )];
    // The zoxide list shows what was typed to narrow it down.
    if kind == crate::history::DirListKind::Zoxide {
        title.push(Span::raw(format!(
            "{}_ ",
            crate::archive::shown(&app.zoxide.query)
        )));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Line::from(title))
        .title_bottom(hint_footer(&crate::hints::dirs(&app.keymap, kind), area));
    if items.is_empty() {
        let text = Paragraph::new(Span::styled(
            Tr::new("  No matching folder", "  一致するフォルダがない").get(),
            Style::default().fg(Color::DarkGray),
        ))
        .block(block);
        f.render_widget(text, area);
        return 0;
    }
    // Whether the local folders are there, as known now (asked in the
    // background: [`crate::dir_check`]).
    let now = std::time::Instant::now();
    // Inside the borders, besides `>> ` and the mark.
    let room = usize::from(area.width).saturating_sub(2 + DIR_HIGHLIGHT.len() + 2);
    let rows: Vec<ListItem> = items
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let mark = if current == Some(i) { "* " } else { "  " };
            let presence = app.dir_presence(&row.location, now);
            let note = presence.note().map(Tr::get);
            // Folders from the history, bookmarks or zoxide's output,
            // shortened in the middle so that their last folder shows (#255).
            let label =
                crate::archive::shown(&crate::history::location_label(&row.location, &app.homes));
            // The last folder name comes first: `(gone)` (or `(checking)`,
            // `(no reply)`) is left out when the name would not show whole
            // with it; the dim color still tells.
            let note = note.filter(|note| {
                let short = crate::columns::fit_path(
                    &label,
                    room.saturating_sub(UnicodeWidthStr::width(*note)),
                );
                match label.rfind('/') {
                    Some(i) => short.ends_with(&label[i..]),
                    None => short == label,
                }
            });
            let label = crate::columns::fit_path(
                &label,
                room.saturating_sub(note.map_or(0, UnicodeWidthStr::width)),
            );
            let style = if presence.dimmed() {
                Style::default().fg(Color::DarkGray)
            } else if row.location.host().is_some() {
                Style::default().fg(Color::Cyan)
            } else {
                Style::default().fg(Color::Blue)
            };
            let mut spans = vec![Span::raw(mark), Span::styled(label, style)];
            if let Some(note) = note {
                spans.push(Span::styled(note, Style::default().fg(Color::DarkGray)));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let mut state = ListState::default();
    state.select(Some(selected));
    let list = List::new(rows)
        .block(block)
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .highlight_symbol(DIR_HIGHLIGHT);
    f.render_stateful_widget(list, area, &mut state);
    state.offset()
}

/// External command menu (`:`): name, key and what is run.
fn draw_commands(
    f: &mut Frame,
    area: Rect,
    items: &[crate::external::External],
    keymap: &crate::keymap::Keymap,
    selected: usize,
) -> usize {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            Tr::new(" Commands ", " コマンド ").get(),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ))
        .title_bottom(hint_footer(&crate::hints::commands(keymap), area));
    let width = |s: &str| UnicodeWidthStr::width(s);
    // (name, key, what is run, in the background): the commands of the
    // config file, then kura's own.
    let entries: Vec<(String, String, String, bool)> = items
        .iter()
        .map(|c| {
            (
                c.name.clone(),
                c.key.map(|k| k.label()).unwrap_or_default(),
                c.run_text.clone(),
                c.mode == crate::external::RunMode::Background,
            )
        })
        .chain(crate::external::MENU_BUILTINS.iter().map(|b| {
            let key = crate::keymap::keys_for(crate::keymap::KeyMode::Filer, keymap, b.action)
                .first()
                .map(crate::keymap::Key::label)
                .unwrap_or_default();
            (
                b.name.get().to_string(),
                key,
                b.about.get().to_string(),
                false,
            )
        }))
        .collect();
    let name_width = entries.iter().map(|e| width(&e.0)).max().unwrap_or(0);
    let key_width = entries.iter().map(|e| width(&e.1)).max().unwrap_or(0);
    let mut rows: Vec<ListItem> = entries
        .into_iter()
        .map(|(name, key, run, background)| {
            let mut spans = vec![
                Span::raw(format!("{name}{}  ", " ".repeat(name_width - width(&name)))),
                Span::styled(
                    format!("{key}{}  ", " ".repeat(key_width - width(&key))),
                    Style::default().fg(Color::Green),
                ),
                Span::styled(run, Style::default().fg(Color::DarkGray)),
            ];
            if background {
                spans.push(Span::styled(
                    Tr::new("  (background)", "  (バックグラウンド)").get(),
                    Style::default().fg(Color::DarkGray),
                ));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    // Without commands of the config file: where to add them (not a row
    // to choose: the cursor and the mouse stop at kura's own).
    if items.is_empty() {
        rows.push(ListItem::new(Line::from(Span::styled(
            Tr::new(
                "Your own: [[commands]] in config.toml",
                "自分のコマンドは config.toml の [[commands]] で足せる",
            )
            .get(),
            Style::default().fg(Color::DarkGray),
        ))));
    }
    let mut state = ListState::default();
    state.select(Some(selected));
    let list = List::new(rows)
        .block(block)
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .highlight_symbol(">> ");
    f.render_stateful_widget(list, area, &mut state);
    state.offset()
}

/// The compare menu (`=`): how to compare the two folders.
fn draw_compare(
    f: &mut Frame,
    area: Rect,
    keymap: &crate::keymap::Keymap,
    selected: usize,
) -> usize {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            Tr::new(" Compare the folders ", " フォルダを比べる ").get(),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ))
        .title_bottom(hint_footer(&crate::hints::compare(keymap), area));
    // Each way with its key (as the config file leaves it).
    let keys: Vec<String> = crate::compare::CompareBy::ALL
        .iter()
        .map(|by| {
            let cmd = crate::command::Command::Compare(*by);
            let name = crate::keymap::action_name(&cmd).unwrap_or_default();
            crate::keymap::keys_for(crate::keymap::KeyMode::Compare, keymap, name)
                .first()
                .map(crate::keymap::Key::label)
                .unwrap_or_default()
        })
        .collect();
    let key_width = keys
        .iter()
        .map(|k| UnicodeWidthStr::width(k.as_str()))
        .max()
        .unwrap_or(0);
    let rows: Vec<ListItem> = crate::compare::CompareBy::ALL
        .iter()
        .zip(&keys)
        .map(|(by, key)| {
            let pad = " ".repeat(key_width - UnicodeWidthStr::width(key.as_str()));
            ListItem::new(Line::from(vec![
                Span::styled(format!("{key}{pad}  "), Style::default().fg(Color::Green)),
                Span::raw(by.label().get()),
            ]))
        })
        .collect();
    let mut state = ListState::default();
    state.select(Some(selected));
    let list = List::new(rows)
        .block(block)
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .highlight_symbol(">> ");
    f.render_stateful_widget(list, area, &mut state);
    state.offset()
}

/// Key help (`?`): the keys of the mode it was opened from, one action per
/// row, with the config file's changes.
fn draw_help(
    f: &mut Frame,
    area: Rect,
    of: crate::keymap::KeyMode,
    rows: &[crate::keymap::HelpRow],
    selected: usize,
) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            tf!(" Keys: {} ", " キー: {} ", of.title_tr().get()),
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ))
        .title_bottom(hint_footer(
            Tr::new(" ?/q/Esc: close ", " ?/q/Esc: 閉じる ").get(),
            area,
        ));
    // Inside the borders, after the highlight symbol (`>> `).
    let avail = area.width.saturating_sub(2 + 3) as usize;
    let items = help_items(rows, avail);
    let mut state = ListState::default();
    state.select(Some(selected));
    let list = List::new(items)
        .block(block)
        .highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .highlight_symbol(">> ");
    f.render_stateful_widget(list, area, &mut state);
}

/// How the key help lays its rows out in a given width: the description
/// goes before the action name, which is only for the config file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HelpLayout {
    /// Keys, the action name, then the description, each in a column.
    Full,
    /// [`HelpLayout::Full`] with the description wrapped inside its column.
    FullWrapped,
    /// Keys and the description; no action names.
    NoAction,
    /// Keys and the description, wrapped inside its column.
    Wrapped,
    /// The keys on a line, the description wrapped on the lines below.
    Stacked,
}

/// The narrowest description column the wrapped layouts use: below it
/// the action names go, then the description goes under the keys.
const HELP_MIN_DESCRIPTION: usize = 20;

/// The columns of the key help: the widest keys and action name.
fn help_widths(rows: &[crate::keymap::HelpRow]) -> (usize, usize) {
    let keys = rows.iter().map(|r| r.keys.width()).max().unwrap_or(0);
    let action = rows.iter().map(|r| r.action.width()).max().unwrap_or(0);
    (keys, action)
}

/// The layout of the key help `avail` cells wide: the first one in which
/// every description fits.
fn help_layout(rows: &[crate::keymap::HelpRow], avail: usize) -> HelpLayout {
    let (keys, action) = help_widths(rows);
    let description = rows
        .iter()
        .map(|r| r.description.width())
        .max()
        .unwrap_or(0);
    let before_description = keys + 2 + action + 2;
    if before_description + description <= avail {
        HelpLayout::Full
    } else if avail.saturating_sub(before_description) >= HELP_MIN_DESCRIPTION {
        HelpLayout::FullWrapped
    } else if keys + 2 + description <= avail {
        HelpLayout::NoAction
    } else if avail.saturating_sub(keys + 2) >= HELP_MIN_DESCRIPTION {
        HelpLayout::Wrapped
    } else {
        HelpLayout::Stacked
    }
}

/// The rows of the key help laid out `avail` cells wide (see
/// [`HelpLayout`]); one item per row, of one line or more.
fn help_items(rows: &[crate::keymap::HelpRow], avail: usize) -> Vec<ListItem<'static>> {
    let layout = help_layout(rows, avail);
    let (width, action_width) = help_widths(rows);
    let key_style = Style::default().fg(Color::Green);
    let keys = |row: &crate::keymap::HelpRow| {
        let pad = width.saturating_sub(row.keys.width());
        Span::styled(format!("{}{}  ", row.keys, " ".repeat(pad)), key_style)
    };
    let action = |row: &crate::keymap::HelpRow| {
        let pad = action_width.saturating_sub(row.action.width());
        Span::styled(
            format!("{}{}  ", row.action, " ".repeat(pad)),
            Style::default().fg(Color::Cyan),
        )
    };
    rows.iter()
        .map(|row| match layout {
            HelpLayout::Full => ListItem::new(Line::from(vec![
                keys(row),
                action(row),
                Span::raw(row.description.clone()),
            ])),
            HelpLayout::NoAction => ListItem::new(Line::from(vec![
                keys(row),
                Span::raw(row.description.clone()),
            ])),
            HelpLayout::FullWrapped | HelpLayout::Wrapped => {
                let head = if layout == HelpLayout::FullWrapped {
                    vec![keys(row), action(row)]
                } else {
                    vec![keys(row)]
                };
                let indent: usize = head.iter().map(ratatui::prelude::Span::width).sum();
                let lines = wrap_to_width(&row.description, avail - indent)
                    .into_iter()
                    .enumerate()
                    .map(|(i, text)| {
                        let mut spans = if i == 0 {
                            head.clone()
                        } else {
                            vec![Span::raw(" ".repeat(indent))]
                        };
                        spans.push(Span::raw(text));
                        Line::from(spans)
                    })
                    .collect::<Vec<_>>();
                ListItem::new(lines)
            }
            HelpLayout::Stacked => {
                let mut lines = vec![Line::from(Span::styled(row.keys.clone(), key_style))];
                lines.extend(
                    wrap_to_width(&row.description, avail.saturating_sub(2).max(1))
                        .into_iter()
                        .map(|text| Line::from(format!("  {text}"))),
                );
                ListItem::new(lines)
            }
        })
        .collect()
}

/// `text` cut into lines at most `width` cells wide (by display width):
/// English breaks at spaces, other text between any two characters; a run
/// of ASCII letters (`Markdown`, `@path`) is cut only when it is wider than
/// a line.
fn wrap_to_width(text: &str, width: usize) -> Vec<String> {
    use unicode_width::UnicodeWidthChar;
    let width = width.max(1);
    // Words: runs of non-space ASCII, spaces, and each other character.
    let mut words: Vec<&str> = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        let next = i + c.len_utf8();
        let joins = |p: char| p.is_ascii_graphic() && c.is_ascii_graphic();
        let prev = text[..i].chars().next_back();
        if i > start && !prev.is_some_and(joins) {
            words.push(&text[start..i]);
            start = i;
        }
        if next == text.len() {
            words.push(&text[start..]);
        }
    }
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in words {
        let fits = line.width() + word.width() <= width;
        if word == " " {
            if !line.is_empty() && fits {
                line.push(' ');
            }
            continue;
        }
        if !fits && !line.is_empty() {
            lines.push(line.trim_end().to_string());
            line = String::new();
        }
        for c in word.chars() {
            let w = c.width().unwrap_or(0);
            if line.width() + w > width && !line.is_empty() {
                lines.push(std::mem::take(&mut line));
            }
            line.push(c);
        }
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line.trim_end().to_string());
    }
    lines
}

/// The red pen (`a` in the preview): the image with the marks, the notes
/// below it. Returns where the image is, for the mouse.
fn draw_annotation(f: &mut Frame, area: Rect, app: &mut App) -> Option<Rect> {
    let title = app.preview.title().unwrap_or_default();
    let block = Block::default().borders(Borders::ALL).title(Span::styled(
        format!(" {} {title} ", Tr::new("Red pen:", "赤ペン:").get()),
        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
    ));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let session = app.annotation.as_mut()?;
    let notes = crate::annotate::notes(&session.marks);
    let rows = u16::try_from(notes.len())
        .unwrap_or(u16::MAX)
        .min(inner.height / 3);
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(0), Constraint::Length(rows)])
        .split(inner);
    session.draw(f, parts[0]);
    let skipped = notes.len().saturating_sub(usize::from(rows));
    let lines: Vec<Line> = notes
        .iter()
        .skip(skipped)
        .map(|n| Line::from(Span::styled(n.as_str(), Style::default().fg(Color::Red))))
        .collect();
    f.render_widget(Paragraph::new(lines), parts[1]);
    session.image_rect()
}

/// Pane preview (`P`) of an image / video, loaded in the background by
/// `app.preview` ("Loading…" until it is ready).
fn draw_media_preview(f: &mut Frame, area: Rect, app: &mut App) {
    let keymap = &app.keymap;
    let title = app.preview.title().unwrap_or_default();
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            format!(" {title} "),
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        ))
        .title_bottom(hint_footer(&crate::hints::pane_preview(keymap), area));
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.preview.draw_body(f, inner);
}

/// Text preview pane (`P`): the file's first lines, or why there are none.
/// Returns where the text was drawn, for the mouse.
fn draw_text_preview(
    f: &mut Frame,
    area: Rect,
    content: &PreviewContent,
    keymap: &crate::keymap::Keymap,
    selection: Option<&crate::text_select::Selection>,
) -> Option<crate::text_select::TextView> {
    let title = match content {
        PreviewContent::Text(doc) => crate::archive::shown(&doc.title),
        PreviewContent::Message(_) => Tr::new("Preview", "プレビュー").get().to_string(),
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            format!(" {title} "),
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        ))
        .title_bottom(hint_footer(&crate::hints::pane_preview(keymap), area));
    match content {
        PreviewContent::Text(doc) => Some(text_view::draw(f, area, block, doc, 0, selection).2),
        PreviewContent::Message(msg) => {
            // It may carry an error from the host or from an archive's
            // library.
            let msg = crate::archive::shown(msg);
            f.render_widget(
                Paragraph::new(Span::styled(msg, Style::default().fg(Color::Gray))).block(block),
                area,
            );
            None
        }
    }
}

/// Helper to create a centered rect using the given percentage width and height of the available rect
/// Delete confirmation popup sized to its contents.
fn draw_delete_dialog(
    f: &mut Frame,
    items: &[std::path::PathBuf],
    kind: DeleteKind,
    host: Option<&str>,
) {
    let area = f.area();
    // Rows available inside the borders.
    let max_lines = area.height.saturating_sub(2) as usize;
    let lines = dialog_lines(items, kind, host, max_lines);
    let content_w = lines.iter().map(|l| l.width()).max().unwrap_or(0);
    let content_w = u16::try_from(content_w).unwrap_or(u16::MAX);
    let width = content_w.saturating_add(4).max(40).min(area.width);
    let height = u16::try_from(lines.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2)
        .min(area.height);
    let popup = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };
    let border_style = match kind {
        DeleteKind::Normal => Style::default(),
        DeleteKind::Permanent => Style::default().fg(Color::Red),
    };
    let block = Block::default()
        .title(dialog_title(kind))
        .borders(Borders::ALL)
        .border_style(border_style);
    let text: Vec<Line> = lines
        .into_iter()
        .map(|l| Line::from(format!(" {l}")))
        .collect();
    f.render_widget(Clear, popup);
    f.render_widget(Paragraph::new(text).block(block), popup);
}

/// `E`: the renames, asked about before they are carried out.
fn draw_confirm_bulk_rename(
    f: &mut Frame,
    renames: &[crate::bulk_rename::Rename],
    host: Option<&str>,
) {
    let area = f.area();
    let max_lines = area.height.saturating_sub(2) as usize;
    let lines = crate::bulk_rename::dialog_lines(renames, host, max_lines);
    let content_w = lines
        .iter()
        .map(|l| unicode_width::UnicodeWidthStr::width(l.as_str()))
        .max()
        .unwrap_or(0);
    let content_w = u16::try_from(content_w).unwrap_or(u16::MAX);
    let width = content_w.saturating_add(4).max(40).min(area.width);
    let height = u16::try_from(lines.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2)
        .min(area.height);
    let popup = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };
    let block = Block::default()
        .title(Tr::new(" Rename? ", " 名前を変える? ").get())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(Color::Yellow));
    let text: Vec<Line> = lines
        .into_iter()
        .map(|l| Line::from(format!(" {l}")))
        .collect();
    f.render_widget(Clear, popup);
    f.render_widget(Paragraph::new(text).block(block), popup);
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let vertical_chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);
    let middle = vertical_chunks[1];
    let horizontal_chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(middle);
    horizontal_chunks[1]
}

/// One paragraph of a dialog ([`fit_dialog`]). When the screen is too
/// small, the paragraphs with the highest `cut` lose their last rows first;
/// [`Para::KEEP`] (the keys to press) are never cut.
struct Para {
    text: String,
    style: Style,
    cut: u8,
}

impl Para {
    /// Never cut: the keys to press and what they do.
    const KEEP: u8 = 0;

    fn new(text: impl Into<String>, style: Style, cut: u8) -> Para {
        Para {
            text: text.into(),
            style,
            cut,
        }
    }

    /// A blank row between paragraphs, dropped before any text is cut.
    fn blank() -> Para {
        Para::new("", Style::default(), u8::MAX)
    }
}

/// Widest a dialog grows to on a narrow screen to fit its longest paragraph
/// on one row (a wide screen keeps its percentage).
const DIALOG_MIN_COLS: u16 = 64;

/// A dialog sized to its text: as large as `percent_x`×`percent_y` of
/// `area` (the size it always had), wider on a narrow screen (up to
/// [`DIALOG_MIN_COLS`]), and taller to show every wrapped row, within the
/// screen. When the rows still do not fit, the rows of the paragraphs with
/// the highest [`Para::cut`] are dropped from the end, and the last row
/// left of that kind ends in `…`.
fn fit_dialog(
    area: Rect,
    percent_x: u16,
    percent_y: u16,
    paras: &[Para],
) -> (Rect, Vec<Line<'static>>) {
    let base = centered_rect(percent_x, percent_y, area);
    let longest = paras.iter().map(|p| p.text.width()).max().unwrap_or(0);
    // Borders and one cell of padding on each side.
    let width = dialog_width(area, percent_x, longest.saturating_add(4));
    // Inside the borders and the padding ([`dialog_block`]).
    let inner_w = usize::from(width.saturating_sub(4));
    let mut rows: Vec<Vec<String>> = paras
        .iter()
        .map(|p| wrap_to_width(&p.text, inner_w))
        .collect();
    let inner_h = usize::from(area.height.saturating_sub(2));
    let mut total: usize = rows.iter().map(Vec::len).sum();
    let mut cut_levels: Vec<u8> = Vec::new();
    while total > inner_h {
        // The last paragraph with rows left of the highest level.
        // (`max_by_key` returns the last of equals.)
        let Some(i) = (0..paras.len())
            .filter(|&i| paras[i].cut > Para::KEEP && !rows[i].is_empty())
            .max_by_key(|&i| paras[i].cut)
        else {
            break;
        };
        rows[i].pop();
        total -= 1;
        if !cut_levels.contains(&paras[i].cut) {
            cut_levels.push(paras[i].cut);
        }
    }
    // Mark where text was cut: the last row left of each level that lost rows.
    for level in cut_levels {
        let last = (0..paras.len())
            .rev()
            .find(|&i| paras[i].cut == level && !paras[i].text.is_empty() && !rows[i].is_empty());
        if let Some(row) = last.and_then(|i| rows[i].last_mut()) {
            ellipsize(row, inner_w);
        }
    }
    let lines: Vec<Line<'static>> = paras
        .iter()
        .zip(rows)
        .flat_map(|(p, rows)| {
            rows.into_iter()
                .map(move |r| Line::from(Span::styled(r, p.style)))
        })
        .collect();
    let height = u16::try_from(lines.len())
        .unwrap_or(u16::MAX)
        .saturating_add(2)
        .max(base.height)
        .min(area.height);
    let popup = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };
    (popup, lines)
}

/// The width of a dialog that `needs` cells (borders included): its usual
/// `percent_x` of `area`, wider on a narrow screen up to
/// [`DIALOG_MIN_COLS`], within the screen.
fn dialog_width(area: Rect, percent_x: u16, needs: usize) -> u16 {
    let usual = centered_rect(percent_x, 100, area).width;
    let needs = u16::try_from(needs).unwrap_or(u16::MAX);
    usual.max(needs.min(DIALOG_MIN_COLS)).min(area.width)
}

/// `popup` made `width` wide, centered in `area` again.
fn with_width(popup: Rect, width: u16, area: Rect) -> Rect {
    Rect {
        x: area.x + (area.width - width) / 2,
        width,
        ..popup
    }
}

/// The frame of a [`fit_dialog`]: borders and one cell of padding on
/// each side.
fn dialog_block<'a>(title: impl Into<Line<'a>>) -> Block<'a> {
    Block::default()
        .title(title)
        .borders(Borders::ALL)
        .padding(ratatui::widgets::Padding::horizontal(1))
}

/// `row` ending in `…`, within `width` cells.
fn ellipsize(row: &mut String, width: usize) {
    while !row.is_empty() && row.width() + 1 > width {
        row.pop();
    }
    let kept = row.trim_end().len();
    row.truncate(kept);
    row.push('…');
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};
    use std::path::PathBuf;

    fn render(items: &[PathBuf], kind: DeleteKind, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| draw_delete_dialog(f, items, kind, None))
            .unwrap();
        let buf = term.backend().buffer();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The screen after `draw`, one string per row (a wide character once).
    fn dialog_rows(w: u16, h: u16, draw: impl FnOnce(&mut Frame)) -> Vec<String> {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(draw).unwrap();
        let buf = term.backend().buffer();
        (0..h)
            .map(|y| {
                let mut out = String::new();
                let mut x = 0;
                while x < w {
                    let s = buf[(x, y)].symbol();
                    out.push_str(s);
                    x += UnicodeWidthStr::width(s).max(1) as u16;
                }
                out
            })
            .collect()
    }

    /// The text of a dialog, all rows joined, without spaces or borders.
    fn squeezed(rows: &[String]) -> String {
        rows.concat()
            .chars()
            .filter(|c| !c.is_whitespace() && !"│─┌┐└┘".contains(*c))
            .collect()
    }

    fn ask(app: &App, message: &str) -> crate::ask_edit::Ask {
        crate::ask_edit::Ask {
            path: app.launch_dir.join("notes/answer.md"),
            message: crate::ask_edit::clean_message(message),
            deadline: std::time::Instant::now(),
            shown: true,
            editing: false,
            reply: None,
        }
    }

    fn ask_app() -> (tempfile::TempDir, App) {
        let tmp = tempfile::tempdir().unwrap();
        let app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().to_path_buf(),
        )
        .unwrap();
        (tmp, app)
    }

    #[test]
    fn ask_edit_shows_the_keys_and_what_the_ai_is_told_on_a_small_screen() {
        use crate::i18n::{use_lang, Lang};
        let (_tmp, app) = ask_app();
        let long = "このファイルに、来週の会議で話したい議題と、それぞれにかかりそうな時間を書いてください。"
            .repeat(6);
        for lang in [Lang::En, Lang::Ja] {
            let _lang = use_lang(lang);
            let (keys, told) = crate::i18n::pick(
                || ("otherkeys:decline", "neverwhatyouwrite."),
                || ("ほかのキー:断る", "書いた中身は伝えない。"),
            );
            for (w, h) in [(40, 12), (60, 15), (80, 24)] {
                let a = ask(&app, &long);
                let rows = dialog_rows(w, h, |f| draw_ask_edit(f, &a, &app));
                let text = squeezed(&rows);
                let at = |what: &str| text.find(what);
                assert!(
                    at(keys).is_some(),
                    "{lang:?} {w}x{h}: keys\n{}",
                    rows.join("\n")
                );
                assert!(
                    at(told).is_some(),
                    "{lang:?} {w}x{h}: told\n{}",
                    rows.join("\n")
                );
                assert!(
                    text.contains("saved/cancelled/timeout"),
                    "{lang:?} {w}x{h}\n{}",
                    rows.join("\n")
                );
                if h < 24 {
                    // The message is cut short, above the keys.
                    let cut = at("…").expect("message cut");
                    assert!(cut < at(keys).unwrap(), "{}", rows.join("\n"));
                } else {
                    // Room enough: the whole message, as before.
                    assert!(
                        text.contains("書いてください。\u{201d}"),
                        "{}",
                        rows.join("\n")
                    );
                }
            }
        }
    }

    #[test]
    fn ask_edit_keeps_its_size_on_a_large_screen() {
        let (_tmp, app) = ask_app();
        let a = ask(&app, "Write the agenda for next week");
        let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
        term.draw(|f| draw_ask_edit(f, &a, &app)).unwrap();
        let old = centered_rect(70, 40, Rect::new(0, 0, 120, 40));
        let buf = term.backend().buffer();
        // The frame is where it always was.
        assert_eq!(buf[(old.x, old.y)].symbol(), "┌");
        assert_eq!(buf[(old.right() - 1, old.bottom() - 1)].symbol(), "┘");
    }

    /// Asserts that every piece of `wanted` (spaces left out) is on the
    /// screen drawn by `draw` at 40x12 and 60x15, in English and Japanese.
    fn shows_on_small_screens(
        what: &str,
        wanted: impl Fn() -> Vec<String>,
        draw: impl Fn(&mut Frame),
    ) {
        use crate::i18n::{use_lang, Lang};
        for lang in [Lang::En, Lang::Ja] {
            let _lang = use_lang(lang);
            for (w, h) in [(40, 12), (60, 15)] {
                let rows = dialog_rows(w, h, &draw);
                let text = squeezed(&rows);
                for piece in wanted() {
                    let piece: String = piece.split_whitespace().collect();
                    assert!(
                        text.contains(&piece),
                        "{what} {lang:?} {w}x{h}: {piece}\n{}",
                        rows.join("\n")
                    );
                }
            }
        }
    }

    #[test]
    fn the_quit_question_shows_on_a_small_screen() {
        shows_on_small_screens(
            "quit",
            || {
                vec![Tr::new("Quit anyway? (y/n)", "それでも終了? (y/n)")
                    .get()
                    .into()]
            },
            |f| draw_confirm_quit(f, 2, 3),
        );
    }

    #[test]
    fn the_undo_dialog_shows_what_happens_on_a_small_screen() {
        shows_on_small_screens(
            "undo",
            || {
                vec![
                    "notes.txt".into(),
                    Tr::new("go to the Trash.", "ゴミ箱へ移す。").get().into(),
                    Tr::new(
                        "y: undo   other keys: cancel",
                        "y: 取り消す   ほかのキー: やめる",
                    )
                    .get()
                    .into(),
                ]
            },
            |f| draw_confirm_undo(f, "Undo: move notes.txt? (y/n)"),
        );
    }

    #[test]
    fn the_reload_keys_show_with_many_long_changes() {
        let changes: Vec<String> = (0..12)
            .map(|i| format!("[ai] deny に追加: ~/とても長いフォルダの名前/その{i}/秘密の書類"))
            .collect();
        shows_on_small_screens(
            "reload",
            || {
                vec![Tr::new(
                    "(y: reload / other key: keep the current config)",
                    "(y: 読み直す / ほかのキー: 今の設定のまま)",
                )
                .get()
                .into()]
            },
            |f| draw_confirm_reload(f, &changes),
        );
    }

    /// An app asking about copying a long Japanese name onto one that
    /// exists in the other pane.
    fn paste_conflict_app() -> (tempfile::TempDir, App) {
        paste_conflict_app_named(&format!("{}.txt", "とても長い名前の会議の議事録".repeat(5)))
    }

    /// An app asking about copying `name` onto one that exists in the
    /// other pane.
    fn paste_conflict_app_named(name: &str) -> (tempfile::TempDir, App) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let name = name.to_string();
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::write(root.join(&name), "a").unwrap();
        std::fs::write(root.join("sub").join(&name), "b").unwrap();
        let mut app = App::with_panes(
            ratatui_image::picker::Picker::halfblocks(),
            root.clone(),
            root.join("sub"),
            root.clone(),
        )
        .unwrap();
        let at = app
            .left
            .items
            .iter()
            .position(|e| e.file_name() == name.as_str())
            .unwrap();
        app.left.selected = at;
        let _ = app.apply(crate::command::Command::CopyToOther);
        assert!(matches!(app.mode, Mode::PasteConflict { .. }));
        (tmp, app)
    }

    #[test]
    fn the_paste_conflict_keys_show_with_a_long_name() {
        let (_tmp, app) = paste_conflict_app();
        let Mode::PasteConflict { pending } = &app.mode else {
            unreachable!()
        };
        shows_on_small_screens(
            "paste conflict",
            || {
                vec![
                    Tr::new(
                        "o: Overwrite   s: Skip   b: Keep both",
                        "o: 上書き   s: 飛ばす   b: 両方残す",
                    )
                    .get()
                    .into(),
                    Tr::new(
                        "O / S / B: apply to all remaining",
                        "O / S / B: 残りすべてに同じ答え",
                    )
                    .get()
                    .into(),
                    "Esc:".into(),
                ]
            },
            |f| draw_paste_conflict(f, pending),
        );
    }

    #[test]
    fn the_paste_conflict_makes_the_name_harmless() {
        // An escape sequence and a right-to-left override in the name.
        let (_tmp, app) = paste_conflict_app_named("a\u{1b}[2Jb\u{202e}txt.exe");
        let Mode::PasteConflict { pending } = &app.mode else {
            unreachable!()
        };
        let rows = dialog_rows(60, 15, |f| draw_paste_conflict(f, pending));
        let text = rows.concat();
        assert!(!text.contains('\u{1b}'), "{text:?}");
        assert!(!text.contains('\u{202e}'), "{text:?}");
        assert!(text.contains("a?[2Jb?txt.exe"), "{}", rows.join("\n"));
    }

    /// A name with an escape sequence and a right-to-left override.
    const EVIL: &str = "a\u{1b}[2Jb\u{202e}txt.exe";

    /// Neither the escape nor the override reaches the screen; the name
    /// shows with `?` in their places.
    fn harmless(rows: &[String]) {
        let text = rows.concat();
        assert!(!text.contains('\u{1b}'), "{text:?}");
        assert!(!text.contains('\u{202e}'), "{text:?}");
        assert!(text.contains("a?[2Jb?txt.exe"), "{}", rows.join("\n"));
    }

    /// An app in a folder named [`EVIL`] holding a file named so, the
    /// cursor on it.
    fn evil_app() -> (tempfile::TempDir, App) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap().join(EVIL);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join(EVIL), "a").unwrap();
        let app = App::with_dir(ratatui_image::picker::Picker::halfblocks(), dir).unwrap();
        (tmp, app)
    }

    #[test]
    fn the_pane_title_makes_the_folder_name_harmless() {
        let (_tmp, mut app) = evil_app();
        // Wide enough for the whole path in the title (the second row).
        let rows = dialog_rows(300, 12, |f| ui(f, &mut app));
        harmless(&rows[1..2]);
    }

    #[test]
    fn the_git_branch_is_harmless() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().into(),
        )
        .unwrap();
        let mut git = crate::git::GitStatus::default();
        git.branch = Some(EVIL.into());
        app.left.git = Some(git);
        harmless(&dialog_rows(100, 12, |f| ui(f, &mut app)));
    }

    #[test]
    fn the_rename_prompt_makes_the_names_harmless() {
        let (_tmp, mut app) = evil_app();
        let _ = app.apply(crate::command::Command::RenameStart);
        assert!(matches!(app.mode, Mode::Rename { .. }));
        let rows = dialog_rows(100, 12, |f| ui(f, &mut app));
        assert!(
            rows.iter()
                .any(|r| r.contains("rename: a?[2Jb?txt.exe -> a?[2Jb?txt.exe")),
            "{}",
            rows.join("\n")
        );
        harmless(&rows);
    }

    #[test]
    fn the_undo_question_makes_the_name_harmless() {
        let question = format!("Undo: Renamed {EVIL} to x? (y/n)");
        harmless(&dialog_rows(80, 15, |f| draw_confirm_undo(f, &question)));
    }

    #[test]
    fn the_viewer_and_preview_titles_make_the_name_harmless() {
        let doc = crate::text_view::TextDoc::plain(EVIL.into(), "x");
        let content = PreviewContent::Text(doc);
        harmless(&dialog_rows(80, 10, |f| {
            draw_text_preview(
                f,
                f.area(),
                &content,
                &crate::keymap::Keymap::default(),
                None,
            );
        }));
        let (_tmp, mut app) = evil_app();
        let _ = app.apply(crate::command::Command::Open);
        assert!(matches!(app.mode, Mode::Viewer { .. }), "not in the viewer");
        harmless(&dialog_rows(80, 10, |f| ui(f, &mut app)));
    }

    #[test]
    fn a_message_in_the_text_preview_is_harmless() {
        // An error from the host, for one.
        let content = PreviewContent::Message(format!("Cannot read: {EVIL}"));
        harmless(&dialog_rows(80, 10, |f| {
            draw_text_preview(
                f,
                f.area(),
                &content,
                &crate::keymap::Keymap::default(),
                None,
            );
        }));
    }

    #[test]
    fn the_worktrees_make_branches_paths_and_agents_harmless() {
        let tmp = tempfile::tempdir().unwrap();
        let app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().into(),
        )
        .unwrap();
        let wt = |branch: &str, path: &str, agents: Vec<String>| crate::worktrees::Worktree {
            path: PathBuf::from("/w").join(path),
            head: None,
            branch: Some(branch.into()),
            detached: false,
            bare: false,
            locked: false,
            prunable: false,
            agents,
        };
        for items in [
            vec![wt(EVIL, "p", vec![])],
            vec![wt("main", EVIL, vec![])],
            vec![wt("main", "p", vec![format!("claude \"{EVIL}\" (%1)")])],
        ] {
            harmless(&dialog_rows(100, 8, |f| {
                draw_worktrees(f, f.area(), &app, &items, 0);
            }));
        }
    }

    #[test]
    fn the_plan_screen_makes_a_failed_steps_error_harmless() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let mut app =
            App::with_dir(ratatui_image::picker::Picker::halfblocks(), root.clone()).unwrap();
        let plan = serde_json::json!({
            "version": 1,
            "title": "t",
            "steps": [{"op": "mkdir", "path": "photos"}],
        });
        app.open_plan(plan, None).unwrap();
        // As the OS or an sftp server may say it.
        let error = format!("No such file: {EVIL}");
        app.plan.as_mut().unwrap().rows[0].outcome =
            Some(crate::plan::Outcome2::Failed(error.clone()));
        harmless(&dialog_rows(160, 20, |f| ui(f, &mut app)));
        // What goes back to the sender is as it was.
        let result = app.plan.as_ref().unwrap().result();
        assert_eq!(result["steps"][0]["error"], error.as_str());
    }

    #[test]
    fn the_agent_changes_make_the_paths_harmless() {
        let (_tmp, mut app) = evil_app();
        // The start folder (the title) and a changed file (a row).
        let dir = app.launch_dir.clone();
        harmless(&dialog_rows(300, 10, |f| {
            draw_changes(f, f.area(), &app, &[dir.join(EVIL)], 0);
        }));
        app.launch_dir = PathBuf::from("/plain");
        harmless(&dialog_rows(300, 10, |f| {
            draw_changes(f, f.area(), &app, &[dir.join(EVIL)], 0);
        }));
        harmless(&dialog_rows(300, 10, |f| {
            draw_changes(f, f.area(), &app, &[PathBuf::from("/plain").join(EVIL)], 0);
        }));
    }

    #[test]
    fn my_changes_make_the_paths_harmless() {
        let (_tmp, mut app) = evil_app();
        let entry = |from: &str| -> crate::human_log::Entry {
            serde_json::from_value(serde_json::json!({
                "time": "2026-12-09T00:00:00.000Z",
                "seq": 1,
                "op": "rename",
                "from": from,
                "to": "/plain/b",
                "result": "ok",
                "group": "g",
                "instance": {"pid": 1, "started": "2026-12-09T00:00:00Z"},
            }))
            .unwrap()
        };
        // The start folder (the title), then a path from the log (a row).
        harmless(&dialog_rows(300, 10, |f| {
            draw_my_changes(f, f.area(), &app, &[entry("/plain/a")], 0);
        }));
        app.launch_dir = PathBuf::from("/plain");
        harmless(&dialog_rows(300, 10, |f| {
            draw_my_changes(f, f.area(), &app, &[entry(&format!("/x/{EVIL}"))], 0);
        }));
    }

    #[test]
    fn the_hosts_make_the_names_harmless() {
        // The local folder, then a host from `~/.ssh/config`.
        let (_tmp, app) = evil_app();
        harmless(&dialog_rows(300, 10, |f| {
            draw_hosts(f, f.area(), &app, &["plain".into()], 0);
        }));
        let tmp = tempfile::tempdir().unwrap();
        let app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().into(),
        )
        .unwrap();
        harmless(&dialog_rows(300, 10, |f| {
            draw_hosts(f, f.area(), &app, &[EVIL.into()], 0);
        }));
    }

    #[test]
    fn the_folder_lists_make_the_folders_harmless() {
        use crate::history::{DirListKind, DirRow};
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().into(),
        )
        .unwrap();
        let rows = |name: &str| {
            vec![DirRow {
                location: crate::vfs::Location::Local(PathBuf::from("/x").join(name)),
            }]
        };
        for kind in [
            DirListKind::History,
            DirListKind::Bookmarks,
            DirListKind::Zoxide,
        ] {
            harmless(&dialog_rows(200, 10, |f| {
                draw_dirs(f, f.area(), &app, kind, &rows(EVIL), 0);
            }));
        }
        // What was typed to narrow zoxide's list down (pasted, maybe).
        app.zoxide.query = EVIL.into();
        harmless(&dialog_rows(200, 10, |f| {
            draw_dirs(f, f.area(), &app, DirListKind::Zoxide, &rows("plain"), 0);
        }));
    }

    #[test]
    fn the_input_lines_make_what_is_typed_harmless() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().into(),
        )
        .unwrap();
        for mode in [
            Mode::Search { query: EVIL.into() },
            Mode::MakeDir {
                buffer: EVIL.into(),
            },
            Mode::Pattern {
                kind: crate::mode::PatternKind::Mark,
                buffer: EVIL.into(),
            },
        ] {
            app.mode = mode;
            harmless(&dialog_rows(100, 10, |f| ui(f, &mut app)));
        }
    }

    #[test]
    fn the_delete_dialog_makes_the_names_harmless() {
        let items = vec![PathBuf::from("/x").join(EVIL), PathBuf::from("/x/b")];
        let text = render(&items, DeleteKind::Normal, 60, 15);
        harmless(&[text]);
    }

    #[test]
    fn the_pane_list_makes_the_names_harmless() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::write(root.join(EVIL), "a").unwrap();
        let mut app =
            App::with_dir(ratatui_image::picker::Picker::halfblocks(), root.clone()).unwrap();
        harmless(&dialog_rows(80, 12, |f| ui(f, &mut app)));
    }

    #[test]
    fn the_drop_menu_makes_the_name_harmless() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join(EVIL), "a").unwrap();
        let mut app =
            App::with_dir(ratatui_image::picker::Picker::halfblocks(), root.clone()).unwrap();
        let _ = app.apply(crate::command::Command::OfferDrop(vec![outside.join(EVIL)]));
        assert!(matches!(app.mode, Mode::Drop { .. }));
        harmless(&dialog_rows(100, 15, |f| ui(f, &mut app)));
        // What is dropped is the file itself.
        let Mode::Drop { offer, .. } = &app.mode else {
            unreachable!()
        };
        assert_eq!(offer.paths, vec![outside.join(EVIL)]);
    }

    #[test]
    fn the_send_target_makes_the_agent_names_harmless() {
        let agents = vec![crate::ade::Agent {
            pane_id: "w1-3".into(),
            workspace_id: "w1".into(),
            tab_id: "t1".into(),
            agent: Some("codex".into()),
            name: Some(EVIL.into()),
            cwd: None,
        }];
        harmless(&dialog_rows(80, 12, |f| {
            draw_send_target(f, &agents, 0);
        }));
    }

    #[test]
    fn the_transfer_reason_is_harmless() {
        let (_tmp, app) = paste_conflict_app();
        let Mode::PasteConflict { pending } = &app.mode else {
            unreachable!()
        };
        let reason = format!("{EVIL} is denied to AI by *.exe (config)");
        harmless(&dialog_rows(80, 15, |f| {
            draw_confirm_transfer(f, pending, &reason);
        }));
    }

    #[test]
    fn the_transfer_keys_show_with_a_long_reason() {
        let (_tmp, app) = paste_conflict_app();
        let Mode::PasteConflict { pending } = &app.mode else {
            unreachable!()
        };
        let reason = format!(
            "{} は AI に読ませない場所（[ai] deny）にある",
            "とても長いフォルダの名前/".repeat(8)
        );
        shows_on_small_screens(
            "transfer",
            || {
                vec![crate::i18n::pick(
                    || "anyway   other keys: cancel".into(),
                    || "ほかのキー: やめる".into(),
                )]
            },
            |f| draw_confirm_transfer(f, pending, &reason),
        );
    }

    #[test]
    fn the_send_target_keys_show_on_a_narrow_screen() {
        let agents = vec![
            crate::ade::Agent::claude_ide(),
            crate::ade::Agent {
                pane_id: "w1-3".into(),
                workspace_id: "w1".into(),
                tab_id: "t1".into(),
                agent: Some("codex".into()),
                name: Some("レビュー係".into()),
                cwd: None,
            },
        ];
        shows_on_small_screens(
            "send target",
            || {
                vec![
                    Tr::new(
                        "(Enter: send, Esc/q: cancel)",
                        "(Enter: 送る, Esc/q: やめる)",
                    )
                    .get()
                    .into(),
                    "codex\"レビュー係\"(w1-3)".into(),
                ]
            },
            |f| {
                draw_send_target(f, &agents, 0);
            },
        );
    }

    /// The menus drawn by `ui` (sort, drop) show every label and key on a
    /// narrow screen, in English and Japanese.
    #[test]
    fn the_sort_and_drop_menus_show_their_labels_on_a_narrow_screen() {
        use crate::i18n::{use_lang, Lang};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::write(root.join("a.txt"), "a").unwrap();
        std::fs::write(root.join("b.txt"), "b").unwrap();
        let mut app =
            App::with_dir(ratatui_image::picker::Picker::halfblocks(), root.clone()).unwrap();
        for lang in [Lang::En, Lang::Ja] {
            let _lang = use_lang(lang);
            for (w, h) in [(40, 12), (60, 15)] {
                let _ = app.apply(crate::command::Command::SortMenu);
                let rows = dialog_rows(w, h, |f| ui(f, &mut app));
                let text = squeezed(&rows);
                let want: String = tf!("Directories first: {}", "フォルダを先に: {}", "")
                    .split_whitespace()
                    .collect();
                assert!(
                    text.contains(&want),
                    "sort {lang:?} {w}x{h}\n{}",
                    rows.join("\n")
                );
                let _ = app.apply(crate::command::Command::Back);

                let paths = vec![root.join("a.txt"), root.join("b.txt")];
                let _ = app.apply(crate::command::Command::OfferDrop(paths));
                let rows = dialog_rows(w, h, |f| ui(f, &mut app));
                let text = squeezed(&rows);
                let want: String = Tr::new("h/l: choose the pane", "h/l: ペインを選ぶ")
                    .get()
                    .split_whitespace()
                    .collect();
                assert!(
                    text.contains(&want),
                    "drop {lang:?} {w}x{h}\n{}",
                    rows.join("\n")
                );
                let _ = app.apply(crate::command::Command::Back);
            }
        }
    }

    /// The copy menu (`t`) shows every key and label, and how to leave it,
    /// on a narrow screen, however long the name copied; in English and
    /// Japanese. The name is shown harmless.
    #[test]
    fn the_copy_menu_shows_its_keys_on_a_narrow_screen() {
        use crate::copy_names::{CopyAs, CANCEL};
        use crate::i18n::{use_lang, Lang};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        // Within 255 bytes (the limit of Linux; 3 bytes each), 120 cells wide.
        let long = format!("{}.txt", "長い名前".repeat(15));
        assert!(long.len() <= 255);
        std::fs::write(root.join(&long), "a").unwrap();
        std::fs::write(root.join(EVIL), "a").unwrap();
        let mut app =
            App::with_dir(ratatui_image::picker::Picker::halfblocks(), root.clone()).unwrap();
        for lang in [Lang::En, Lang::Ja] {
            let _lang = use_lang(lang);
            for (w, h) in [(40, 12), (60, 15), (120, 30)] {
                for name in [long.as_str(), EVIL] {
                    app.current_pane_mut().marked.clear();
                    app.current_pane_mut().marked.insert(root.join(name));
                    let _ = app.apply(crate::command::Command::CopyNames);
                    assert!(matches!(app.mode, Mode::CopyNames { .. }));
                    let rows = dialog_rows(w, h, |f| ui(f, &mut app));
                    if name == EVIL {
                        harmless(&rows);
                    }
                    let text = squeezed(&rows);
                    let wants = CopyAs::ALL
                        .iter()
                        .map(|how| format!("{}{}", how.key(), how.label().get()))
                        .chain([
                            format!("Esc{}", CANCEL.get()),
                            Tr::new("Esc: cancel", "Esc: やめる").get().to_string(),
                        ]);
                    for want in wants {
                        let want: String = want.split_whitespace().collect();
                        assert!(
                            text.contains(&want),
                            "{want} {lang:?} {w}x{h}\n{}",
                            rows.join("\n")
                        );
                    }
                    let _ = app.apply(crate::command::Command::Back);
                }
            }
        }
    }

    /// The command menu (`:`) lists kura's own commands with their key,
    /// also without commands of the config file.
    /// One name with a line break shows on one row, as one entry (no `…`).
    #[test]
    fn the_copy_menu_shows_one_name_with_a_line_break_as_one() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::write(root.join("x\ny.txt"), "a").unwrap();
        let mut app =
            App::with_dir(ratatui_image::picker::Picker::halfblocks(), root.clone()).unwrap();
        app.current_pane_mut().marked.insert(root.join("x\ny.txt"));
        let _ = app.apply(crate::command::Command::CopyNames);
        let rows = dialog_rows(100, 15, |f| ui(f, &mut app));
        let row = rows
            .iter()
            .find(|r| r.contains("n   Name"))
            .expect("the name row");
        assert!(row.contains("x?y.txt"), "{row}");
        assert!(!row.contains('…'), "{row}");
    }

    #[test]
    fn the_command_menu_lists_copy_names_with_its_key() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().into(),
        )
        .unwrap();
        let _ = app.apply(crate::command::Command::CommandMenu);
        let rows = dialog_rows(100, 15, |f| ui(f, &mut app));
        let text = squeezed(&rows);
        assert!(text.contains("Copynames/pathst"), "{}", rows.join("\n"));
        // Where to add commands of one's own, while there are none.
        let hint = "[[commands]]inconfig.toml";
        assert!(text.contains(hint), "{}", rows.join("\n"));
        let _ = app.apply(crate::command::Command::Back);
        app.externals = vec![crate::external::tests::external(
            "One",
            "true",
            crate::external::RunMode::Terminal,
        )];
        let _ = app.apply(crate::command::Command::CommandMenu);
        let rows = dialog_rows(100, 15, |f| ui(f, &mut app));
        assert!(!squeezed(&rows).contains(hint), "{}", rows.join("\n"));
    }

    #[test]
    fn ask_edit_shows_a_short_message_whole() {
        let (_tmp, app) = ask_app();
        let a = ask(&app, "Write the agenda");
        let rows = dialog_rows(40, 12, |f| draw_ask_edit(f, &a, &app));
        let text = squeezed(&rows);
        assert!(
            text.contains("\u{201c}Writetheagenda\u{201d}"),
            "{}",
            rows.join("\n")
        );
        assert!(!text.contains('…'), "{}", rows.join("\n"));
    }

    #[test]
    fn fit_dialog_keeps_the_old_size_on_a_wide_screen() {
        let area = Rect::new(0, 0, 160, 48);
        let paras = [
            Para::new("A question", Style::default(), 1),
            Para::blank(),
            Para::new("y: yes   other keys: no", Style::default(), Para::KEEP),
        ];
        let (popup, lines) = fit_dialog(area, 70, 40, &paras);
        assert_eq!(popup, centered_rect(70, 40, area));
        assert_eq!(lines.len(), 3);
    }

    #[test]
    fn fit_dialog_cuts_by_level_and_never_the_kept_rows() {
        let area = Rect::new(0, 0, 30, 7); // 5 rows inside
        let paras = [
            Para::new("head", Style::default(), 1),
            Para::blank(),
            Para::new("word ".repeat(40), Style::default(), 2),
            Para::blank(),
            Para::new("keys one", Style::default(), Para::KEEP),
            Para::new("keys two", Style::default(), Para::KEEP),
        ];
        let (popup, lines) = fit_dialog(area, 70, 40, &paras);
        assert!(popup.height <= area.height && popup.width <= area.width);
        let text: Vec<String> = lines.iter().map(ToString::to_string).collect();
        // Blank rows go first, then the level-2 text; level 1 stays.
        assert_eq!(text.len(), 5, "{text:?}");
        assert_eq!(text[0], "head");
        assert!(
            text[1].starts_with("word") && text[2].ends_with('…'),
            "{text:?}"
        );
        assert_eq!(&text[3..], ["keys one", "keys two"]);
        // Even when the kept rows alone overflow, they are not cut by us.
        let tiny = Rect::new(0, 0, 30, 3);
        let (_, lines) = fit_dialog(tiny, 70, 40, &paras);
        let text: Vec<String> = lines.iter().map(ToString::to_string).collect();
        assert_eq!(text, ["keys one", "keys two"]);
    }

    fn help_row(keys: &str, action: &'static str, description: &str) -> crate::keymap::HelpRow {
        crate::keymap::HelpRow {
            keys: keys.into(),
            action,
            description: description.into(),
        }
    }

    /// The text of key help items, one string per line.
    fn help_text(items: Vec<ListItem<'static>>, avail: u16) -> Vec<String> {
        let height = items
            .iter()
            .map(ratatui::widgets::ListItem::height)
            .sum::<usize>() as u16;
        let mut term = Terminal::new(TestBackend::new(avail, height)).unwrap();
        term.draw(|f| f.render_widget(List::new(items), f.area()))
            .unwrap();
        let buf = term.backend().buffer();
        (0..height)
            .map(|y| {
                let mut out = String::new();
                let mut x = 0;
                while x < avail {
                    let s = buf[(x, y)].symbol();
                    out.push_str(s);
                    x += UnicodeWidthStr::width(s).max(1) as u16;
                }
                out.trim_end().to_string()
            })
            .collect()
    }

    #[test]
    fn wrap_to_width_breaks_at_spaces_and_between_wide_characters() {
        assert_eq!(
            wrap_to_width("Open the other pane's folder here", 16),
            ["Open the other", "pane's folder", "here"]
        );
        // By display width; an ASCII word is kept whole.
        assert_eq!(
            wrap_to_width("Markdown: 整形表示／元のテキスト", 14),
            ["Markdown: 整形", "表示／元のテキ", "スト"]
        );
        assert_eq!(
            wrap_to_width("@path をエージェント", 8),
            ["@path を", "エージェ", "ント"]
        );
        // A word wider than a line is cut.
        assert_eq!(wrap_to_width("abcdefgh", 3), ["abc", "def", "gh"]);
        assert_eq!(wrap_to_width("", 10), [""]);
        assert_eq!(wrap_to_width("短い", 10), ["短い"]);
    }

    #[test]
    fn help_layout_drops_the_action_names_before_the_description() {
        // Keys 3 wide, action 9, description 30 (in English or Japanese).
        for description in [
            "Open it in the other pane now.",
            "反対のペインでフォルダを開く。",
        ] {
            let rows = [
                help_row("a b", "move_down", description),
                help_row("1-9", "", "Repeat"),
            ];
            // 3 + 2 + 9 + 2 + 30
            assert_eq!(help_layout(&rows, 46), HelpLayout::Full);
            assert_eq!(help_layout(&rows, 45), HelpLayout::FullWrapped);
            assert_eq!(help_layout(&rows, 16 + 20), HelpLayout::FullWrapped);
            assert_eq!(help_layout(&rows, 35), HelpLayout::NoAction);
            assert_eq!(help_layout(&rows, 34), HelpLayout::Wrapped);
            assert_eq!(help_layout(&rows, 5 + 20), HelpLayout::Wrapped);
            assert_eq!(help_layout(&rows, 24), HelpLayout::Stacked);
        }
        assert_eq!(help_layout(&[], 10), HelpLayout::Full);
        // The commands' rows (`[[commands]]`) count as action names.
        let rows = [help_row("", crate::external::HELP_ACTION, "deploy")];
        assert_eq!(help_layout(&rows, 2 + 12 + 2 + 6), HelpLayout::Full);
        assert_eq!(help_layout(&rows, 2 + 12 + 2 + 5), HelpLayout::NoAction);
    }

    #[test]
    fn help_items_lay_the_columns_out() {
        let rows = [
            help_row("j Down", "move_down", "Move down"),
            help_row("<", "open_other_here", "Open the other pane's folder here"),
            help_row("1-9", "", "次のキーを繰り返す（5j）"),
        ];
        assert_eq!(
            help_text(help_items(&rows, 60), 60),
            [
                "j Down  move_down        Move down",
                "<       open_other_here  Open the other pane's folder here",
                "1-9                      次のキーを繰り返す（5j）",
            ]
        );
        assert_eq!(
            help_text(help_items(&rows, 45), 45),
            [
                "j Down  move_down        Move down",
                "<       open_other_here  Open the other",
                "                         pane's folder here",
                "1-9                      次のキーを繰り返す（",
                "                         5j）",
            ]
        );
        assert_eq!(
            help_text(help_items(&rows, 41), 41),
            [
                "j Down  Move down",
                "<       Open the other pane's folder here",
                "1-9     次のキーを繰り返す（5j）",
            ]
        );
        assert_eq!(
            help_text(help_items(&rows, 30), 30),
            [
                "j Down  Move down",
                "<       Open the other pane's",
                "        folder here",
                "1-9     次のキーを繰り返す（5j",
                "        ）",
            ]
        );
        assert_eq!(
            help_text(help_items(&rows, 20), 20),
            [
                "j Down",
                "  Move down",
                "<",
                "  Open the other",
                "  pane's folder here",
                "1-9",
                "  次のキーを繰り返す",
                "  （5j）",
            ]
        );
    }

    #[test]
    fn delete_dialog_shows_names_and_fits_small_terminal() {
        let items: Vec<PathBuf> = (0..25).map(|i| PathBuf::from(format!("/d/f{i}"))).collect();
        let screen = render(&items, DeleteKind::Permanent, 60, 10);
        assert!(screen.contains("Permanently delete 25 item(s)?"));
        assert!(screen.contains("f0"));
        assert!(screen.contains("more"));
        assert!(screen.contains("(y/N)"));

        let screen = render(&items[..2], DeleteKind::Normal, 80, 30);
        assert!(screen.contains("Move 2 item(s) to Trash?"));
        assert!(screen.contains("f1"));
        assert!(screen.contains("(y/N)"));
        assert!(!screen.contains("cannot be undone"));
    }

    #[test]
    fn pane_title_shows_active_filters() {
        let tmp = tempfile::tempdir().unwrap();
        let mut pane = Pane::new(tmp.path().to_path_buf()).unwrap();
        let title = |pane: &Pane| {
            let mut term = Terminal::new(TestBackend::new(200, 3)).unwrap();
            term.draw(|f| {
                draw_pane(
                    f,
                    f.area(),
                    pane,
                    true,
                    SystemTime::now(),
                    &[],
                    PaneExtras::default(),
                );
            })
            .unwrap();
            let buf = term.backend().buffer();
            (0..200).map(|x| buf[(x, 0)].symbol()).collect::<String>()
        };
        assert!(!title(&pane).contains("[no hidden]"));
        assert!(!title(&pane).contains("[all shown]"));
        // `.` once shows the names of `[startup] hide` too (#214).
        pane.toggle_hidden().unwrap();
        assert!(title(&pane).contains("[all shown]"));
        pane.toggle_hidden().unwrap();
        assert!(title(&pane).contains("[no hidden]"));
        assert!(!title(&pane).contains("[all shown]"));
        // Without names to hide, nothing more is shown.
        pane.set_hide(Vec::new()).unwrap();
        pane.hiding = crate::app::Hiding::Nothing;
        assert!(!title(&pane).contains("[all shown]"));
        pane.set_hide(crate::app::hide_patterns(crate::app::DEFAULT_HIDE))
            .unwrap();
        pane.hiding = crate::app::Hiding::All;
        // The ignore filter is shown only when it is in effect (in a repo).
        pane.hide_ignored = true;
        assert_eq!(
            title(&pane).contains("[no ignored]"),
            pane.ignore_filter_active()
        );
        assert!(!title(&pane).contains("[mask"));
        pane.set_mask(crate::pattern::Pattern::parse("*.rs;*.md"))
            .unwrap();
        assert!(
            title(&pane).contains("[mask: *.rs;*.md]"),
            "{}",
            title(&pane)
        );
    }

    #[test]
    fn pane_title_says_inside_an_archive_and_read_only() {
        use crate::vfs::{Fs, LocalFs, Location};
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.zip");
        let bytes = crate::archive::fixtures::zip_bytes(&[(b"d/f", 0, b"x")]);
        std::fs::write(&path, bytes).unwrap();
        let base: std::sync::Arc<dyn Fs> = std::sync::Arc::new(LocalFs);
        let never = || false;
        let tree =
            crate::archive_fs::read_tree(&base, &path, crate::archive::Kind::Zip, None, &never)
                .unwrap()
                .unwrap();
        let fs = crate::archive_fs::ArchiveFs::new(base, path.clone(), std::sync::Arc::new(tree));
        let location = Location::Archive {
            outer: Box::new(Location::Local(path.clone())),
            path: path.join("d"),
        };
        let pane = Pane::with_fs(std::sync::Arc::new(fs), location).unwrap();
        let mut term = Terminal::new(TestBackend::new(200, 3)).unwrap();
        term.draw(|f| {
            draw_pane(
                f,
                f.area(),
                &pane,
                true,
                SystemTime::now(),
                &[],
                PaneExtras::default(),
            );
        })
        .unwrap();
        let buf = term.backend().buffer();
        let title: String = (0..200).map(|x| buf[(x, 0)].symbol()).collect();
        let want = format!(" {} [zip, read-only] ", path.join("d").display());
        assert!(title.contains(&want), "{title}");
    }

    /// A pane listing a directory, a file and a file with a wide name, with
    /// fixed sizes and times, and the columns on.
    fn columns_pane() -> (tempfile::TempDir, Pane, SystemTime) {
        use crate::vfs::{Entry, FileKind, Metadata};
        let tmp = tempfile::tempdir().unwrap();
        let mut pane = Pane::new(tmp.path().to_path_buf()).unwrap();
        pane.git = None;
        // 2025-03-14 12:00 UTC: not this year in any time zone.
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_hours(483_876);
        let meta = |kind, len| Metadata {
            kind,
            len,
            modified: Some(t),
            created: None,
            mode: Some(0o644),
        };
        let dir = tmp.path();
        pane.items = vec![
            Entry::new(dir.join("sub"), Some(meta(FileKind::Dir, 96)), true),
            Entry::new(
                dir.join("notes.txt"),
                Some(meta(FileKind::File, 4300)),
                false,
            ),
            Entry::new(
                dir.join("日本語のとても長いファイル名.md"),
                Some(meta(FileKind::File, 13 << 20)),
                false,
            ),
            Entry::new(dir.join("unreadable"), None, false),
        ];
        pane.show_columns = true;
        (tmp, pane, t)
    }

    /// The rows of the pane drawn `w` cells wide, as cell symbols.
    fn pane_cells(pane: &Pane, w: u16) -> Vec<Vec<String>> {
        let h = pane.items.len() as u16 + 2;
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| {
            draw_pane(
                f,
                f.area(),
                pane,
                true,
                SystemTime::now(),
                &[],
                PaneExtras::default(),
            );
        })
        .unwrap();
        let buf = term.backend().buffer();
        (1..h - 1)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect()
    }

    /// The rows of the pane drawn `w` cells wide with line numbers
    /// `numbers` and the cursor on `cursor`.
    fn numbered_cells(
        pane: &mut Pane,
        w: u16,
        numbers: LineNumbers,
        cursor: usize,
    ) -> Vec<Vec<String>> {
        pane.selected = cursor;
        let h = pane.items.len() as u16 + 2;
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let extras = PaneExtras {
            numbers,
            ..PaneExtras::default()
        };
        term.draw(|f| {
            draw_pane(f, f.area(), pane, true, SystemTime::now(), &[], extras);
        })
        .unwrap();
        let buf = term.backend().buffer();
        (1..h - 1)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect()
    }

    #[test]
    fn line_numbers_come_first_and_keep_the_columns_in_line() {
        let (_tmp, mut pane, _) = columns_pane();
        let w = 50;
        let plain = numbered_cells(&mut pane, w, LineNumbers::Off, 2);
        let rel = numbered_cells(&mut pane, w, LineNumbers::Relative, 2);
        let abs = numbered_cells(&mut pane, w, LineNumbers::Absolute, 2);
        // Off: as before, the row starts with the cursor mark or blanks.
        assert_eq!(text(&plain[2][1..4]), ">> ");
        assert_eq!(text(&plain[0][1..4]), "   ");
        // Two digits and a space before `>> `: the cursor row its own
        // number, the others how far they are.
        let starts: Vec<String> = rel.iter().map(|r| text(&r[1..7])).collect();
        assert_eq!(starts, [" 2    ", " 1    ", " 3 >> ", " 1    "]);
        let starts: Vec<String> = abs.iter().map(|r| text(&r[1..7])).collect();
        assert_eq!(starts, [" 1    ", " 2    ", " 3 >> ", " 4    "]);
        // The columns stay where they were, on every row; the name is the
        // one that gives up the room.
        for rows in [&rel, &abs] {
            for (i, row) in rows.iter().enumerate() {
                // The size and the date, with the space before each.
                let columns = w as usize - 1 - (1 + columns::SIZE_WIDTH + 1 + columns::DATE_WIDTH);
                assert_eq!(tail(row, columns), tail(&plain[i], columns), "{i}");
                assert!(text(row).contains(['*', ' ']));
            }
            assert!(text(&rows[1]).contains("notes.txt"));
            assert!(text(&rows[2]).contains('…'), "{}", text(&rows[2]));
        }
    }

    #[test]
    fn line_numbers_are_left_out_of_a_very_narrow_pane() {
        let (_tmp, mut pane, _) = columns_pane();
        pane.show_columns = false;
        // Borders 2, `>> ` 3, marker 2, numbers 3: the name needs 8 more.
        let enough = 2 + 3 + 2 + 3 + line_numbers::NAME_ROOM as u16;
        let rows = numbered_cells(&mut pane, enough, LineNumbers::Relative, 0);
        assert_eq!(text(&rows[0][1..4]), " 1 ", "{rows:?}");
        let rows = numbered_cells(&mut pane, enough - 1, LineNumbers::Relative, 0);
        assert_eq!(text(&rows[0][1..4]), ">> ", "{rows:?}");
        assert_eq!(text(&rows[1][1..4]), "   ", "{rows:?}");
    }

    /// An app listing `n` files (`f00`, `f01`, ...) with the config file
    /// `config` in use.
    fn numbered_app(n: usize, config: &str) -> (tempfile::TempDir, App) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("work");
        std::fs::create_dir(&dir).unwrap();
        for i in 0..n {
            std::fs::write(dir.join(format!("f{i:02}")), "").unwrap();
        }
        let file = tmp.path().join("config.toml");
        std::fs::write(&file, config).unwrap();
        let (config, errors) = crate::config::read_file(&file, true);
        assert!(errors.is_empty(), "{errors:?}");
        let mut app = App::with_dir(ratatui_image::picker::Picker::halfblocks(), dir).unwrap();
        app.config_file.settings = config.settings;
        (tmp, app)
    }

    /// The number at the left of each row of the left pane (rows 2.. of
    /// the screen), `None` where there is none.
    fn left_numbers(rows: &[String]) -> Vec<Option<usize>> {
        rows[2..rows.len() - 2]
            .iter()
            .map(|r| {
                let digits: String = r
                    .chars()
                    .skip(1)
                    .skip_while(|c| *c == ' ')
                    .take_while(char::is_ascii_digit)
                    .collect();
                digits.parse().ok()
            })
            .collect()
    }

    #[test]
    fn the_file_list_numbers_rows_relative_to_the_cursor_by_default() {
        let (_tmp, mut app) = numbered_app(5, "");
        app.left.selected = 2;
        // Header, border, 5 rows, border, status line.
        let rows = full_screen(&mut app, 60, 9);
        assert_eq!(
            left_numbers(&rows),
            [Some(2), Some(1), Some(3), Some(1), Some(2)],
            "{rows:#?}"
        );
        let (_tmp, mut app) = numbered_app(5, "[general]\nline_numbers = \"off\"\n");
        app.left.selected = 2;
        let rows = full_screen(&mut app, 60, 9);
        assert_eq!(left_numbers(&rows), [None; 5], "{rows:#?}");
    }

    #[test]
    fn a_shown_number_with_j_or_k_goes_to_its_row() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let modes = [
            ("", false),
            ("[general]\nline_numbers = \"relative\"\n", false),
            ("", true),
        ];
        for (config, visual) in modes {
            // Longer than the screen, with the cursor scrolled down.
            let (_tmp, mut app) = numbered_app(40, config);
            let cursor = 23;
            app.left.selected = cursor;
            // In Visual mode (`V`) a count works too.
            if visual {
                app.mode = Mode::Visual {
                    anchor: app.left.items[cursor].path().to_path_buf(),
                };
            }
            // Header, border, 12 rows, border, status line.
            let rows = full_screen(&mut app, 60, 16);
            let first = app.screen.left.unwrap().offset;
            assert_eq!(first, cursor - 11, "scrolled only to show the cursor");
            let numbers = left_numbers(&rows);
            assert_eq!(numbers.len(), 12);
            for (i, n) in numbers.into_iter().enumerate() {
                let row = first + i;
                let n = n.unwrap_or_else(|| panic!("no number on row {row}: {rows:#?}"));
                // Each row is the file it says it is.
                let name = format!("f{row:02}");
                assert!(rows[2 + i].contains(&name), "{name}: {}", rows[2 + i]);
                if row == cursor {
                    assert_eq!(n, cursor + 1);
                    continue;
                }
                let key = if row > cursor { 'j' } else { 'k' };
                let mut keys = crate::input::KeyState::default();
                let typed: Vec<char> = n.to_string().chars().chain([key]).collect();
                let mut cmd = None;
                for c in typed {
                    cmd = keys.translate(
                        &app.mode,
                        KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
                    );
                }
                let _ = app.apply(cmd.expect("a move"));
                assert_eq!(app.left.selected, row, "{n}{key} from {cursor}");
                app.left.selected = cursor;
            }
        }
    }

    #[test]
    fn the_number_column_keeps_its_width_as_the_cursor_moves() {
        // 150 entries: the cursor crosses 99 / 100 and the list scrolls.
        let (_tmp, mut app) = numbered_app(150, "");
        let mut starts = Vec::new();
        for cursor in [0, 8, 9, 50, 98, 99, 100, 149] {
            app.left.selected = cursor;
            let rows = full_screen(&mut app, 60, 16);
            let first = app.screen.left.unwrap().offset;
            // Where the cursor row's `>>` starts, in characters.
            let row = &rows[2 + cursor - first];
            let start = row.find(">>").unwrap_or_else(|| panic!("{rows:#?}"));
            starts.push(row[..start].chars().count());
            // Each name starts in the same place on every row.
            let names: Vec<usize> = rows[2..14]
                .iter()
                .map(|r| r.find('f').map(|i| r[..i].chars().count()).unwrap())
                .collect();
            assert!(names.iter().all(|&n| n == names[0]), "{cursor}: {rows:#?}");
        }
        // Three digits and a space after the border, at every cursor.
        assert!(starts.iter().all(|&s| s == 1 + 4), "{starts:?}");
    }

    #[test]
    fn absolute_numbers_are_the_rows_from_one() {
        let (_tmp, mut app) = numbered_app(40, "[general]\nline_numbers = \"absolute\"\n");
        app.left.selected = 23;
        let rows = full_screen(&mut app, 60, 16);
        let first = app.screen.left.unwrap().offset;
        let want: Vec<Option<usize>> = (first + 1..=first + 12).map(Some).collect();
        assert_eq!(left_numbers(&rows), want, "{rows:#?}");
    }

    #[test]
    fn a_click_on_the_number_or_the_name_picks_the_row_shown_there() {
        use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
        let (_tmp, mut app) = numbered_app(40, "");
        app.left.selected = 23;
        let rows = full_screen(&mut app, 60, 16);
        let first = app.screen.left.unwrap().offset;
        let y = 6u16;
        let row = first + usize::from(y) - 2;
        assert!(rows[usize::from(y)].contains(&format!("f{row:02}")));
        for x in [1u16, 2, 3, 12, 20] {
            let ev = MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            };
            let action = crate::mouse::MouseState::default()
                .translate(
                    &app.screen,
                    &app.mode,
                    app.pane_ratio,
                    false,
                    ev,
                    std::time::Instant::now(),
                )
                .unwrap();
            assert_eq!(
                action.commands,
                [crate::command::Command::ClickPane {
                    pane: PaneType::Left,
                    row: Some(row),
                }],
                "{x}"
            );
        }
    }

    /// A row as text: the cell after a wide character is skipped.
    fn text(row: &[String]) -> String {
        let mut out = String::new();
        let mut skip = false;
        for cell in row {
            if !std::mem::take(&mut skip) {
                out.push_str(cell);
                skip = UnicodeWidthStr::width(cell.as_str()) == 2;
            }
        }
        out
    }

    /// The cells `from..` up to the right border, joined.
    fn tail(row: &[String], from: usize) -> String {
        row[from..row.len() - 1].concat()
    }

    #[test]
    fn columns_show_size_and_date_aligned_on_the_right() {
        let (_tmp, pane, t) = columns_pane();
        let this_year = columns::local_time(SystemTime::now()).unwrap().year;
        let date = columns::format_date(columns::local_time(t).unwrap(), this_year);
        let date = format!("{date:>11}");
        let w = 60;
        let rows = pane_cells(&pane, w);
        // Size (5) and date (11) end at the right border, each after a space.
        let size_x = w as usize - 1 - 11 - 1 - 5;
        let tails: Vec<String> = rows.iter().map(|r| tail(r, size_x - 1)).collect();
        assert_eq!(tails[0], format!("     - {date}"));
        assert_eq!(tails[1], format!("  4.2K {date}"));
        // The wide name does not push the columns out of line.
        assert_eq!(tails[2], format!("   13M {date}"));
        assert_eq!(tails[3], "     -           -");
        assert!(text(&rows[2]).contains("日本語のとても長いファイル名.md"));
        // A pane on an ssh host shows the values read with the listing.
        let mut remote = pane;
        remote.location = crate::vfs::Location::Remote {
            host: "h".into(),
            path: "/r".into(),
        };
        assert_eq!(pane_cells(&remote, w)[1..], rows[1..]);
    }

    #[test]
    fn a_folder_added_up_shows_its_total_until_it_changes() {
        let (_tmp, mut pane, t) = columns_pane();
        let sub = pane.items[0].path().to_path_buf();
        let mut sizes = crate::dir_size::Sizes::default();
        let total = crate::dir_size::Total {
            bytes: 5 << 20,
            ..Default::default()
        };
        sizes.keep(
            &pane.location.with_path(sub.clone()),
            crate::dir_size::Sized {
                total,
                stamp: Some(t),
            },
        );
        let w = 60u16;
        let size_x = w as usize - 1 - 11 - 1 - 5;
        let draw = |pane: &Pane, free: Option<u64>| {
            let h = pane.items.len() as u16 + 2;
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            let extras = PaneExtras {
                sizes: Some(&sizes),
                free,
                ..PaneExtras::default()
            };
            term.draw(|f| {
                draw_pane(f, f.area(), pane, true, SystemTime::now(), &[], extras);
            })
            .unwrap();
            let buf = term.backend().buffer();
            (0..h)
                .map(|y| (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect())
                .collect::<Vec<Vec<String>>>()
        };
        let rows = draw(&pane, None);
        assert_eq!(rows[1][size_x - 1..size_x + 5].concat(), "  5.0M");
        // The free space of the disk, in the bottom border.
        let rows = draw(&pane, Some(120 << 30));
        let bottom = rows.last().unwrap().concat();
        assert!(bottom.contains(" 120G free "), "{bottom}");
        // Changed since (another modified time): not shown.
        let later = t + std::time::Duration::from_secs(60);
        let meta = pane.items[0].meta.clone().map(|mut m| {
            m.modified = Some(later);
            m
        });
        pane.items[0] = crate::vfs::Entry::new(sub, meta, true);
        let rows = draw(&pane, None);
        assert_eq!(rows[1][size_x - 1..size_x + 5].concat(), "     -");
    }

    #[test]
    fn the_status_line_gives_sizes_room_only_when_it_has_it() {
        let sum = crate::dir_size::MarkedSum {
            count: 3,
            bytes: 3 << 20,
            uncounted: 1,
        };
        let wide = status_info(Some("main"), 3, Some(&sum), Some("4.2K"), "5/20", 80);
        assert_eq!(
            wide,
            "git:main  3 selected 3.0M (1 folder(s) not counted)  5/20"
        );
        let mid = status_info(Some("main"), 3, Some(&sum), Some("4.2K"), "5/20", 32);
        assert_eq!(mid, "git:main  3 selected 3.0M+  5/20");
        let narrow = status_info(Some("main"), 3, Some(&sum), Some("4.2K"), "5/20", 10);
        assert_eq!(narrow, "git:main  3 selected  5/20");
        // Without marks: the size under the cursor.
        assert_eq!(
            status_info(None, 0, None, Some("4.2K"), "5/20", 40),
            "4.2K  5/20"
        );
        assert_eq!(status_info(None, 0, None, Some("4.2K"), "5/20", 5), "5/20");
        assert_eq!(status_info(None, 0, None, None, "5/20", 40), "5/20");
    }

    #[test]
    fn columns_are_dropped_date_first_when_the_pane_is_narrow() {
        let (_tmp, mut pane, t) = columns_pane();
        let this_year = columns::local_time(SystemTime::now()).unwrap().year;
        let date = columns::format_date(columns::local_time(t).unwrap(), this_year);
        // Fixed cells: borders 2, `>> ` 3, marker 2.
        let fixed = 7;
        let size_only = (fixed + columns::NAME_MIN + 1 + columns::SIZE_WIDTH) as u16;
        let both = size_only + 1 + columns::DATE_WIDTH as u16;

        let rows = pane_cells(&pane, both);
        assert!(
            tail(&rows[1], 0).ends_with(&format!(" 4.2K  {date}")),
            "{rows:?}"
        );

        let rows = pane_cells(&pane, both - 1);
        assert!(tail(&rows[1], 0).ends_with(" 4.2K"), "{rows:?}");
        let x = both as usize - 1 - 1 - 5 - 1;
        assert_eq!(tail(&rows[2], x), "   13M");
        // The wide name is cut to the name width, with `…`.
        let line = text(&rows[2]);
        assert!(line.contains('…'), "{line}");
        assert!(!line.contains("ファイル名"), "{line}");

        let rows = pane_cells(&pane, size_only - 1);
        assert!(!tail(&rows[1], 0).contains("4.2K"));
        assert!(tail(&rows[1], 0).contains("notes.txt"));

        // The sort order in the top border stays apart from the columns.
        pane.sort = Some(crate::fs_utils::SortBy::Extension);
        pane.reverse = true;
        for w in [size_only - 1, size_only, both] {
            let mut term = Terminal::new(TestBackend::new(w, 6)).unwrap();
            term.draw(|f| {
                draw_pane(
                    f,
                    f.area(),
                    &pane,
                    true,
                    SystemTime::now(),
                    &[],
                    PaneExtras::default(),
                );
            })
            .unwrap();
            let buf = term.backend().buffer();
            let row = |y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>();
            let indicator = crate::fs_utils::sort_indicator(pane.sort, true);
            assert!(row(0).contains(&indicator), "{}", row(0));
            assert!(row(1).ends_with('│'), "{}", row(1));
        }
        pane.sort = None;
        pane.reverse = false;

        // Off: just the names, as before.
        pane.show_columns = false;
        let rows = pane_cells(&pane, 80);
        assert!(!rows[1].concat().contains("4.2K"));
    }

    /// A pane of long names: Japanese, a folder, and names whose
    /// graphemes are more than one character (#225).
    fn long_names_pane() -> (tempfile::TempDir, Pane, SystemTime) {
        use crate::vfs::{Entry, FileKind, Metadata};
        let (tmp, mut pane, t) = columns_pane();
        let meta = |kind| Metadata {
            kind,
            len: 4300,
            modified: Some(t),
            created: None,
            mode: Some(0o644),
        };
        let dir = tmp.path();
        let file = |name: &str| Entry::new(dir.join(name), Some(meta(FileKind::File)), false);
        pane.items = vec![
            file("2026年度_営業報告書_最終版_修正.xlsx"),
            Entry::new(
                dir.join("a_very_long_folder_name.with_a_dot"),
                Some(meta(FileKind::Dir)),
                true,
            ),
            file(&format!("{}.txt", "e\u{301}".repeat(30))),
            file(&format!("{}.png", "\u{2764}\u{fe0f}".repeat(20))),
            file(&format!(
                "{}.gif",
                "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}".repeat(20)
            )),
        ];
        (tmp, pane, t)
    }

    #[test]
    fn long_names_keep_the_extension_with_or_without_the_columns() {
        let (_tmp, mut pane, t) = long_names_pane();
        let this_year = columns::local_time(SystemTime::now()).unwrap().year;
        let date = columns::format_date(columns::local_time(t).unwrap(), this_year);
        let date = format!("{date:>11}");
        let w = 50;
        let rows = pane_cells(&pane, w);
        let size_x = w as usize - 1 - 11 - 1 - 5;
        // Every row, whatever its graphemes, keeps the columns in line.
        for (i, row) in rows.iter().enumerate() {
            let want = if i == 1 { "     -" } else { "  4.2K" };
            assert_eq!(tail(row, size_x - 1), format!("{want} {date}"), "{i}");
        }
        let name = text(&rows[0][..size_x - 1]);
        assert!(name.contains('…'), "{name}");
        assert!(name.trim_end().ends_with("修正.xlsx"), "{name}");
        // A folder has no extension: a third of the room for its end,
        // not the whole `.with_a_dot` a file would keep.
        let name = text(&rows[1][..size_x - 1]);
        assert!(name.trim_end().ends_with("…th_a_dot"), "{name}");
        for (i, ext) in [(2, ".txt"), (3, ".png"), (4, ".gif")] {
            let name = rows[i][..size_x - 1].concat();
            assert!(name.trim_end().ends_with(ext), "{name}");
        }

        // Without the columns: the same rule over the whole row, and the
        // row still ends at the border.
        pane.show_columns = false;
        let w = 30;
        let rows = pane_cells(&pane, w);
        let name = text(&rows[0]);
        assert!(name.contains('…'), "{name}");
        assert!(
            name.trim_end_matches(['│', ' ']).ends_with("修正.xlsx"),
            "{name}"
        );
        for (i, ext) in [(2, ".txt"), (3, ".png"), (4, ".gif")] {
            let row = rows[i].concat();
            assert!(row.trim_end_matches(['│', ' ']).ends_with(ext), "{row}");
            assert_eq!(rows[i].last().map(String::as_str), Some("│"), "{row}");
        }
    }

    #[test]
    fn pane_title_shows_the_sort_order_and_direction() {
        let tmp = tempfile::tempdir().unwrap();
        let mut pane = Pane::new(tmp.path().to_path_buf()).unwrap();
        let title = |pane: &Pane| {
            let mut term = Terminal::new(TestBackend::new(200, 3)).unwrap();
            term.draw(|f| {
                draw_pane(
                    f,
                    f.area(),
                    pane,
                    true,
                    SystemTime::now(),
                    &[],
                    PaneExtras::default(),
                );
            })
            .unwrap();
            let buf = term.backend().buffer();
            (0..200).map(|x| buf[(x, 0)].symbol()).collect::<String>()
        };
        assert!(title(&pane).contains(" name ↑ ┐"));
        pane.reverse = true;
        assert!(title(&pane).contains(" name ↓ ┐"));
        pane.sort = Some(crate::fs_utils::SortBy::Modified);
        assert!(title(&pane).contains(" mtime ↓ ┐"));
        pane.sort = Some(crate::fs_utils::SortBy::Size);
        assert!(title(&pane).contains(" size ↑ ┐"));

        // A path longer than the pane does not hide it.
        let mut term = Terminal::new(TestBackend::new(20, 3)).unwrap();
        term.draw(|f| {
            draw_pane(
                f,
                f.area(),
                &pane,
                true,
                SystemTime::now(),
                &[],
                PaneExtras::default(),
            );
        })
        .unwrap();
        let buf = term.backend().buffer();
        let narrow = (0..20).map(|x| buf[(x, 0)].symbol()).collect::<String>();
        assert!(narrow.ends_with(" size ↑ ┐"), "{narrow}");
    }

    #[test]
    fn pane_title_shows_the_home_directory_as_tilde() {
        // The home as given (on macOS `/var/...`, a symlink to
        // `/private/var/...`) while the pane is at the canonical path.
        let home = tempfile::tempdir().unwrap();
        let real = home.path().canonicalize().unwrap();
        let dir = real.join("storehouse");
        std::fs::create_dir(&dir).unwrap();
        let homes = crate::home::home_dirs(Some(home.path().as_os_str()));
        let title = |pane: &Pane| {
            let mut term = Terminal::new(TestBackend::new(200, 3)).unwrap();
            term.draw(|f| {
                draw_pane(
                    f,
                    f.area(),
                    pane,
                    true,
                    SystemTime::now(),
                    &homes,
                    PaneExtras::default(),
                );
            })
            .unwrap();
            let buf = term.backend().buffer();
            (0..200).map(|x| buf[(x, 0)].symbol()).collect::<String>()
        };
        let mut pane = Pane::new(dir).unwrap();
        assert!(title(&pane).contains(" ~/storehouse "));
        assert!(!title(&pane).contains(&*real.to_string_lossy()));
        // The pane itself keeps the absolute path.
        assert!(pane.current_dir().is_absolute());
        pane.change_dir(real.clone()).unwrap();
        assert!(title(&pane).contains(" ~ "));
    }

    /// Every row of the screen.
    fn full_screen(app: &mut App, w: u16, h: u16) -> Vec<String> {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| ui(f, app)).unwrap();
        let buf = term.backend().buffer();
        (0..h)
            .map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect()
    }

    #[test]
    fn drawing_the_agent_changes_reads_the_disk_only_until_told_it_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().to_path_buf(),
        )
        .unwrap();
        let f = tmp.path().join("made.txt");
        std::fs::write(&f, "x").unwrap();
        app.mode = Mode::Changes {
            items: vec![f.clone()],
            selected: 0,
        };
        let deleted = |app: &mut App| full_screen(app, 100, 10).join("\n").contains("(deleted)");
        assert!(!deleted(&mut app));
        // Gone, but the screen is not re-read on every frame.
        std::fs::remove_file(&f).unwrap();
        assert!(!deleted(&mut app));
        // The watcher tells...
        app.handle_fs_event(&crate::watch::FsEvent::Changed(vec![f.clone()]));
        assert!(deleted(&mut app));
        // ...or `R`.
        std::fs::write(&f, "x").unwrap();
        assert!(deleted(&mut app));
        let _ = app.apply(crate::command::Command::Refresh);
        assert!(!deleted(&mut app));
    }

    #[test]
    fn changes_footer_says_send_inside_tmux() {
        let tmux = crate::ade::Ade::Tmux(crate::ade::TmuxEnv {
            socket: "/s/tmux".into(),
            pane_id: "%1".into(),
            send_confirm_always: false,
        });
        let km = crate::keymap::Keymap::default();
        assert!(changes_footer(&tmux, false, &km).contains("Y: send @path"));
    }

    #[test]
    fn changes_footer_says_send_only_inside_tui_herdr() {
        use crate::ade::{Ade, HerdrEnv};
        let herdr = Ade::Herdr(HerdrEnv {
            socket: "/s/herdr.sock".into(),
            pane_id: None,
            workspace_id: None,
            tab_id: None,
            send_confirm_always: false,
        });
        let km = crate::keymap::Keymap::default();
        assert!(changes_footer(&herdr, false, &km).contains("Y: send @path"));
        let core = Ade::HerdrCore {
            terminal_id: "t1".into(),
        };
        for ade in [Ade::None, core] {
            assert!(changes_footer(&ade, false, &km).contains("Y: copy @path"));
            // Claude Code connected with `/ide`.
            assert!(changes_footer(&ade, true, &km).contains("Y: send @path"));
        }
    }

    #[test]
    fn draw_records_the_file_list_height_for_page_keys() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().to_path_buf(),
        )
        .unwrap();
        assert_eq!(app.list_height, None);
        // Header, pane border, 4 entry rows, border, status line.
        full_screen(&mut app, 24, 8);
        assert_eq!(app.list_height, Some(4));
    }

    #[test]
    fn viewer_go_bottom_puts_the_last_wrapped_row_at_the_bottom() {
        let tmp = tempfile::tempdir().unwrap();
        let long = "あいうえおかきくけこ".repeat(6);
        std::fs::write(tmp.path().join("t.txt"), format!("{long}\nLAST\n")).unwrap();
        let mut app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().to_path_buf(),
        )
        .unwrap();
        let _ = app.apply(crate::command::Command::Open);
        let _ = app.apply(crate::command::Command::GoBottom);
        // Header, viewer border, 4 text rows, border, status line.
        let rows = full_screen(&mut app, 24, 8);
        assert!(rows[5].contains("LAST"), "{rows:#?}");
        assert!(!rows[4].contains("LAST"));
        let Mode::Viewer { offset, doc, .. } = &app.mode else {
            panic!("not in the viewer");
        };
        // The draw kept the offset it showed, for `k` to start from.
        assert_eq!(app.viewer_size, Some((22, 4)));
        assert_eq!(*offset, text_view::max_offset(doc, 22, 4));
        // A wider terminal has fewer rows: the offset follows it.
        let rows = full_screen(&mut app, 60, 8);
        assert!(rows[5].contains("LAST"), "{rows:#?}");
        let Mode::Viewer { offset, doc, .. } = &app.mode else {
            panic!("not in the viewer");
        };
        assert_eq!(*offset, text_view::max_offset(doc, 58, 4));
    }

    /// The viewer on a 24-column screen with the last row at the bottom,
    /// for the resize tests below.
    fn viewer_on_long_text(rows: usize) -> App {
        let tmp = tempfile::tempdir().unwrap();
        let long = "あいうえおかきくけこ".repeat(6);
        let text = format!("{}LAST\n", format!("{long}\n").repeat(rows));
        std::fs::write(tmp.path().join("t.txt"), text).unwrap();
        let mut app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().to_path_buf(),
        )
        .unwrap();
        let _ = app.apply(crate::command::Command::Open);
        app
    }

    #[test]
    fn viewer_stays_at_the_end_when_the_terminal_gets_narrower() {
        use crate::command::Command;
        // `G` on a wide screen, then narrower: more rows, still at the end.
        let mut app = viewer_on_long_text(3);
        full_screen(&mut app, 60, 8);
        let _ = app.apply(Command::GoBottom);
        assert!(full_screen(&mut app, 60, 8)[5].contains("LAST"));
        let rows = full_screen(&mut app, 24, 8);
        assert!(rows[5].contains("LAST"), "{rows:#?}");
        // And wider again.
        assert!(full_screen(&mut app, 60, 8)[5].contains("LAST"));

        // Reaching the end with `j` (or a page down) does the same.
        let mut app = viewer_on_long_text(3);
        full_screen(&mut app, 60, 8);
        let Mode::Viewer { doc, .. } = &app.mode else {
            panic!("not in the viewer");
        };
        let max = text_view::max_offset(doc, 58, 4);
        for _ in 0..max - 1 {
            let _ = app.apply(Command::MoveDown(1));
        }
        assert!(!full_screen(&mut app, 60, 8)[5].contains("LAST"));
        let _ = app.apply(Command::MoveDown(1));
        assert!(full_screen(&mut app, 60, 8)[5].contains("LAST"));
        let rows = full_screen(&mut app, 24, 8);
        assert!(rows[5].contains("LAST"), "{rows:#?}");
        let _ = app.apply(Command::PageUp(1));
        full_screen(&mut app, 60, 8);
        let _ = app.apply(Command::PageDown(1));
        assert!(full_screen(&mut app, 60, 8)[5].contains("LAST"));
        assert!(full_screen(&mut app, 24, 8)[5].contains("LAST"));

        // After `k` it no longer follows the end.
        let mut app = viewer_on_long_text(3);
        full_screen(&mut app, 60, 8);
        let _ = app.apply(Command::GoBottom);
        full_screen(&mut app, 60, 8);
        let _ = app.apply(Command::MoveUp(1));
        let shows_last = |rows: Vec<String>| rows.iter().any(|r| r.contains("LAST"));
        assert!(!shows_last(full_screen(&mut app, 60, 8)));
        let Mode::Viewer { offset, .. } = &app.mode else {
            panic!("not in the viewer");
        };
        let before = *offset;
        assert!(!shows_last(full_screen(&mut app, 24, 8)));
        let Mode::Viewer { offset, .. } = &app.mode else {
            panic!("not in the viewer");
        };
        assert_eq!(*offset, before);
    }

    /// The right half of the screen (the preview, with the left pane active).
    fn screen(app: &mut App, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| ui(f, app)).unwrap();
        let buf = term.backend().buffer();
        (0..h)
            .map(|y| (w / 2..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_zoxide_list_shows_what_was_typed() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().to_path_buf(),
        )
        .unwrap();
        app.zoxide.query = "dev ku".into();
        app.mode = Mode::Dirs {
            kind: crate::history::DirListKind::Zoxide,
            items: vec![crate::history::DirRow::new(crate::vfs::Location::Local(
                tmp.path().join("gone"),
            ))],
            selected: 0,
        };
        app.dir_checks
            .ask(&tmp.path().join("gone"), std::time::Instant::now());
        let mut term = Terminal::new(TestBackend::new(200, 12)).unwrap();
        term.draw(|f| ui(f, &mut app)).unwrap();
        let rows: Vec<String> = {
            let buf = term.backend().buffer();
            (0..12)
                .map(|y| (0..100).map(|x| buf[(x, y)].symbol()).collect())
                .collect()
        };
        let text = rows.join("\n");
        assert!(text.contains(" zoxide dev ku_ "), "{text}");
        assert!(text.contains("(gone)"), "{text}");
        assert!(text.contains("Esc: close"), "{text}");
        // Nothing left after narrowing down.
        app.mode = Mode::Dirs {
            kind: crate::history::DirListKind::Zoxide,
            items: vec![],
            selected: 0,
        };
        term.draw(|f| ui(f, &mut app)).unwrap();
        let buf = term.backend().buffer();
        let text: String = (0..12)
            .map(|y| (0..100).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("No matching folder"), "{text}");
    }

    #[test]
    fn the_folder_lists_keep_the_last_folder_of_long_paths() {
        use crate::history::{DirListKind, DirRow};
        use crate::i18n::{use_lang, Lang};
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().into(),
        )
        .unwrap();
        let deep = PathBuf::from("/x/dev/project/src/components/widgets");
        let items = vec![
            DirRow {
                location: crate::vfs::Location::Local(deep.join("alpha")),
            },
            DirRow {
                location: crate::vfs::Location::Local(deep.join("beta")),
            },
            DirRow {
                location: crate::vfs::Location::Local(deep.join("資料").join("会議")),
            },
        ];
        app.dir_checks.learn(
            &deep.join("資料").join("会議"),
            false,
            std::time::Instant::now(),
        );
        let inner = |r: &str| r.trim_end_matches('│').trim_end().to_string();
        for lang in [Lang::En, Lang::Ja] {
            let _lang = use_lang(lang);
            let gone = Tr::new(" (gone)", " (消えた)").get();
            for kind in [
                DirListKind::History,
                DirListKind::Bookmarks,
                DirListKind::Zoxide,
            ] {
                let rows = dialog_rows(30, 8, |f| {
                    draw_dirs(f, f.area(), &app, kind, &items, 0);
                });
                let text = rows.join("\n");
                assert!(inner(&rows[1]).ends_with("/alpha"), "{text}");
                assert!(inner(&rows[2]).ends_with("/beta"), "{text}");
                assert!(rows[1].contains("/…/"), "{text}");
                assert!(inner(&rows[3]).ends_with(&format!("/会議{gone}")), "{text}");
                // Too narrow for both: the name stays, `(gone)` goes.
                let rows = dialog_rows(16, 8, |f| {
                    draw_dirs(f, f.area(), &app, kind, &items, 0);
                });
                let text = rows.join("\n");
                assert!(inner(&rows[3]).ends_with("/会議"), "{text}");
                assert!(!rows[3].contains('('), "{text}");
                assert!(inner(&rows[1]).ends_with("/alpha"), "{text}");
            }
        }
    }

    #[test]
    fn pane_preview_draws_images_then_text_without_leftovers() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("a.png"), "").unwrap();
        std::fs::write(tmp.path().join("b.txt"), "hello text\n").unwrap();
        let mut app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().to_path_buf(),
        )
        .unwrap();
        app.toggle_text_preview();
        let s = screen(&mut app, 80, 12);
        assert!(s.contains(" a.png "));
        assert!(s.contains("Loading…") || s.contains("Cannot decode"));
        assert!(s.contains("P: close preview"));
        app.current_pane_mut().selected = 1;
        let s = screen(&mut app, 80, 12);
        assert!(s.contains(" b.txt "));
        assert!(s.contains("hello text"));
        assert!(!s.contains("Loading…"));
        assert!(!s.contains(" a.png "));
    }

    #[test]
    fn the_cell_size_note_goes_first_only_while_images_are_half_blocks() {
        // #242: Kitty with a guessed cell size is not a problem to fix, and
        // a herdr popup is never resized: the keys come first, as usual.
        let tmp = tempfile::tempdir().unwrap();
        let footer = |picker, info: String, retry| {
            let mut app = App::with_dir(picker, tmp.path().to_path_buf()).unwrap();
            app.mode = Mode::Preview;
            app.graphics_info = info;
            app.graphics_retry = retry;
            let mut term = Terminal::new(TestBackend::new(200, 12)).unwrap();
            term.draw(|f| ui(f, &mut app)).unwrap();
            let buf = term.backend().buffer();
            (0..200).map(|x| buf[(x, 10)].symbol()).collect::<String>()
        };
        let (picker, info, retry) = crate::graphics::detected_in_a_herdr_plugin_pane();
        let guessed = footer(picker, info, retry.clone());
        assert!(guessed.starts_with("j/k: next/prev"), "{guessed}");
        assert!(
            guessed.contains("[Kitty 8x16px (cell size guessed"),
            "{guessed}"
        );

        let stuck = footer(
            ratatui_image::picker::Picker::halfblocks(),
            "Halfblocks: no cell size".into(),
            retry,
        );
        assert!(stuck.starts_with("[Halfblocks: no cell size]"), "{stuck}");
    }

    #[test]
    fn hints_follow_the_keys_of_the_config_file() {
        use crate::command::Command;
        use crate::keymap::{Key, KeyMode};
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("b.txt"), "hello text\n").unwrap();
        let mut app = App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            tmp.path().to_path_buf(),
        )
        .unwrap();
        let key = |s| Key::parse(s).unwrap();
        app.keymap.bind(KeyMode::Filer, key("P"), None);
        app.keymap
            .bind(KeyMode::Filer, key("F2"), Some(Command::ToggleTextPreview));
        app.keymap.bind(KeyMode::Preview, key("o"), None);
        app.keymap
            .bind(KeyMode::Preview, key("x"), Some(Command::OpenExternal));
        app.toggle_text_preview();
        let s = screen(&mut app, 80, 12);
        assert!(s.contains("F2: close preview"), "{s}");
        assert!(!s.contains("P: close"), "{s}");

        app.mode = Mode::Preview;
        app.graphics_info = "Kitty 12x32px".into();
        let mut term = Terminal::new(TestBackend::new(120, 12)).unwrap();
        term.draw(|f| ui(f, &mut app)).unwrap();
        let buf = term.backend().buffer();
        let footer: String = (0..120).map(|x| buf[(x, 10)].symbol()).collect();
        assert_eq!(
            footer.trim_end(),
            "j/k: next/prev   Enter/Esc/q: close preview   f: full screen   a: red pen   x: open in default app   [Kitty 12x32px]"
        );
    }

    /// Japanese screens: every text of the main screens is translated, and
    /// the key hints fit a pane half of 80 columns.
    mod japanese {
        use super::*;
        use crate::command::Command;
        use crate::i18n::{use_lang, Lang};

        /// Words that stay English on a Japanese screen: key names, names
        /// of things (`git`, `ssh`, `README`, ...), the test's file names
        /// and the action names of the key help (added in `untranslated`).
        const KEPT: &[&str] = &[
            "kura",
            "Enter",
            "Esc",
            "Space",
            "Tab",
            "BackTab",
            "PageDown",
            "PageUp",
            "Home",
            "End",
            "Down",
            "Left",
            "Right",
            "ctrl",
            "git",
            "ssh",
            "HEAD",
            "Markdown",
            "README",
            "worktree",
            "path",
            "Local",
            "Halfblocks",
            "txt",
            "notes",
            "sub",
            "dir",
            "plan",
            "photos",
            "herdr",
            "pane",
            "proj",
            "prune",
            "SFTP",
            "zip",
            "myhost",
            "config",
            "toml",
            "commands",
            "opener",
            "mpv",
            "true",
            "general",
            "Undo",
            "Moved",
            "item",
            "Kitty",
            "png",
            "Quick",
            "Look",
            "Finder",
            "name",
            "gone",
            "mkdir",
            "move",
            "copy",
            "rename",
            "trash",
            "down",
            "left",
            "right",
            "enter",
            "home",
            "end",
            "pagedown",
            "pageup",
            "esc",
            "space",
            "tab",
            "backtab",
        ];

        /// The English words left on `rows`, besides [`KEPT`] and the
        /// action names.
        fn untranslated(rows: &[String]) -> Vec<String> {
            let actions: Vec<&str> = crate::keymap::ACTIONS.iter().map(|(n, _, _)| *n).collect();
            let text = rows.join("\n");
            let mut left: Vec<String> = text
                .split(|c: char| !(c.is_ascii_alphabetic() || c == '_'))
                .filter(|w| w.len() >= 3 && !w.contains('_'))
                .filter(|w| !KEPT.contains(w) && !actions.contains(w))
                .map(str::to_string)
                .collect();
            left.sort();
            left.dedup();
            left
        }

        fn app_with_files() -> (tempfile::TempDir, App) {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            std::fs::create_dir(root.join("sub")).unwrap();
            std::fs::write(root.join("notes.txt"), "メモ\n").unwrap();
            std::fs::write(root.join("sub/notes.txt"), "hello\n").unwrap();
            let mut app = App::with_panes(
                ratatui_image::picker::Picker::halfblocks(),
                root.clone(),
                root.join("sub"),
                root.clone(),
            )
            .unwrap();
            // Paths are shown from `~`, not the temp folder's name.
            app.homes = vec![root];
            app.current_pane_mut().selected = 1;
            (tmp, app)
        }

        /// The rows of the screen 80x24, one char per character (the
        /// cell after a wide one left out).
        fn text_rows(app: &mut App) -> Vec<String> {
            text_rows_w(app, 80)
        }

        /// [`text_rows`] `w` columns wide.
        fn text_rows_w(app: &mut App, w: u16) -> Vec<String> {
            let mut term = Terminal::new(TestBackend::new(w, 24)).unwrap();
            term.draw(|f| ui(f, app)).unwrap();
            let buf = term.backend().buffer();
            (0..24)
                .map(|y| {
                    let mut out = String::new();
                    let mut x = 0;
                    while x < w {
                        let s = buf[(x, y)].symbol();
                        out.push_str(s);
                        x += UnicodeWidthStr::width(s).max(1) as u16;
                    }
                    out
                })
                .collect()
        }

        /// The screen of `app` 80x24 in Japanese; fails on English left.
        fn check(app: &mut App, what: &str) -> Vec<String> {
            let rows = text_rows(app);
            assert_eq!(
                untranslated(&rows),
                Vec::<String>::new(),
                "{what}:\n{}",
                rows.join("\n")
            );
            rows
        }

        #[test]
        fn the_drop_menu_is_in_japanese_and_a_drag_lights_the_pane() {
            let _ja = use_lang(Lang::Ja);
            let (_tmp, mut app) = app_with_files();
            let paths: Vec<PathBuf> = app
                .left
                .items
                .iter()
                .map(|e| e.path().to_path_buf())
                .collect();
            let _ = app.apply(Command::OfferDrop(paths[..2].to_vec()));
            let rows = check(&mut app, "drop menu");
            assert!(
                rows.iter().any(|r| r.contains("2 件 を")),
                "{}",
                rows.join("\n")
            );
            assert!(rows.iter().any(|r| r.contains("c   ここへコピー")));
            assert!(rows.iter().any(|r| r.contains("m   ここへ移動")));
            assert!(rows.iter().any(|r| r.contains("o   その場所をここで開く")));
            assert!(rows.iter().any(|r| r.contains("やめる")));
            assert!(rows.iter().any(|r| r.contains("h/l: ペインを選ぶ")));
            let list = app.screen.list.expect("the menu is clickable");
            assert_eq!(list.len, 4);
            // The pane they go into is lit; `l` makes it the right one,
            // named in the title.
            let (left, right) = crate::mouse::split_panes(Rect::new(0, 1, 80, 22), app.pane_ratio);
            let lit = |app: &mut App, r: Rect| {
                let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
                term.draw(|f| ui(f, app)).unwrap();
                term.backend().buffer()[(r.x, r.y)].fg == Color::Cyan
            };
            assert!(lit(&mut app, left) && !lit(&mut app, right));
            let _ = app.apply(Command::DropInto(PaneType::Right));
            assert!(!lit(&mut app, left) && lit(&mut app, right));
            let rows = check(&mut app, "drop menu, right pane");
            assert!(
                rows.iter()
                    .any(|r| r.contains("2 件 を") && r.contains("sub へ")),
                "{}",
                rows.join("\n")
            );
            let _ = app.apply(Command::Back);

            // While an entry is dragged over the right pane, its border
            // lines are coloured, not its title.
            let _ = app.apply(Command::DragHover(Some(PaneType::Right)));
            let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
            term.draw(|f| ui(f, &mut app)).unwrap();
            let buf = term.backend().buffer();
            let (_, right) = crate::mouse::split_panes(Rect::new(0, 1, 80, 22), app.pane_ratio);
            let corner = &buf[(right.x, right.y)];
            assert_eq!(corner.symbol(), "┌");
            assert_eq!(corner.fg, Color::Cyan);
            assert_ne!(buf[(right.x - 1, right.y)].fg, Color::Cyan);
        }

        #[test]
        fn the_main_screens_are_in_japanese() {
            let _ja = use_lang(Lang::Ja);
            let (_tmp, mut app) = app_with_files();
            // The file list with a message and the filters in the title.
            let _ = app.apply(Command::ToggleHidden);
            assert!(check(&mut app, "all shown")[1].contains("[すべて表示]"));
            let _ = app.apply(Command::ToggleHidden);
            let rows = check(&mut app, "file list");
            assert!(rows[23].contains("隠しファイルと"), "{}", rows[23]);
            assert!(rows[1].contains("[隠しなし]"), "{}", rows[1]);
            let _ = app.apply(Command::ToggleHidden);
            // Marks in the status line.
            let _ = app.apply(Command::ToggleMark);
            assert!(check(&mut app, "marks")[23].contains("1 件選択"));
            let _ = app.apply(Command::ToggleMark);

            // `?`: the key help, wide enough for the descriptions.
            let _ = app.apply(Command::Help);
            let rows = text_rows_w(&mut app, 160);
            assert_eq!(
                untranslated(&rows),
                Vec::<String>::new(),
                "{}",
                rows.join("\n")
            );
            assert!(rows[1].contains("キー: ファイル一覧"), "{}", rows[1]);
            assert!(rows.iter().any(|r| r.contains("kura を終了")));
            let _ = app.apply(Command::Back);

            // The delete dialogs.
            for kind in [DeleteKind::Normal, DeleteKind::Permanent] {
                let _ = app.apply(Command::Delete(kind));
                let rows = check(&mut app, "delete");
                assert!(rows.iter().any(|r| r.contains("やめる (y/N)")));
                let _ = app.apply(Command::Back);
            }
            assert!(check(&mut app, "delete cancelled")[23].contains("削除をやめた"));

            // The sort menu.
            let _ = app.apply(Command::SortMenu);
            let rows = check(&mut app, "sort");
            assert!(rows.iter().any(|r| r.contains("更新日時")));
            let _ = app.apply(Command::Back);

            // Copying onto an entry that exists: the paste dialog.
            let _ = app.apply(Command::CopyToOther);
            assert!(matches!(app.mode, Mode::PasteConflict { .. }));
            let rows = check(&mut app, "paste conflict");
            assert!(rows.iter().any(|r| r.contains("o: 上書き")));
            let _ = app.apply(Command::Back);
            assert!(check(&mut app, "copy cancelled")[23].contains("コピーをやめた"));

            // The text preview in the other pane.
            app.toggle_text_preview();
            let rows = check(&mut app, "preview");
            assert!(rows[22].contains("P: プレビューを閉じる"), "{}", rows[22]);
            app.toggle_text_preview();

            // Prompts.
            let _ = app.apply(Command::MakeDirStart);
            assert!(check(&mut app, "mkdir")[22].contains("新しいフォルダ:"));
            let _ = app.apply(Command::Back);
            let _ = app.apply(Command::MarkPattern);
            assert!(check(&mut app, "mark")[22].contains("印を付ける:"));
            let _ = app.apply(Command::Back);
            let _ = app.apply(Command::UnmarkPattern);
            assert!(check(&mut app, "unmark")[22].contains("印を外す:"));
            let _ = app.apply(Command::Back);
            let _ = app.apply(Command::Mask);
            assert!(check(&mut app, "mask")[22].contains("絞り込み (空で解除):"));
            for c in "*.txt".chars() {
                let _ = app.apply(Command::InsertChar(c));
            }
            let _ = app.apply(Command::PatternCommit);
            let rows = check(&mut app, "masked");
            assert!(rows[1].contains("[絞り込み: *.txt]"), "{}", rows[1]);
            assert!(
                rows[23].contains("*.txt とフォルダだけ表示"),
                "{}",
                rows[23]
            );
            let _ = app.apply(Command::InvertMarks);
            assert!(check(&mut app, "inverted")[23].contains("印は"));
            let _ = app.apply(Command::CompareDirs);
            let rows = check(&mut app, "compare menu");
            let text = rows.join("\n");
            assert!(text.contains("フォルダを比べる"), "{text}");
            assert!(text.contains("n  名前：片方だけのもの"), "{text}");
            assert!(text.contains("c  中身：違うものにも（ローカル）"), "{text}");
            assert!(text.contains("Enter: 比べる  =/q/Esc: 閉じる"), "{text}");
            let _ = app.apply(Command::Open);
            let rows = check(&mut app, "compared");
            assert!(rows[23].contains("左だけ "), "{}", rows[23]);
        }

        #[test]
        fn lists_and_dialogs_are_in_japanese() {
            let _ja = use_lang(Lang::Ja);
            let (_tmp, mut app) = app_with_files();
            let dir = app.current_pane().current_dir().to_path_buf();
            let modes = [
                Mode::Changes {
                    items: vec![],
                    selected: 0,
                },
                Mode::Hosts {
                    items: vec!["myhost".into()],
                    selected: 0,
                },
                Mode::Dirs {
                    kind: crate::history::DirListKind::History,
                    items: vec![crate::history::DirRow::new(crate::vfs::Location::Local(
                        dir.join("gone"),
                    ))],
                    selected: 0,
                },
                Mode::Dirs {
                    kind: crate::history::DirListKind::Bookmarks,
                    items: vec![],
                    selected: 0,
                },
                Mode::Dirs {
                    kind: crate::history::DirListKind::Zoxide,
                    items: vec![],
                    selected: 0,
                },
                Mode::Worktrees {
                    items: vec![],
                    selected: 0,
                },
                Mode::ConfirmQuit {
                    running: 2,
                    tasks: 0,
                    back: Box::new(Mode::Filer),
                },
                Mode::ConfirmUndo {
                    question: "取り消す: notes.txt を移動? (y/n)".into(),
                },
            ];
            for mode in modes {
                let what = format!("{:?}", std::mem::discriminant(&mode));
                app.mode = mode;
                check(&mut app, &what);
            }
            app.mode = Mode::Filer;
        }

        #[test]
        fn the_plan_screen_is_in_japanese() {
            let _ja = use_lang(Lang::Ja);
            let (_tmp, mut app) = app_with_files();
            let plan = serde_json::json!({
                "version": 1,
                "title": "整理",
                "steps": [
                    {"op": "mkdir", "path": "photos"},
                    {"op": "move", "from": "notes.txt", "to": "sub/"},
                ],
            });
            app.open_plan(plan, Some("herdr pane w1".into())).unwrap();
            let rows = check(&mut app, "plan");
            assert!(rows[1].contains("AI からの計画: 整理"), "{}", rows[1]);
            assert!(rows.iter().any(|r| r.contains("y/Enter: 実行")));
            assert!(rows[2].contains("警告 1"), "{}", rows[2]);
        }

        /// The bottom border of the list in the left half of 80 columns.
        fn left_footer(app: &mut App) -> String {
            let row = &text_rows(app)[22];
            let mut out = String::new();
            for c in row.chars() {
                if UnicodeWidthStr::width(out.as_str()) >= 40 {
                    break;
                }
                out.push(c);
            }
            out
        }

        #[test]
        fn hints_fit_half_of_80_columns() {
            let _ja = use_lang(Lang::Ja);
            let (_tmp, mut app) = app_with_files();
            let km = app.keymap.clone();
            let cases = [
                (
                    Mode::Changes {
                        items: vec![],
                        selected: 0,
                    },
                    crate::hints::changes(&km, false),
                ),
                (
                    Mode::Worktrees {
                        items: vec![],
                        selected: 0,
                    },
                    crate::hints::worktrees(&km),
                ),
                (
                    Mode::Hosts {
                        items: vec![],
                        selected: 0,
                    },
                    crate::hints::hosts(&km),
                ),
                (
                    Mode::Dirs {
                        kind: crate::history::DirListKind::Bookmarks,
                        items: vec![],
                        selected: 0,
                    },
                    crate::hints::dirs(&km, crate::history::DirListKind::Bookmarks),
                ),
            ];
            for (mode, full) in cases {
                app.mode = mode;
                let shown = left_footer(&mut app);
                let hints: Vec<&str> = full.trim().split("  ").collect();
                // The first and the last hint are there, and each one
                // shown is whole.
                let drawn = shown
                    .trim_matches(|c| c == '─' || c == '└' || c == '┘')
                    .trim();
                assert!(drawn.starts_with(hints[0]), "{shown}");
                assert!(drawn.ends_with(hints[hints.len() - 1]), "{shown}");
                for part in drawn.split("  ") {
                    assert!(hints.contains(&part), "cut in the middle: {shown}");
                }
                let width = UnicodeWidthStr::width(shown.as_str());
                assert_eq!(width, 40, "{shown}");
            }
        }

        #[test]
        fn fit_hints_drops_whole_hints_by_display_width() {
            let line = " Enter: 開く  e: 編集  R: 読み直す  W/q/Esc: 閉じる ";
            assert_eq!(fit_hints(line, 100), line);
            // The ones before the last go first, then the first one.
            assert_eq!(
                fit_hints(line, 40),
                " Enter: 開く  e: 編集  W/q/Esc: 閉じる "
            );
            assert_eq!(fit_hints(line, 30), " Enter: 開く  W/q/Esc: 閉じる ");
            assert_eq!(fit_hints(line, 20), " W/q/Esc: 閉じる ");
            assert_eq!(fit_hints(line, 10), "");
        }

        #[test]
        fn english_screens_stay_as_they_were() {
            let (_tmp, mut app) = app_with_files();
            let _ = app.apply(Command::Help);
            let rows = full_screen(&mut app, 160, 24);
            assert!(rows[1].contains("Keys: file list"), "{}", rows[1]);
            assert!(
                rows.iter().any(|r| r.contains("Move down")),
                "{}",
                rows.join("\n")
            );
        }

        /// The key help drawn `w` columns wide over the left or the right
        /// pane shows every description whole, in English and Japanese;
        /// the action names only where there is room for them.
        #[test]
        fn the_key_help_shows_every_description_whole() {
            for lang in [Lang::En, Lang::Ja] {
                let _lang = use_lang(lang);
                for (w, right) in [
                    (80, false),
                    (80, true),
                    (81, false),
                    (81, true),
                    (120, false),
                ] {
                    let (_tmp, mut app) = app_with_files();
                    if right {
                        app.active = PaneType::Right;
                    }
                    let _ = app.apply(Command::Help);
                    let Mode::Help { rows, .. } = &app.mode else {
                        panic!("no help");
                    };
                    let rows = rows.clone();
                    let panes = Layout::default()
                        .direction(Direction::Horizontal)
                        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                        .split(Rect::new(0, 0, w, 24));
                    let pane = panes[usize::from(right)];
                    let what = format!("{lang:?} {w} right={right}");
                    let mut actions_seen = false;
                    for (i, row) in rows.iter().enumerate() {
                        if let Mode::Help { selected, .. } = &mut app.mode {
                            *selected = i;
                        }
                        let mut term = Terminal::new(TestBackend::new(w, 24)).unwrap();
                        term.draw(|f| ui(f, &mut app)).unwrap();
                        let buf = term.backend().buffer();
                        let mut lines = Vec::new();
                        for y in 2..22 {
                            // The borders are in place: nothing ran over them.
                            assert_eq!(buf[(pane.x, y)].symbol(), "│", "{what}");
                            assert_eq!(buf[(pane.right() - 1, y)].symbol(), "│", "{what}");
                            let mut line = String::new();
                            let mut x = pane.x + 1;
                            while x < pane.right() - 1 {
                                let s = buf[(x, y)].symbol();
                                line.push_str(s);
                                x += UnicodeWidthStr::width(s).max(1) as u16;
                            }
                            lines.push(line);
                        }
                        actions_seen |= lines.iter().any(|l| l.contains("move_down"));
                        let squeeze =
                            |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
                        let shown = squeeze(&lines.join("").replace(">>", ""));
                        assert!(
                            shown.contains(&squeeze(&row.description)),
                            "{what}: {:?} cut off:\n{}",
                            row.description,
                            lines.join("\n")
                        );
                    }
                    // Action names at 120 columns, not at 80.
                    assert_eq!(actions_seen, w == 120, "{what}");
                }
            }
        }
    }
}
