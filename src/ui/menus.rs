//! The menus over the screen: sort, drop, copy names, the agent to send to.

use super::dialogs::{centered_rect, dialog_width, with_width};
use crate::{
    app::Pane,
    i18n::{tf, Tr},
    mouse::ListArea,
};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, List, ListItem, ListState},
    Frame,
};
use unicode_width::UnicodeWidthStr;

/// The sort menu ([`Mode::Sort`]) of `pane`. Returns where the list is,
/// for the mouse.
pub(super) fn draw_sort_menu(f: &mut Frame, pane: &Pane, selected: usize) -> ListArea {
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
            let style = if i == selected {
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
    ListArea {
        area: popup,
        offset: 0,
        len: crate::fs_utils::SORT_MENU_ROWS,
    }
}

/// The drop menu ([`Mode::Drop`]): what was dropped, where to, and
/// its choices ([`crate::drop::DropOffer::choices`]). Returns where the
/// list is, for the mouse.
pub(super) fn draw_drop_menu(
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
pub(super) fn draw_copy_names(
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
pub(super) fn draw_send_target(
    f: &mut Frame,
    targets: &[crate::ade::Agent],
    selected: usize,
) -> ListArea {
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
