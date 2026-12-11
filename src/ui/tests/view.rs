use super::*;

#[test]
fn viewer_go_bottom_puts_the_last_wrapped_row_at_the_bottom() {
    let tmp = tempfile::tempdir().unwrap();
    let long = "あいうえおかきくけこ".repeat(6);
    std::fs::write(tmp.path().join("t.txt"), format!("{long}\nLAST\n")).unwrap();
    let mut app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().to_path_buf(),
    )
    .unwrap();
    let _ = app.apply(crate::command::Command::Open);
    let _ = app.apply(crate::command::Command::GoBottom);
    // Header, viewer border, 4 text rows, border, status line.
    let rows = full_screen(&mut app, 24, 8);
    assert!(rows[5].contains("LAST"), "{rows:#?}");
    assert!(!rows[4].contains("LAST"));
    let Mode::Viewer { offset, doc, .. } = &app.mode else {
        panic!("not in the viewer");
    };
    // The draw kept the offset it showed, for `k` to start from.
    assert_eq!(app.text.viewer_size, Some((22, 4)));
    assert_eq!(*offset, text_view::max_offset(doc, 22, 4));
    // A wider terminal has fewer rows: the offset follows it.
    let rows = full_screen(&mut app, 60, 8);
    assert!(rows[5].contains("LAST"), "{rows:#?}");
    let Mode::Viewer { offset, doc, .. } = &app.mode else {
        panic!("not in the viewer");
    };
    assert_eq!(*offset, text_view::max_offset(doc, 58, 4));
}

/// The viewer on a 24-column screen with the last row at the bottom,
/// for the resize tests below.
fn viewer_on_long_text(rows: usize) -> App {
    let tmp = tempfile::tempdir().unwrap();
    let long = "あいうえおかきくけこ".repeat(6);
    let text = format!("{}LAST\n", format!("{long}\n").repeat(rows));
    std::fs::write(tmp.path().join("t.txt"), text).unwrap();
    let mut app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().to_path_buf(),
    )
    .unwrap();
    let _ = app.apply(crate::command::Command::Open);
    app
}

#[test]
fn viewer_stays_at_the_end_when_the_terminal_gets_narrower() {
    use crate::command::Command;
    // `G` on a wide screen, then narrower: more rows, still at the end.
    let mut app = viewer_on_long_text(3);
    full_screen(&mut app, 60, 8);
    let _ = app.apply(Command::GoBottom);
    assert!(full_screen(&mut app, 60, 8)[5].contains("LAST"));
    let rows = full_screen(&mut app, 24, 8);
    assert!(rows[5].contains("LAST"), "{rows:#?}");
    // And wider again.
    assert!(full_screen(&mut app, 60, 8)[5].contains("LAST"));

    // Reaching the end with `j` (or a page down) does the same.
    let mut app = viewer_on_long_text(3);
    full_screen(&mut app, 60, 8);
    let Mode::Viewer { doc, .. } = &app.mode else {
        panic!("not in the viewer");
    };
    let max = text_view::max_offset(doc, 58, 4);
    for _ in 0..max - 1 {
        let _ = app.apply(Command::MoveDown(1));
    }
    assert!(!full_screen(&mut app, 60, 8)[5].contains("LAST"));
    let _ = app.apply(Command::MoveDown(1));
    assert!(full_screen(&mut app, 60, 8)[5].contains("LAST"));
    let rows = full_screen(&mut app, 24, 8);
    assert!(rows[5].contains("LAST"), "{rows:#?}");
    let _ = app.apply(Command::PageUp(1));
    full_screen(&mut app, 60, 8);
    let _ = app.apply(Command::PageDown(1));
    assert!(full_screen(&mut app, 60, 8)[5].contains("LAST"));
    assert!(full_screen(&mut app, 24, 8)[5].contains("LAST"));

    // After `k` it no longer follows the end.
    let mut app = viewer_on_long_text(3);
    full_screen(&mut app, 60, 8);
    let _ = app.apply(Command::GoBottom);
    full_screen(&mut app, 60, 8);
    let _ = app.apply(Command::MoveUp(1));
    let shows_last = |rows: Vec<String>| rows.iter().any(|r| r.contains("LAST"));
    assert!(!shows_last(full_screen(&mut app, 60, 8)));
    let Mode::Viewer { offset, .. } = &app.mode else {
        panic!("not in the viewer");
    };
    let before = *offset;
    assert!(!shows_last(full_screen(&mut app, 24, 8)));
    let Mode::Viewer { offset, .. } = &app.mode else {
        panic!("not in the viewer");
    };
    assert_eq!(*offset, before);
}

/// The right half of the screen (the preview, with the left pane active).
fn screen(app: &mut App, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| ui(f, app)).unwrap();
    let buf = term.backend().buffer();
    (0..h)
        .map(|y| (w / 2..w).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn pane_preview_draws_images_then_text_without_leftovers() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("a.png"), "").unwrap();
    std::fs::write(tmp.path().join("b.txt"), "hello text\n").unwrap();
    let mut app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().to_path_buf(),
    )
    .unwrap();
    app.toggle_text_preview();
    let s = screen(&mut app, 80, 12);
    assert!(s.contains(" a.png "));
    assert!(s.contains("Loading…") || s.contains("Cannot decode"));
    assert!(s.contains("P: close preview"));
    app.current_pane_mut().selected = 1;
    let s = screen(&mut app, 80, 12);
    assert!(s.contains(" b.txt "));
    assert!(s.contains("hello text"));
    assert!(!s.contains("Loading…"));
    assert!(!s.contains(" a.png "));
}

#[test]
fn the_cell_size_note_goes_first_only_while_images_are_half_blocks() {
    // #242: Kitty with a guessed cell size is not a problem to fix, and
    // a herdr popup is never resized: the keys come first, as usual.
    let tmp = tempfile::tempdir().unwrap();
    let footer = |picker, info: String, retry| {
        let mut app = App::with_dir(picker, tmp.path().to_path_buf()).unwrap();
        app.mode = Mode::Preview;
        app.graphics_info = info;
        app.graphics_retry = retry;
        let mut term = Terminal::new(TestBackend::new(200, 12)).unwrap();
        term.draw(|f| ui(f, &mut app)).unwrap();
        let buf = term.backend().buffer();
        (0..200).map(|x| buf[(x, 10)].symbol()).collect::<String>()
    };
    let (picker, info, retry) = crate::graphics::detected_in_a_herdr_plugin_pane();
    let guessed = footer(picker, info, retry.clone());
    assert!(guessed.starts_with("j/k: next/prev"), "{guessed}");
    assert!(
        guessed.contains("[Kitty 8x16px (cell size guessed"),
        "{guessed}"
    );

    let stuck = footer(
        ratatui_image::picker::Picker::halfblocks(),
        "Halfblocks: no cell size".into(),
        retry,
    );
    assert!(stuck.starts_with("[Halfblocks: no cell size]"), "{stuck}");
}

#[test]
fn hints_follow_the_keys_of_the_config_file() {
    use crate::command::Command;
    use crate::keymap::{Key, KeyMode};
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("b.txt"), "hello text\n").unwrap();
    let mut app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().to_path_buf(),
    )
    .unwrap();
    let key = |s| Key::parse(s).unwrap();
    app.keymap.bind(KeyMode::Filer, key("P"), None);
    app.keymap
        .bind(KeyMode::Filer, key("F2"), Some(Command::ToggleTextPreview));
    app.keymap.bind(KeyMode::Preview, key("o"), None);
    app.keymap
        .bind(KeyMode::Preview, key("x"), Some(Command::OpenExternal));
    app.toggle_text_preview();
    let s = screen(&mut app, 80, 12);
    assert!(s.contains("F2: close preview"), "{s}");
    assert!(!s.contains("P: close"), "{s}");

    app.mode = Mode::Preview;
    app.graphics_info = "Kitty 12x32px".into();
    let mut term = Terminal::new(TestBackend::new(120, 12)).unwrap();
    term.draw(|f| ui(f, &mut app)).unwrap();
    let buf = term.backend().buffer();
    let footer: String = (0..120).map(|x| buf[(x, 10)].symbol()).collect();
    assert_eq!(
        footer.trim_end(),
        "j/k: next/prev   Enter/Esc/q: close preview   f: full screen   a: red pen   x: open in default app   [Kitty 12x32px]"
    );
}
