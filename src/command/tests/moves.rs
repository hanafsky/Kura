use super::*;

#[test]
fn a_click_switches_the_pane_and_moves_the_cursor() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::ClickPane {
        pane: PaneType::Right,
        row: Some(2),
    });
    assert_eq!(app.active, PaneType::Right);
    assert_eq!(selected_name(&app), "c");
    assert_eq!(app.left.selected, 0);
    // Past the last entry: the last one.
    let _ = app.apply(Command::ClickPane {
        pane: PaneType::Right,
        row: Some(99),
    });
    assert_eq!(selected_name(&app), "d");
    // Below the entries: only the pane.
    let _ = app.apply(Command::ClickPane {
        pane: PaneType::Left,
        row: None,
    });
    assert_eq!(app.active, PaneType::Left);
    assert_eq!(selected_name(&app), "a");
    // Not in a Visual selection.
    let _ = app.apply(Command::VisualStart);
    let _ = app.apply(Command::ClickPane {
        pane: PaneType::Right,
        row: Some(1),
    });
    assert_eq!(app.active, PaneType::Left);
}

#[test]
fn the_wheel_moves_the_pane_under_it() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let wheel = |pane, down| Command::ScrollPane {
        pane,
        rows: 3,
        down,
    };
    let _ = app.apply(wheel(PaneType::Right, true));
    assert_eq!(app.active, PaneType::Left);
    assert_eq!(app.right.selected, 3);
    assert_eq!(app.left.selected, 0);
    let _ = app.apply(wheel(PaneType::Right, true));
    assert_eq!(app.right.selected, 3);
    let _ = app.apply(wheel(PaneType::Right, false));
    assert_eq!(app.right.selected, 0);
    let _ = app.apply(wheel(PaneType::Left, true));
    assert_eq!(selected_name(&app), "d");
}

#[test]
fn a_click_chooses_the_row_of_a_list() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    app.mode = Mode::Compare { selected: 0 };
    let _ = app.apply(Command::SelectRow(2));
    assert!(matches!(app.mode, Mode::Compare { selected: 2 }));
    let _ = app.apply(Command::SelectRow(99));
    assert!(matches!(app.mode, Mode::Compare { selected } if selected == CompareBy::ALL.len() - 1));
    app.mode = Mode::Sort { selected: 3 };
    let _ = app.apply(Command::SelectRow(1));
    assert!(matches!(app.mode, Mode::Sort { selected: 1 }));
    app.mode = Mode::Hosts {
        items: vec!["h1".into(), "h2".into()],
        selected: 0,
    };
    // Row 0 is the local disk.
    let _ = app.apply(Command::SelectRow(2));
    assert!(matches!(app.mode, Mode::Hosts { selected: 2, .. }));
    // Elsewhere it does nothing.
    app.mode = Mode::Filer;
    let _ = app.apply(Command::SelectRow(2));
    assert_eq!(selected_name(&app), "a");
}

#[test]
fn help_lists_the_keys_and_goes_back() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::MoveDown(2));
    let _ = app.apply(Command::Help);
    let Mode::Help { of, rows, .. } = &app.mode else {
        panic!("no help");
    };
    assert_eq!(*of, crate::keymap::KeyMode::Filer);
    assert!(rows.iter().any(|r| r.action == "copy_to_other"));
    let len = rows.len();
    let _ = app.apply(Command::MoveDown(3));
    let _ = app.apply(Command::GoBottom);
    assert!(matches!(app.mode, Mode::Help { selected, .. } if selected == len - 1));
    let _ = app.apply(Command::MoveDown(1));
    assert!(matches!(app.mode, Mode::Help { selected, .. } if selected == len - 1));
    let _ = app.apply(Command::GoTop);
    assert!(matches!(app.mode, Mode::Help { selected: 0, .. }));
    // Keys of other modes do nothing here.
    let _ = app.apply(Command::Delete(DeleteKind::Normal));
    assert!(matches!(app.mode, Mode::Help { .. }));
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(selected_name(&app), "c");
}

#[test]
fn open_editor_requests_the_entry_under_the_cursor() {
    let tmp = abcd();
    fs::create_dir(tmp.path().join("dir")).unwrap();
    let mut app = app_in(tmp.path());
    // Directories are listed first: the cursor starts on "dir", which
    // is opened in the editor too (e.g. Vim's netrw).
    assert!(app.apply(Command::OpenEditor).is_continue());
    assert_eq!(app.pending.edit, Some(tmp.path().join("dir")));
    app.pending.edit = None;
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::OpenEditor);
    assert_eq!(app.pending.edit, Some(tmp.path().join("a")));
}

#[test]
fn agent_changes_list_pages_and_ends() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = app_in(tmp.path());
    app.mode = Mode::Changes {
        items: (0..20).map(|i| PathBuf::from(format!("/f{i}"))).collect(),
        selected: 0,
    };
    let selected = |app: &App| match &app.mode {
        Mode::Changes { selected, .. } => *selected,
        _ => panic!("not in the list"),
    };
    // Before the first draw the page size is unknown.
    let _ = app.apply(Command::PageDown(1));
    assert_eq!(selected(&app), 0);
    app.layout.list_height = Some(6);
    let _ = app.apply(Command::PageDown(2));
    assert_eq!(selected(&app), 12);
    let _ = app.apply(Command::PageDown(1));
    assert_eq!(selected(&app), 18);
    let _ = app.apply(Command::PageDown(1));
    assert_eq!(selected(&app), 19);
    let _ = app.apply(Command::PageUp(1));
    assert_eq!(selected(&app), 13);
    let _ = app.apply(Command::GoTop);
    assert_eq!(selected(&app), 0);
    let _ = app.apply(Command::GoBottom);
    assert_eq!(selected(&app), 19);
}

#[test]
fn visual_moves_extend_the_range() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::VisualStart);
    let _ = app.apply(Command::MoveDown(2));
    assert_eq!(app.current_pane().marked.len(), 3);
    let _ = app.apply(Command::MoveUp(1));
    assert_eq!(app.current_pane().marked.len(), 2);
}
