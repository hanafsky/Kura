//! The plan of an AI ([`crate::plan`]).

use super::lists::hint_footer;
use crate::{
    app::App,
    i18n::{tf, Tr},
    mouse::ListArea,
};
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, List, ListItem, ListState, Paragraph},
    Frame,
};

/// A path of a plan for the screen: relative to the start folder when it
/// is inside it, else with `~`; control characters replaced.
pub(super) fn plan_path(path: Option<&std::path::Path>, app: &App) -> String {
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
pub(super) fn draw_plan(f: &mut Frame, area: Rect, app: &App) -> Option<ListArea> {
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
