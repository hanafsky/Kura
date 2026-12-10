use crate::{
    app::App,
    i18n::tf,
    mode::{Mode, PaneType, PatternKind},
    mouse::{self, ListArea, ScreenMap},
};
use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
    Frame,
};

mod dialogs;
mod help;
mod lists;
mod menus;
mod pane;
mod plan;
mod status;
mod view;

use self::{
    dialogs::{
        draw_ask_edit, draw_confirm_bulk_rename, draw_confirm_quit, draw_confirm_reload,
        draw_confirm_transfer, draw_confirm_undo, draw_delete_dialog, draw_paste_conflict,
    },
    help::draw_help,
    lists::{
        draw_changes, draw_commands, draw_compare, draw_dirs, draw_hosts, draw_my_changes,
        draw_worktrees,
    },
    menus::{draw_copy_names, draw_drop_menu, draw_send_target, draw_sort_menu},
    pane::{draw_both_panes, draw_one_pane},
    plan::draw_plan,
    status::draw_status_line,
    view::{draw_annotation, draw_pane_preview, draw_viewer, preview_prompt},
};

/// Draws the whole screen. The order matters: the screen of the mode,
/// the dialog or menu over it, the status line, then the prompt line.
/// What the mouse can point at is noted on the way and kept in
/// [`App::screen`].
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

    draw_header(f, chunks[0]);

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

    draw_content(f, content_area, app, &mut screen);
    draw_dialog(f, app, &mut screen);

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
        draw_footer(f, footer, app);
    }
}

/// The name of the program, on the first row.
fn draw_header(f: &mut Frame, area: Rect) {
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
    f.render_widget(header, area);
}

/// The screen of the mode, between the header and the status line: the
/// plan, the preview over the whole screen, the text viewer, or the two
/// panes ([`draw_panes`]).
fn draw_content(f: &mut Frame, area: Rect, app: &mut App, screen: &mut ScreenMap) {
    match &app.mode {
        Mode::Plan => {
            app.list_height = Some(area.height.saturating_sub(4));
            screen.list = draw_plan(f, area, app);
        }
        // The preview over the whole screen (`f`): no file list, so the
        // mouse finds no list or border to act on.
        Mode::Preview if app.preview_fullscreen => {
            app.preview.draw(f, area);
            screen.preview = Some(area);
        }
        Mode::Annotate { .. } if app.preview_fullscreen => {
            screen.annotate = draw_annotation(f, area, app);
        }
        Mode::Viewer { .. } => draw_viewer(f, area, app, screen),
        _ => draw_panes(f, area, app, screen),
    }
}

/// The two panes side by side in `content_area`. The mode decides what
/// takes the place of a pane: a list of the mode replaces the active
/// one, a preview the other one.
fn draw_panes(f: &mut Frame, content_area: Rect, app: &mut App, screen: &mut ScreenMap) {
    let (left_area, right_area) = mouse::split_panes(content_area, app.pane_ratio);
    let panes = [left_area, right_area];
    screen.split = Some(content_area);
    // Inside the borders; both panes are equally high.
    app.list_height = Some(panes[0].height.saturating_sub(2));
    // Where the active pane is, and the other one.
    let (active_area, other_area) = if app.active == PaneType::Left {
        (panes[0], panes[1])
    } else {
        (panes[1], panes[0])
    };
    // A list of the current mode drawn in `area`.
    let mode_list = |area: Rect, offset: usize, len: usize| Some(ListArea { area, offset, len });
    match &app.mode {
        // Preview replaces the pane opposite to the active one.
        Mode::Preview => {
            draw_one_pane(f, app, panes, true, screen);
            app.preview.draw(f, other_area);
            screen.preview = Some(other_area);
        }
        // The red pen, where the preview was.
        Mode::Annotate { .. } => {
            draw_one_pane(f, app, panes, true, screen);
            screen.annotate = draw_annotation(f, other_area, app);
        }
        // Agent changes (`A`) replace the active pane.
        Mode::Changes { items, selected } => {
            let offset = draw_changes(f, active_area, app, items, *selected);
            screen.list = mode_list(active_area, offset, items.len());
            draw_one_pane(f, app, panes, false, screen);
        }
        // What the user did (`Tab` in the agent changes) replaces the
        // active pane too.
        Mode::MyChanges { items, selected } => {
            let offset = draw_my_changes(f, active_area, app, items, *selected);
            screen.list = mode_list(active_area, offset, items.len());
            draw_one_pane(f, app, panes, false, screen);
        }
        // Worktrees (`W`) replace the active pane.
        Mode::Worktrees { items, selected } => {
            let offset = draw_worktrees(f, active_area, app, items, *selected);
            screen.list = mode_list(active_area, offset, items.len());
            draw_one_pane(f, app, panes, false, screen);
        }
        // The host list (`S`) replaces the active pane.
        Mode::Hosts { items, selected } => {
            let offset = draw_hosts(f, active_area, app, items, *selected);
            screen.list = mode_list(active_area, offset, items.len() + 1);
            draw_one_pane(f, app, panes, false, screen);
        }
        // Directory lists (`H`, `B`, `z`) replace the active pane.
        Mode::Dirs {
            kind,
            items,
            selected,
        } => {
            let offset = draw_dirs(f, active_area, app, *kind, items, *selected);
            screen.list = mode_list(active_area, offset, items.len());
            draw_one_pane(f, app, panes, false, screen);
        }
        // The command menu (`:`) replaces the active pane.
        Mode::Commands { selected } => {
            let offset = draw_commands(f, active_area, &app.externals, &app.keymap, *selected);
            screen.list = mode_list(active_area, offset, app.command_menu_len());
            draw_one_pane(f, app, panes, false, screen);
        }
        // The compare menu (`=`) replaces the active pane.
        Mode::Compare { selected } => {
            let offset = draw_compare(f, active_area, &app.keymap, *selected);
            screen.list = mode_list(active_area, offset, crate::compare::CompareBy::ALL.len());
            draw_one_pane(f, app, panes, false, screen);
        }
        // The key help (`?`) replaces the active pane.
        Mode::Help {
            of, rows, selected, ..
        } => {
            draw_help(f, active_area, *of, rows, *selected);
            draw_one_pane(f, app, panes, false, screen);
        }
        // Text preview (`P`) of the entry under the cursor.
        _ if app.text_preview.is_some() => {
            draw_one_pane(f, app, panes, true, screen);
            draw_pane_preview(f, other_area, app, screen);
        }
        _ => draw_both_panes(f, app, panes, screen),
    }
}

/// The dialog or menu of the mode, over what [`draw_content`] drew. A
/// new [`Mode`] says here whether it has one.
fn draw_dialog(f: &mut Frame, app: &App, screen: &mut ScreenMap) {
    match &app.mode {
        Mode::ConfirmDelete { items, kind } => {
            draw_delete_dialog(f, items, *kind, app.current_pane().location.host());
        }
        Mode::PasteConflict { pending } => draw_paste_conflict(f, pending),
        Mode::ConfirmTransfer { pending, reason } => draw_confirm_transfer(f, pending, reason),
        Mode::ConfirmQuit { running, tasks, .. } => draw_confirm_quit(f, *running, *tasks),
        Mode::ConfirmReload { changes, .. } => draw_confirm_reload(f, changes),
        Mode::ConfirmUndo { question } => draw_confirm_undo(f, question),
        Mode::AskEdit => {
            if let Some(ask) = app.ask.as_deref() {
                draw_ask_edit(f, ask, app);
            }
        }
        Mode::ConfirmBulkRename { renames, .. } => {
            draw_confirm_bulk_rename(f, renames, app.current_pane().location.host());
        }
        Mode::Sort { selected } => {
            screen.list = Some(draw_sort_menu(f, app.current_pane(), *selected));
        }
        Mode::Drop { offer, selected } => {
            let to = match offer.to {
                PaneType::Left => &app.left,
                PaneType::Right => &app.right,
            };
            let to = to.location.display(&app.homes);
            screen.list = Some(draw_drop_menu(f, offer, *selected, &to));
        }
        Mode::CopyNames { offer, selected } => {
            screen.list = Some(draw_copy_names(f, offer, *selected));
        }
        Mode::SendTarget {
            targets, selected, ..
        } => {
            screen.list = Some(draw_send_target(f, targets, *selected));
        }
        // Nothing over the screen of the mode.
        Mode::Filer
        | Mode::Visual { .. }
        | Mode::Viewer { .. }
        | Mode::Search { .. }
        | Mode::Rename { .. }
        | Mode::MakeDir { .. }
        | Mode::Pattern { .. }
        | Mode::Compare { .. }
        | Mode::Preview
        | Mode::Annotate { .. }
        | Mode::Changes { .. }
        | Mode::MyChanges { .. }
        | Mode::Worktrees { .. }
        | Mode::Hosts { .. }
        | Mode::Dirs { .. }
        | Mode::Commands { .. }
        | Mode::Plan
        | Mode::Help { .. } => {}
    }
}

/// The line under the panes while something is typed, and the keys of
/// the preview and of the red pen.
fn draw_footer(f: &mut Frame, footer: Rect, app: &App) {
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
        Mode::Preview => preview_prompt(app),
        _ => String::new(),
    };
    let paragraph = Paragraph::new(prompt);
    f.render_widget(paragraph, footer);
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

#[cfg(test)]
mod tests;
