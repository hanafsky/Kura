//! The text viewer, the previews and the red pen.

use super::lists::hint_footer;
use crate::{
    app::App,
    i18n::Tr,
    mode::Mode,
    mouse::ScreenMap,
    text_view::{self, PreviewContent},
};
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};

/// The text viewer ([`Mode::Viewer`]) over the whole of `area`.
pub(super) fn draw_viewer(f: &mut Frame, area: Rect, app: &mut App, screen: &mut ScreenMap) {
    let Mode::Viewer {
        doc,
        offset,
        at_end,
        ..
    } = &mut app.mode
    else {
        return;
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .title(crate::archive::shown(&doc.title));
    // The offset is limited to the current size here, so that it also
    // follows a terminal resize; at the end it stays at the end.
    let wanted = if *at_end { usize::MAX } else { *offset };
    let (size, clamped, view) =
        text_view::draw(f, area, block, doc, wanted, app.text.selection.as_ref());
    *offset = clamped;
    screen.text = Some(view);
    app.text.viewer_size = Some(size);
}

/// The `P` preview of the entry under the cursor, in `area`: an image
/// or a video, or text.
pub(super) fn draw_pane_preview(f: &mut Frame, area: Rect, app: &mut App, screen: &mut ScreenMap) {
    screen.preview = Some(area);
    if app.pane_preview_shows_media() {
        draw_media_preview(f, area, app);
    } else if let Some(preview) = &app.text.preview {
        screen.text = draw_text_preview(
            f,
            area,
            &preview.content,
            &app.keymap,
            app.text.selection.as_ref(),
        );
    }
}

/// The keys of the preview ([`Mode::Preview`]) and how images are drawn.
pub(super) fn preview_prompt(app: &App) -> String {
    // Page keys only for a document with more than one page.
    let pages = matches!(app.preview.page(), Some((_, total)) if total > 1);
    let video = app.preview.current().is_some_and(crate::media::is_video);
    let on_disk = app.current_pane().location.archive().is_none();
    let keys = crate::hints::preview_of(
        &app.keymap,
        pages,
        app.layout.preview_fullscreen,
        video,
        on_disk,
    );
    // What to do about the missing cell size goes first, where a
    // narrow pane does not cut it off; not while Kitty is drawn
    // with a guessed size (nothing is wrong, and a popup is
    // never resized: the keys would stay cut off).
    let info = format!("[{}]", app.graphics_info);
    let stuck = app.graphics_retry.is_some()
        && app.preview.picker().protocol_type() == ratatui_image::picker::ProtocolType::Halfblocks;
    if keys.is_empty() {
        info
    } else if stuck {
        format!("{info}   {keys}")
    } else {
        format!("{keys}   {info}")
    }
}

/// The red pen (`a` in the preview): the image with the marks, the notes
/// below it. Returns where the image is, for the mouse.
pub(super) fn draw_annotation(f: &mut Frame, area: Rect, app: &mut App) -> Option<Rect> {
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
pub(super) fn draw_text_preview(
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
