//! The questions asked over the screen (delete, paste, quit, undo, ...)
//! and what they share: where a dialog goes and how it is cut to fit.

use super::{help::wrap_to_width, plan::plan_path};
use crate::{
    app::App,
    delete_confirm::{dialog_lines, dialog_title, DeleteKind},
    i18n::{tf, Tr},
};
use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
    Frame,
};
use unicode_width::UnicodeWidthStr;

/// Warning before `c` / `m` / `p` bring a place denied to AI into a
/// folder AI may use.
pub(super) fn draw_confirm_transfer(
    f: &mut Frame,
    pending: &crate::paste::PendingPaste,
    reason: &str,
) {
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
pub(super) fn draw_confirm_quit(f: &mut Frame, running: usize, tasks: usize) {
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
pub(super) fn draw_confirm_undo(f: &mut Frame, question: &str) {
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
pub(super) fn draw_ask_edit(f: &mut Frame, ask: &crate::ask_edit::Ask, app: &App) {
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

/// The config file read again changes `[ai]` or the external commands:
/// list the changes; `y` uses it.
pub(super) fn draw_confirm_reload(f: &mut Frame, changes: &[String]) {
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
pub(super) fn draw_paste_conflict(f: &mut Frame, pending: &crate::paste::PendingPaste) {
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

/// Helper to create a centered rect using the given percentage width and height of the available rect
/// Delete confirmation popup sized to its contents.
pub(super) fn draw_delete_dialog(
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
pub(super) fn draw_confirm_bulk_rename(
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

pub(super) fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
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
pub(super) struct Para {
    text: String,
    style: Style,
    cut: u8,
}

impl Para {
    /// Never cut: the keys to press and what they do.
    pub(super) const KEEP: u8 = 0;

    pub(super) fn new(text: impl Into<String>, style: Style, cut: u8) -> Para {
        Para {
            text: text.into(),
            style,
            cut,
        }
    }

    /// A blank row between paragraphs, dropped before any text is cut.
    pub(super) fn blank() -> Para {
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
pub(super) fn fit_dialog(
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
pub(super) fn dialog_width(area: Rect, percent_x: u16, needs: usize) -> u16 {
    let usual = centered_rect(percent_x, 100, area).width;
    let needs = u16::try_from(needs).unwrap_or(u16::MAX);
    usual.max(needs.min(DIALOG_MIN_COLS)).min(area.width)
}

/// `popup` made `width` wide, centered in `area` again.
pub(super) fn with_width(popup: Rect, width: u16, area: Rect) -> Rect {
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
