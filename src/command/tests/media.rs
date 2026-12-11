use super::*;

/// A dir with images, videos, text files and a folder named like an image.
fn media_dir() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("dir.png")).unwrap();
    for name in ["a.png", "b.txt", "c.mp4", "d.md", "e.jpg", "f.txt"] {
        fs::write(tmp.path().join(name), name).unwrap();
    }
    tmp
}

/// Open the preview on `name` (the list is sorted, dirs first).
fn preview_on(app: &mut App, name: &str) {
    while selected_name(app) != name {
        let _ = app.apply(Command::MoveDown(1));
    }
    let _ = app.apply(Command::Open);
    assert!(matches!(app.mode, Mode::Preview));
}

fn shown(app: &App) -> String {
    let p = app.preview.current().unwrap();
    p.file_name().unwrap().to_string_lossy().into_owned()
}

fn wanted(app: &App) -> Vec<String> {
    app.preview
        .wanted()
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn back_from_the_viewer_and_preview_returns_to_the_list() {
    // What 'q' does there (see input.rs): back to the list, not quit.
    let tmp = media_dir();
    let mut app = app_in(tmp.path());
    preview_on(&mut app, "a.png");
    assert!(app.apply(Command::Back).is_continue());
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(selected_name(&app), "a.png");
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::Open); // b.txt
    assert!(matches!(app.mode, Mode::Viewer { diff: false, .. }));
    assert!(app.apply(Command::Back).is_continue());
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(selected_name(&app), "b.txt");
}

#[test]
fn open_preview_prefetches_the_neighbours() {
    let tmp = media_dir();
    let mut app = app_in(tmp.path());
    preview_on(&mut app, "c.mp4");
    assert_eq!(wanted(&app), ["c.mp4", "e.jpg", "a.png"]);
}

#[test]
fn preview_j_k_step_over_non_media_and_move_the_cursor() {
    let tmp = media_dir();
    let mut app = app_in(tmp.path());
    preview_on(&mut app, "a.png");
    let _ = app.apply(Command::MoveDown(1));
    assert!(matches!(app.mode, Mode::Preview));
    assert_eq!(selected_name(&app), "c.mp4");
    assert_eq!(shown(&app), "c.mp4");
    let _ = app.apply(Command::MoveDown(1));
    assert_eq!(selected_name(&app), "e.jpg");
    assert_eq!(shown(&app), "e.jpg");
    // Going back prefetches in the direction of travel first.
    let _ = app.apply(Command::MoveUp(1));
    assert_eq!(wanted(&app), ["c.mp4", "a.png", "e.jpg"]);
    assert!(app.message.is_none());
}

#[test]
fn preview_home_end_show_the_first_and_last_media() {
    let tmp = media_dir();
    let mut app = app_in(tmp.path());
    preview_on(&mut app, "c.mp4");
    let _ = app.apply(Command::GoBottom);
    assert!(matches!(app.mode, Mode::Preview));
    assert_eq!(selected_name(&app), "e.jpg");
    assert_eq!(shown(&app), "e.jpg");
    let _ = app.apply(Command::GoTop);
    assert_eq!(selected_name(&app), "a.png");
    assert_eq!(shown(&app), "a.png");
    // Already at the first one: nothing to report.
    let _ = app.apply(Command::GoTop);
    assert_eq!(selected_name(&app), "a.png");
    assert!(app.message.is_none());
}

#[test]
fn preview_count_stops_at_the_end_and_reports_it() {
    let tmp = media_dir();
    let mut app = app_in(tmp.path());
    preview_on(&mut app, "a.png");
    let _ = app.apply(Command::MoveDown(5));
    assert_eq!(selected_name(&app), "e.jpg");
    assert_eq!(shown(&app), "e.jpg");
    assert_eq!(message(&app), "No next image or video");

    app.message = None;
    let _ = app.apply(Command::MoveDown(1));
    assert_eq!(selected_name(&app), "e.jpg");
    assert_eq!(message(&app), "No next image or video");
    assert!(matches!(app.mode, Mode::Preview));

    let _ = app.apply(Command::MoveUp(2));
    assert_eq!(selected_name(&app), "a.png");
    app.message = None;
    let _ = app.apply(Command::MoveUp(1));
    assert_eq!(selected_name(&app), "a.png");
    assert_eq!(message(&app), "No previous image or video");
}

#[test]
fn preview_closes_with_back() {
    let tmp = media_dir();
    let mut app = app_in(tmp.path());
    preview_on(&mut app, "e.jpg");
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(app.preview.current(), None);
    assert_eq!(selected_name(&app), "e.jpg");
}

/// Needs poppler (`pdftoppm`, `pdfinfo`); skipped without it.
#[test]
fn preview_page_keys_turn_document_pages() {
    let tools = crate::document::Tools::detect();
    if tools.pdftoppm.is_none() || tools.pdfinfo.is_none() {
        eprintln!("skipped: pdftoppm / pdfinfo not found");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("a.png"), "x").unwrap();
    fs::write(
        tmp.path().join("b.pdf"),
        crate::document::tests::tiny_pdf(3),
    )
    .unwrap();
    fs::write(tmp.path().join("c.txt"), "x").unwrap();
    let mut app = app_in(tmp.path());
    preview_on(&mut app, "b.pdf");
    // Not converted yet: the page keys wait quietly.
    let _ = app.apply(Command::PageDown(1));
    assert!(app.message.is_none());
    app.preview.wait_idle();
    assert_eq!(app.preview.page(), Some((0, 3)));

    let _ = app.apply(Command::PageDown(1));
    assert_eq!(app.preview.page(), Some((1, 3)));
    let _ = app.apply(Command::PageDown(5));
    assert_eq!(app.preview.page(), Some((2, 3)));
    assert_eq!(message(&app), "No next page");
    app.message = None;
    let _ = app.apply(Command::PageUp(2));
    assert_eq!(app.preview.page(), Some((0, 3)));
    assert!(app.message.is_none());
    let _ = app.apply(Command::PageUp(1));
    assert_eq!(message(&app), "No previous page");
    // The cursor stays on the document while turning pages.
    assert_eq!(selected_name(&app), "b.pdf");
    assert!(matches!(app.mode, Mode::Preview));

    // `j` / `k` go on stepping between files; a document opens on its
    // first page again.
    let _ = app.apply(Command::PageDown(2));
    let _ = app.apply(Command::MoveUp(1));
    assert_eq!(shown(&app), "a.png");
    app.message = None;
    // Images have no pages: nothing happens.
    let _ = app.apply(Command::PageDown(1));
    assert!(app.message.is_none());
    assert_eq!(selected_name(&app), "a.png");
    let _ = app.apply(Command::MoveDown(1));
    assert_eq!(shown(&app), "b.pdf");
    app.preview.wait_idle();
    assert_eq!(app.preview.page(), Some((0, 3)));
}

#[test]
fn office_documents_are_not_prefetched() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["a.png", "b.pptx", "c.pdf", "d.docx", "e.mp4"] {
        fs::write(tmp.path().join(name), "x").unwrap();
    }
    let app = app_in(tmp.path());
    let names: Vec<String> = prefetch_paths(&app.left, (0..5).collect())
        .iter()
        .map(|p| p.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["a.png", "c.pdf", "e.mp4"]);
}

/// Move the cursor onto `name` with `P` on (syncing as each draw does).
fn cursor_to(app: &mut App, name: &str) {
    while selected_name(app) != name {
        let _ = app.apply(Command::MoveDown(1));
        app.sync_text_preview();
    }
}

fn pane_text_title(app: &App) -> Option<String> {
    match app.text.preview.as_ref().map(|p| &p.content) {
        Some(PreviewContent::Text(doc)) => Some(doc.title.clone()),
        _ => None,
    }
}

#[test]
fn pane_preview_shows_images_and_videos_and_prefetches_around_the_cursor() {
    let tmp = media_dir();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::ToggleTextPreview);
    cursor_to(&mut app, "c.mp4");
    assert!(app.pane_preview_shows_media());
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(wanted(&app), ["c.mp4", "e.jpg", "a.png"]);
    cursor_to(&mut app, "e.jpg");
    assert_eq!(shown(&app), "e.jpg");
}

#[test]
fn pane_preview_drops_the_image_when_the_cursor_leaves_it() {
    let tmp = media_dir();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::ToggleTextPreview);
    // dir.png is a folder: not an image.
    assert!(!app.pane_preview_shows_media());
    cursor_to(&mut app, "a.png");
    assert!(app.pane_preview_shows_media());
    assert_eq!(shown(&app), "a.png");
    cursor_to(&mut app, "b.txt");
    assert!(!app.pane_preview_shows_media());
    assert_eq!(app.preview.current(), None);
    assert!(!app.preview.busy());
    assert_eq!(pane_text_title(&app).as_deref(), Some("b.txt"));
    cursor_to(&mut app, "c.mp4");
    assert_eq!(shown(&app), "c.mp4");
    cursor_to(&mut app, "d.md");
    assert_eq!(app.preview.current(), None);
    assert_eq!(pane_text_title(&app).as_deref(), Some("d.md"));
}

#[test]
fn gallery_from_the_pane_preview_returns_to_it() {
    let tmp = media_dir();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::ToggleTextPreview);
    cursor_to(&mut app, "a.png");
    let _ = app.apply(Command::Open);
    assert!(matches!(app.mode, Mode::Preview));
    let _ = app.apply(Command::MoveDown(1));
    app.sync_text_preview();
    assert_eq!(shown(&app), "c.mp4");
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));
    app.sync_text_preview();
    // The pane preview goes on showing the entry under the cursor.
    assert!(app.pane_preview_shows_media());
    assert_eq!(shown(&app), "c.mp4");
    let _ = app.apply(Command::ToggleTextPreview);
    assert!(app.text.preview.is_none());
    assert_eq!(app.preview.current(), None);
}

#[test]
fn r_and_capital_r_turn_the_previewed_image_until_it_is_left() {
    let tmp = media_dir();
    let mut app = app_in(tmp.path());
    // Not in the file list: `r` there is rename.
    cursor_to(&mut app, "a.png");
    let _ = app.apply(Command::RotateRight);
    assert_eq!(app.preview.turns(), 0);

    preview_on(&mut app, "a.png");
    let _ = app.apply(Command::RotateRight);
    assert_eq!(app.preview.turns(), 1);
    let _ = app.apply(Command::RotateRight);
    let _ = app.apply(Command::RotateLeft);
    assert_eq!(app.preview.turns(), 1);
    // Over the whole screen it stays turned.
    let _ = app.apply(Command::ToggleFullscreen);
    assert_eq!(app.preview.turns(), 1);
    let _ = app.apply(Command::ToggleFullscreen);
    // The next image is upright, and so is coming back.
    let _ = app.apply(Command::MoveDown(1)); // c.mp4
    assert_eq!(app.preview.turns(), 0);
    // A video is not turned.
    let _ = app.apply(Command::RotateRight);
    assert_eq!(app.preview.turns(), 0);
    assert_eq!(message(&app), "Only images can be rotated");
    let _ = app.apply(Command::MoveUp(1)); // a.png
    assert_eq!(shown(&app), "a.png");
    assert_eq!(app.preview.turns(), 0);
    // Closed and opened again: upright.
    let _ = app.apply(Command::RotateLeft);
    assert_eq!(app.preview.turns(), 3);
    let _ = app.apply(Command::Back);
    preview_on(&mut app, "a.png");
    assert_eq!(app.preview.turns(), 0);
}

/// A dir with the decodable images `a.png`, `b.png` and the text `c.txt`.
fn png_dir() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["a.png", "b.png"] {
        image::DynamicImage::new_rgb8(64, 32)
            .save(tmp.path().join(name))
            .unwrap();
    }
    fs::write(tmp.path().join("c.txt"), "c").unwrap();
    tmp
}

#[test]
fn plus_and_minus_zoom_the_preview_within_its_steps() {
    use crate::zoom::LEVELS;
    let tmp = png_dir();
    let mut app = app_in(tmp.path());
    // In the file list `+` is not a zoom.
    cursor_to(&mut app, "a.png");
    let _ = app.apply(Command::ZoomIn);
    assert!(app.preview.zoom().is_whole());

    preview_on(&mut app, "a.png");
    // Nothing loaded yet: nothing to zoom.
    let _ = app.apply(Command::ZoomIn);
    assert!(app.preview.zoom().is_whole());
    assert_eq!(message(&app), "No image to zoom");
    app.preview.wait_idle();

    let _ = app.apply(Command::ZoomIn);
    assert_eq!(app.preview.zoom().label(), "×1.5");
    assert!(message(&app).starts_with("Zoom ×1.5"), "{}", message(&app));
    for _ in 0..LEVELS.len() + 3 {
        let _ = app.apply(Command::ZoomIn);
    }
    assert_eq!(app.preview.zoom().percent(), *LEVELS.last().unwrap());
    assert!(message(&app).ends_with("as far as it goes"));
    assert_eq!(app.preview.title().unwrap(), "a.png  ×8");

    let _ = app.apply(Command::ZoomOut);
    assert_eq!(app.preview.zoom().label(), "×6");
    let _ = app.apply(Command::ZoomReset);
    assert!(app.preview.zoom().is_whole());
    assert_eq!(message(&app), "Whole image");
    let _ = app.apply(Command::ZoomOut);
    assert!(app.preview.zoom().is_whole(), "not below the whole image");

    // H / J / K / L before zooming in.
    let _ = app.apply(Command::PanLeft);
    assert_eq!(message(&app), "Zoom in first (+)");
}

#[test]
fn zoom_goes_back_to_the_whole_image_on_another_file() {
    let tmp = png_dir();
    let mut app = app_in(tmp.path());
    preview_on(&mut app, "a.png");
    app.preview.wait_idle();
    let _ = app.apply(Command::ZoomIn);
    let _ = app.apply(Command::ZoomIn);
    assert!(!app.preview.zoom().is_whole());
    // The `P` pane asking again for the same file keeps it.
    let _ = app.apply(Command::MoveDown(1)); // b.png
    assert_eq!(shown(&app), "b.png");
    assert!(app.preview.zoom().is_whole());
    app.preview.wait_idle();
    let _ = app.apply(Command::ZoomIn);
    // Turned: the whole image again.
    let _ = app.apply(Command::RotateRight);
    assert!(app.preview.zoom().is_whole());
    let _ = app.apply(Command::ZoomIn);
    app.preview.wait_idle();
    let _ = app.apply(Command::ZoomIn);
    assert!(!app.preview.zoom().is_whole());
    // Closed and opened again: whole.
    let _ = app.apply(Command::Back);
    preview_on(&mut app, "b.png");
    assert!(app.preview.zoom().is_whole());
}

#[test]
fn the_p_pane_shows_the_image_upright_after_the_preview_closes() {
    let tmp = media_dir();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::ToggleTextPreview);
    cursor_to(&mut app, "a.png");
    app.sync_text_preview();
    let _ = app.apply(Command::Open);
    let _ = app.apply(Command::RotateRight);
    assert_eq!(app.preview.turns(), 1);
    let _ = app.apply(Command::Back);
    app.sync_text_preview();
    assert_eq!(shown(&app), "a.png");
    assert_eq!(app.preview.turns(), 0);
}

#[test]
fn folder_named_like_an_image_is_not_previewed() {
    let tmp = media_dir();
    let mut app = app_in(tmp.path());
    assert_eq!(selected_name(&app), "dir.png");
    let _ = app.apply(Command::Open);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(app.current_pane().current_dir(), tmp.path().join("dir.png"));
}
