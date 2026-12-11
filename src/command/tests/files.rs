use super::*;

#[test]
fn x_asks_to_move_to_trash() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::Delete(DeleteKind::Normal));
    match &app.mode {
        Mode::ConfirmDelete { items, kind } => {
            assert_eq!(items, &vec![tmp.path().join("a")]);
            assert_eq!(*kind, DeleteKind::Normal);
        }
        _ => panic!("expected the delete dialog"),
    }
}

/// Confirming `x` goes through the trash path, which reports a failure
/// and never falls back to deleting from disk. A vanished entry is used
/// so the test does not touch the real OS trash.
#[test]
fn confirm_trash_reports_failure_without_deleting() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let gone = tmp.path().join("gone");
    app.mode = Mode::ConfirmDelete {
        items: vec![gone],
        kind: DeleteKind::Normal,
    };
    let _ = app.apply(Command::ConfirmDelete);
    assert!(matches!(app.mode, Mode::Filer));
    let msg = app.message.as_ref().unwrap();
    assert_eq!(msg.level, MessageLevel::Error);
    assert!(msg.text.ends_with("(moved 0, failed 1)"), "{}", msg.text);
    assert!(tmp.path().join("a").exists());
}

#[test]
fn delete_cancel_keeps_files() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::Delete(DeleteKind::Normal));
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));
    assert!(tmp.path().join("a").exists());
    assert_eq!(app.message.as_ref().unwrap().text, "Delete cancelled");
}

#[test]
fn yank_switch_pane_and_paste() {
    let tmp = abcd();
    fs::create_dir(tmp.path().join("sub")).unwrap();
    let mut app = app_in(tmp.path());
    // Directories come first: sub, a, b, c, d.
    let _ = app.apply(Command::MoveDown(2));
    let _ = app.apply(Command::Yank);
    assert_eq!(app.clipboard.paths, vec![tmp.path().join("b")]);

    let _ = app.apply(Command::MoveRight);
    assert!(app.active == PaneType::Right);
    assert_eq!(selected_name(&app), "sub");
    let _ = app.apply(Command::Open);
    assert_eq!(app.current_pane().current_dir(), tmp.path().join("sub"));
    let _ = app.apply(Command::Paste);
    assert_eq!(fs::read_to_string(tmp.path().join("sub/b")).unwrap(), "b");

    // `l` in the right pane goes to the parent directory.
    let _ = app.apply(Command::MoveRight);
    assert_eq!(app.current_pane().current_dir(), tmp.path());
    let _ = app.apply(Command::MoveLeft);
    assert!(app.active == PaneType::Left);
}

#[test]
fn rename_edits_the_buffer_and_selects_the_new_name() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::RenameStart);
    let _ = app.apply(Command::DeleteChar);
    for c in "zz".chars() {
        let _ = app.apply(Command::InsertChar(c));
    }
    let _ = app.apply(Command::RenameCommit);
    assert!(matches!(app.mode, Mode::Filer));
    assert!(!tmp.path().join("b").exists());
    assert_eq!(fs::read_to_string(tmp.path().join("zz")).unwrap(), "b");
    assert_eq!(selected_name(&app), "zz");
}

fn harmless(text: &str) {
    assert!(!text.contains('\u{1b}'), "{text:?}");
    assert!(!text.contains('\u{202e}'), "{text:?}");
    assert!(text.contains("a?[2Jb?txt"), "{text:?}");
}

#[test]
fn rename_shows_the_names_harmlessly_and_keeps_them_elsewhere() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join(EVIL), "x").unwrap();
    let mut app = app_in(tmp.path());
    let to = format!("{EVIL}2");
    crate::actions::rename_selected(&mut app, &to);
    assert!(tmp.path().join(&to).is_file());
    // The status line is harmless; `kura msg` gets the names as they are.
    harmless(message(&app));
    let en = &app.message.as_ref().unwrap().en;
    assert_eq!(en, &format!("Renamed to {to}"));
    // The undo question keeps them too; its dialog makes them harmless
    // (`ui::tests::the_undo_question_makes_the_name_harmless`).
    let _ = app.apply(Command::Undo);
    let Mode::ConfirmUndo { question } = &app.mode else {
        panic!("no undo question");
    };
    assert!(
        question.contains(&format!("Renamed {EVIL} to {to}")),
        "{question:?}"
    );
}

#[test]
fn rename_back_changes_nothing() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::RenameStart);
    let _ = app.apply(Command::InsertChar('x'));
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));
    assert!(tmp.path().join("a").exists());
}

#[test]
fn search_jumps_to_matches() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["apple", "banana", "cherry", "grape"] {
        fs::write(tmp.path().join(name), "").unwrap();
    }
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::SearchStart);
    let _ = app.apply(Command::InsertChar('r'));
    assert_eq!(selected_name(&app), "cherry");
    let _ = app.apply(Command::SearchNext);
    assert_eq!(selected_name(&app), "grape");
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(selected_name(&app), "grape");
}

#[test]
fn angle_brackets_sync_the_folders_of_the_panes() {
    let tmp = abcd();
    let other = tempfile::tempdir().unwrap();
    fs::write(other.path().join("x"), "x").unwrap();
    let mut app = app_in(tmp.path());
    app.right.change_dir(other.path().to_path_buf()).unwrap();
    let name_at = |pane: &Pane| pane.items[pane.selected].file_name().to_owned();

    // `>` sends the left folder to the right pane, with the cursor on
    // the same entry; the focus stays.
    let _ = app.apply(Command::MoveDown(2));
    let _ = app.apply(Command::SyncToOther);
    assert!(matches!(app.active, PaneType::Left));
    assert_eq!(app.right.current_dir(), tmp.path());
    assert_eq!(name_at(&app.right), "c");
    assert_eq!(selected_name(&app), "c");
    for cmd in [Command::SyncToOther, Command::SyncFromOther] {
        app.message = None;
        let _ = app.apply(cmd);
        assert_eq!(message(&app), "Already in the same directory");
    }

    // The move is in the folder history: `Ctrl-o` goes back.
    app.switch_pane();
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(app.right.current_dir(), other.path());

    // `<` takes the left folder into the right pane.
    let _ = app.apply(Command::MoveLeft); // focus the left pane
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::MoveRight);
    assert!(matches!(app.active, PaneType::Right));
    let _ = app.apply(Command::SyncFromOther);
    assert!(matches!(app.active, PaneType::Right));
    assert_eq!(app.right.current_dir(), tmp.path());
    assert_eq!(selected_name(&app), "d");
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(app.right.current_dir(), other.path());

    // An entry the moving pane does not list puts its cursor first.
    fs::write(tmp.path().join(".h"), "").unwrap();
    app.left.refresh().unwrap();
    app.left.selected = 0;
    assert_eq!(name_at(&app.left), ".h");
    app.right.hiding = crate::app::Hiding::All;
    let _ = app.apply(Command::SyncFromOther);
    assert_eq!(app.right.current_dir(), tmp.path());
    assert_eq!(app.right.selected, 0);
    assert_eq!(selected_name(&app), "a");
}

#[test]
fn angle_brackets_report_a_folder_that_cannot_be_read() {
    let tmp = abcd();
    let other = tempfile::tempdir().unwrap();
    let gone = other.path().join("gone");
    fs::create_dir(&gone).unwrap();
    let mut app = app_in(tmp.path());
    app.right.change_dir(gone.clone()).unwrap();
    fs::remove_dir(&gone).unwrap();
    let _ = app.apply(Command::SyncFromOther);
    assert!(app.message.as_ref().unwrap().level == MessageLevel::Error);
    assert!(message(&app).contains("gone"), "{}", message(&app));
    assert_eq!(app.left.current_dir(), tmp.path());
    assert_eq!(app.right.current_dir(), gone);
}

#[test]
fn c_to_the_same_local_folder_is_refused() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::CopyToOther);
    assert_eq!(message(&app), "Source and destination are the same");
    let _ = app.apply(Command::MoveToOther);
    assert_eq!(message(&app), "Source and destination are the same");
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 4);
}

#[test]
fn paste_keeps_cursor_and_marks() {
    let tmp = abcd();
    let src = tempfile::tempdir().unwrap();
    fs::write(src.path().join("0new"), "n").unwrap();
    let mut app = app_in(tmp.path());
    app.clipboard.paths = vec![src.path().join("0new")];
    let _ = app.apply(Command::MoveDown(1)); // b
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::MoveDown(1)); // c
    let _ = app.apply(Command::Paste);
    assert_eq!(names(&app), ["0new", "a", "b", "c", "d"]);
    assert_eq!(selected_name(&app), "c");
    assert_eq!(marked(&app), vec![2]);
}

#[test]
fn delete_moves_cursor_to_the_next_row() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::MoveDown(1)); // b
    let _ = app.apply(Command::Delete(DeleteKind::Normal));
    let _ = app.apply(Command::ConfirmDelete);
    assert_eq!(names(&app), ["a", "c", "d"]);
    assert_eq!(selected_name(&app), "c");
}

#[test]
fn dirs_first_is_on_by_default_and_toggles_from_the_sort_menu() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("a"), "").unwrap();
    fs::create_dir(tmp.path().join("b")).unwrap();
    fs::write(tmp.path().join("c"), "").unwrap();
    fs::create_dir(tmp.path().join("d")).unwrap();
    let mut app = app_in(tmp.path());
    assert!(app.current_pane().dirs_first);
    assert!(app.left.dirs_first && app.right.dirs_first);
    assert_eq!(names(&app), ["b", "d", "a", "c"]);

    // Toggle off; the cursor stays on "c".
    let _ = app.apply(Command::GoBottom); // c
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::MoveUp(1));
    let _ = app.apply(Command::SortConfirm);
    assert!(!app.current_pane().dirs_first);
    assert_eq!(names(&app), ["a", "b", "c", "d"]);
    assert_eq!(selected_name(&app), "c");

    // Kept by refresh and when entering / leaving directories.
    app.current_pane_mut().refresh().unwrap();
    assert_eq!(names(&app), ["a", "b", "c", "d"]);
    let _ = app.apply(Command::MoveUp(1)); // b
    let _ = app.apply(Command::Open);
    assert_eq!(app.current_pane().current_dir(), tmp.path().join("b"));
    let _ = app.apply(Command::MoveLeft);
    assert_eq!(names(&app), ["a", "b", "c", "d"]);

    // Toggle back on.
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::MoveUp(1));
    let _ = app.apply(Command::SortConfirm);
    assert_eq!(names(&app), ["b", "d", "a", "c"]);
}

#[test]
fn viewer_scrolls_and_closes() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("t.txt"), "1\n2\n3\n4\n5\n").unwrap();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::Open);
    let _ = app.apply(Command::MoveDown(3));
    assert!(matches!(app.mode, Mode::Viewer { offset: 3, .. }));
    // Before the first draw the size is unknown: the draw clamps.
    let _ = app.apply(Command::GoBottom);
    assert!(matches!(
        app.mode,
        Mode::Viewer {
            offset: usize::MAX,
            ..
        }
    ));
    // 5 rows on a screen of 3: the last page starts at row 2.
    app.text.viewer_size = Some((20, 3));
    let _ = app.apply(Command::GoBottom);
    assert!(matches!(app.mode, Mode::Viewer { offset: 2, .. }));
    let _ = app.apply(Command::GoTop);
    assert!(matches!(app.mode, Mode::Viewer { offset: 0, .. }));
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));
}
