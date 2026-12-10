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
mod tests;
