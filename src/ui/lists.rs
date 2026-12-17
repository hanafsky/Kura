//! The lists that take the place of the active pane: agent changes,
//! worktrees, hosts, folders, the command and compare menus.

use super::pane::recency_style;
use crate::{
    agent_changes,
    app::App,
    i18n::{tf, Tr},
    watch,
};
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, ListState, Paragraph},
    Frame,
};
use std::{path::PathBuf, time::SystemTime};
use unicode_width::UnicodeWidthStr;

/// A key hint line for the bottom border of a list `area` wide, on the
/// right: the hints (separated by two spaces) that fit, measured in
/// display cells, so that a narrow pane drops hints whole rather than
/// cutting one in the middle (see [`fit_hints`]).
pub(super) fn hint_footer(line: &str, area: Rect) -> Line<'static> {
    Line::from(fit_hints(line, area.width.saturating_sub(2) as usize)).right_aligned()
}

/// The hints of ` a  b  c ` that fit in `width` cells, framed the same way.
/// The first (what `Enter` does) and the last (how to close or go back)
/// stay longest: the ones before the last go first, then the first.
/// Empty when not even the last fits.
pub(super) fn fit_hints(line: &str, width: usize) -> String {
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
/// ADE can type into it (TUI herdr, tmux, Rex) and copies to the clipboard
/// everywhere else ([`crate::ade::send_at_paths`]).
/// `ide`: Claude Code is connected with `/ide` ([`crate::claude_ide`]).
pub(super) fn changes_footer(
    ade: &crate::ade::Ade,
    ide: bool,
    keymap: &crate::keymap::Keymap,
) -> String {
    let send = ide || ade.supports(crate::ade::Feature::SendText);
    crate::hints::changes(keymap, send)
}

/// Agent changes list (`A`): the changed files, newest first, relative to
/// the directory kura was started in. Recently changed files are
/// highlighted like in the file list; files that are gone are dimmed.
pub(super) fn draw_changes(
    f: &mut Frame,
    area: Rect,
    app: &App,
    items: &[PathBuf],
    selected: usize,
) -> usize {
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
                &app.agent.ade,
                app.agent.claude_ide_route() == crate::claude_ide::Route::Ide,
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
pub(super) fn draw_my_changes(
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
pub(super) fn draw_worktrees(
    f: &mut Frame,
    area: Rect,
    app: &App,
    items: &[crate::worktrees::Worktree],
    selected: usize,
) -> usize {
    let current = app.current_worktree(items);
    // The agents come after the list ([`crate::worktrees::AgentsLoad`]).
    let title = if app.agent.worktree_agents.busy() {
        Tr::new(
            " Worktrees (looking for agents…) ",
            " worktree (エージェントを調べている…) ",
        )
    } else {
        Tr::new(" Worktrees ", " worktree ")
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            title.get(),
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
pub(super) fn draw_hosts(
    f: &mut Frame,
    area: Rect,
    app: &App,
    items: &[String],
    selected: usize,
) -> usize {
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
pub(super) fn draw_dirs(
    f: &mut Frame,
    area: Rect,
    app: &App,
    kind: crate::history::DirListKind,
    items: &[crate::history::DirRow],
    selected: usize,
) -> usize {
    if kind == crate::history::DirListKind::Find {
        return draw_found(f, area, app, items, selected);
    }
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

/// What `f` found: the name first, then the folder it is in (from the one
/// searched). Nothing here asks the disk.
fn draw_found(
    f: &mut Frame,
    area: Rect,
    app: &App,
    items: &[crate::history::DirRow],
    selected: usize,
) -> usize {
    let kind = crate::history::DirListKind::Find;
    let root = app.find.root().unwrap_or(std::path::Path::new("/"));
    let width = usize::from(area.width).saturating_sub(2);
    // What was typed comes first: a long folder name must not push it out.
    let place = crate::columns::fit_path(
        &crate::archive::shown(&crate::home::tilde_path(root, &app.homes)),
        width / 3,
    );
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Line::from(vec![
            Span::styled(
                kind.title().get(),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(format!("{}_ ", crate::archive::shown(&app.find.query))),
            Span::styled(
                tf!("(in {place}) ", "（{place} 以下） "),
                Style::default().fg(Color::DarkGray),
            ),
        ]))
        .title_bottom(hint_footer(&crate::hints::dirs(&app.keymap, kind), area));
    if items.is_empty() {
        let text = if app.find.busy() {
            Tr::new("  Searching…", "  探している…")
        } else {
            Tr::new("  No matching file", "  一致するファイルがない")
        };
        let text = Span::styled(text.get(), Style::default().fg(Color::DarkGray));
        f.render_widget(Paragraph::new(text).block(block), area);
        return 0;
    }
    let room = width.saturating_sub(DIR_HIGHLIGHT.len());
    let rows: Vec<ListItem> = items
        .iter()
        .map(|row| {
            let path = row.location.path();
            let name = path.file_name().unwrap_or(path.as_os_str());
            let name = crate::archive::shown(&name.to_string_lossy());
            let slash = if row.is_dir { "/" } else { "" };
            let cells = UnicodeWidthStr::width(name.as_str()) + slash.len();
            let name = if cells <= room {
                name
            } else {
                crate::columns::fit_name(&name, room.saturating_sub(slash.len()), row.is_dir).0
            };
            let mut spans = vec![Span::styled(
                format!("{name}{slash}"),
                if row.is_dir {
                    Style::default().fg(Color::Blue)
                } else {
                    Style::default()
                },
            )];
            let folder = path
                .parent()
                .and_then(|p| p.strip_prefix(root).ok())
                .map(|p| crate::archive::shown(&p.to_string_lossy()))
                .filter(|p| !p.is_empty());
            // Two cells between, and room for a few letters.
            let left = room.saturating_sub(cells + 2);
            if let Some(folder) = folder.filter(|_| left >= 4) {
                let folder = crate::columns::fit_path(&format!("{folder}/"), left);
                spans.push(Span::styled(
                    format!("  {folder}"),
                    Style::default().fg(Color::DarkGray),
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
        .highlight_symbol(DIR_HIGHLIGHT);
    f.render_stateful_widget(list, area, &mut state);
    state.offset()
}

/// External command menu (`:`): name, key and what is run.
pub(super) fn draw_commands(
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
pub(super) fn draw_compare(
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
