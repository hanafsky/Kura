use super::*;

#[test]
fn help_shows_the_config_keys_of_the_mode_it_was_opened_from() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    app.keymap.bind(
        crate::keymap::KeyMode::Viewer,
        crate::keymap::Key::parse("space").unwrap(),
        Some(Command::PageDown(1)),
    );
    app.mode = Mode::Viewer {
        doc: crate::text_view::TextDoc::plain("x".into(), "x"),
        offset: 0,
        at_end: false,
        diff: false,
    };
    let _ = app.apply(Command::Help);
    let Mode::Help { of, rows, .. } = &app.mode else {
        panic!("no help");
    };
    assert_eq!(*of, crate::keymap::KeyMode::Viewer);
    let page = rows.iter().find(|r| r.action == "page_down").unwrap();
    assert!(page.keys.ends_with("space"), "{}", page.keys);
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Viewer { diff: false, .. }));
}

#[test]
fn dialogs_and_prompts_have_no_help() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    app.mode = Mode::Search {
        query: String::new(),
    };
    let _ = app.apply(Command::Help);
    assert!(matches!(app.mode, Mode::Search { .. }));
}

#[test]
fn external_cd_closes_the_help() {
    let tmp = abcd();
    fs::create_dir(tmp.path().join("sub")).unwrap();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::ToggleHistory);
    let _ = app.apply(Command::Help);
    assert!(matches!(app.mode, Mode::Help { .. }));
    let sub = tmp.path().join("sub").canonicalize().unwrap();
    assert_eq!(app.apply_external(Command::ChangeDir(sub.clone())), Ok(()));
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(app.current_pane().local_dir(), Some(sub.as_path()));
}

#[test]
fn move_down_and_up_clamp_to_the_list() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::MoveDown(2));
    assert_eq!(selected_name(&app), "c");
    let _ = app.apply(Command::MoveDown(10));
    assert_eq!(selected_name(&app), "d");
    let _ = app.apply(Command::MoveUp(1));
    assert_eq!(selected_name(&app), "c");
    let _ = app.apply(Command::GoTop);
    assert_eq!(selected_name(&app), "a");
    let _ = app.apply(Command::GoBottom);
    assert_eq!(selected_name(&app), "d");
}

#[test]
fn visual_selection_marks_the_range_and_survives_back() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::VisualStart);
    assert!(matches!(&app.mode, Mode::Visual { anchor } if *anchor == tmp.path().join("b")));
    let _ = app.apply(Command::MoveDown(2));
    assert_eq!(marked(&app), vec![1, 2, 3]);
    let _ = app.apply(Command::MoveUp(3));
    assert_eq!(marked(&app), vec![0, 1]);
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(marked(&app), vec![0, 1]);
}
