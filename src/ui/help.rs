//! The key help (`?`).

use super::lists::hint_footer;
use crate::i18n::{tf, Tr};
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, ListState},
    Frame,
};
use unicode_width::UnicodeWidthStr;

/// Key help (`?`): the keys of the mode it was opened from, one action per
/// row, with the config file's changes.
pub(super) fn draw_help(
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
pub(super) enum HelpLayout {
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
pub(super) fn help_layout(rows: &[crate::keymap::HelpRow], avail: usize) -> HelpLayout {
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
pub(super) fn help_items(rows: &[crate::keymap::HelpRow], avail: usize) -> Vec<ListItem<'static>> {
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
pub(super) fn wrap_to_width(text: &str, width: usize) -> Vec<String> {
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
