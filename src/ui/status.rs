//! The status line.

use crate::{
    app::{App, MessageLevel},
    i18n::tf,
    mode::Mode,
};
use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::Span,
    widgets::Paragraph,
    Frame,
};
use unicode_width::UnicodeWidthStr;

/// Bottom status line: the latest message on the left, cursor position and
/// selection count on the right.
pub(super) fn draw_status_line(f: &mut Frame, area: Rect, app: &App) {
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
    // Looking for files (`f`) is what its list waits for.
    let task = [
        app.find.line(),
        app.background.archives.line(),
        app.background.dir_open.line(),
        app.background.sizes.line(),
        app.background.tasks.line(),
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
pub(super) fn status_info(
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
