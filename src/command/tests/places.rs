use super::*;

/// A temp dir with `a`, `sub/x`, `sub/y`, `sub/.hidden`; canonical path.
fn tree() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    fs::write(root.join("a"), "a").unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    for name in ["x", "y", ".hidden"] {
        fs::write(root.join("sub").join(name), name).unwrap();
    }
    (tmp, root)
}

#[test]
fn reveal_goes_to_the_parent_and_selects_the_entry() {
    let (_tmp, root) = tree();
    let mut app = app_in(&root);
    assert!(app.apply(Command::Reveal(root.join("sub/y"))).is_continue());
    assert_eq!(app.current_pane().current_dir(), root.join("sub"));
    assert_eq!(selected_name(&app), "y");
    assert!(app.message.is_none());
    // A directory is selected in its parent, not entered.
    let _ = app.apply(Command::Reveal(root.join("sub")));
    assert_eq!(app.current_pane().current_dir(), root);
    assert_eq!(selected_name(&app), "sub");
    // Only the active pane moves.
    assert_eq!(app.right.current_dir(), root);
    app.switch_pane();
    let _ = app.apply(Command::Reveal(root.join("sub/x")));
    assert_eq!(app.right.current_dir(), root.join("sub"));
    assert_eq!(app.left.current_dir(), root);
}

#[test]
fn reveal_in_the_shown_directory_keeps_the_marks() {
    let tmp = abcd();
    let dir = tmp.path().canonicalize().unwrap();
    let mut app = app_in(&dir);
    let _ = app.apply(Command::ToggleMark); // a
    let _ = app.apply(Command::Reveal(dir.join("c")));
    assert_eq!(selected_name(&app), "c");
    assert_eq!(marked(&app), vec![0]);
}

#[test]
fn reveal_reports_missing_and_filtered_entries() {
    let (_tmp, root) = tree();
    let mut app = app_in(&root);
    let _ = app.apply(Command::Reveal(root.join("sub/missing")));
    assert_eq!(app.current_pane().current_dir(), root);
    assert_eq!(app.message.as_ref().unwrap().level, MessageLevel::Error);

    let _ = app.apply(Command::ToggleHidden);
    let _ = app.apply(Command::ToggleHidden);
    let _ = app.apply(Command::Reveal(root.join("sub/.hidden")));
    assert_eq!(app.current_pane().current_dir(), root.join("sub"));
    let msg = app.message.as_ref().unwrap();
    assert_eq!(msg.level, MessageLevel::Error);
    assert_eq!(msg.text, "Hidden by a filter: .hidden");
}

#[test]
fn change_dir_moves_the_active_pane() {
    let (_tmp, root) = tree();
    let mut app = app_in(&root);
    let _ = app.apply(Command::ChangeDir(root.join("sub")));
    assert_eq!(app.current_pane().current_dir(), root.join("sub"));
    assert_eq!(app.current_pane().selected, 0);
    assert!(app.message.is_none());
    // A file or a missing path leaves the pane where it is.
    let _ = app.apply(Command::ChangeDir(root.join("a")));
    assert_eq!(app.current_pane().current_dir(), root.join("sub"));
    assert_eq!(app.message.as_ref().unwrap().level, MessageLevel::Error);
    app.message = None;
    let _ = app.apply(Command::ChangeDir(root.join("nope")));
    assert_eq!(app.current_pane().current_dir(), root.join("sub"));
    assert!(app.message.is_some());
}

#[test]
fn external_commands_close_views_but_not_prompts() {
    let (_tmp, root) = tree();
    let mut app = app_in(&root);
    // The text viewer is closed.
    let _ = app.apply(Command::Open); // a (files come after dirs: sub, a)
    let _ = app.apply(Command::GoBottom);
    let _ = app.apply(Command::Open);
    assert!(matches!(app.mode, Mode::Viewer { .. }));
    let _ = app.apply(Command::Reveal(root.join("sub/x")));
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(selected_name(&app), "x");
    // So is the sort menu.
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::ChangeDir(root.clone()));
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(app.current_pane().current_dir(), root);
    // A search in progress is kept and the command refused.
    let _ = app.apply(Command::SearchStart);
    let _ = app.apply(Command::InsertChar('s'));
    let _ = app.apply(Command::ChangeDir(root.join("sub")));
    assert!(matches!(&app.mode, Mode::Search { query } if query == "s"));
    assert_eq!(app.current_pane().current_dir(), root);
    assert_eq!(
        app.message.as_ref().unwrap().text,
        "Cannot cd: finish the current prompt first"
    );
    let _ = app.apply(Command::Back);
    // So is a delete confirmation.
    let _ = app.apply(Command::Delete(DeleteKind::Normal));
    let _ = app.apply(Command::Reveal(root.join("sub/x")));
    assert!(matches!(app.mode, Mode::ConfirmDelete { .. }));
    assert_eq!(app.current_pane().current_dir(), root);
}

#[test]
fn external_commands_report_the_status_line_error() {
    let (_tmp, root) = tree();
    let mut app = app_in(&root);
    app.notify_error("old message");
    assert_eq!(
        app.apply_external(Command::Reveal(root.join("sub/x"))),
        Ok(())
    );
    assert!(app.message.is_none());
    assert_eq!(selected_name(&app), "x");
    assert!(app
        .apply_external(Command::ChangeDir(root.join("a")))
        .is_err());
    let _ = app.apply(Command::SearchStart);
    assert_eq!(
        app.apply_external(Command::ChangeDir(root.clone())),
        Err("Cannot cd: finish the current prompt first".into())
    );
}

#[test]
fn quit_breaks() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    assert!(app.apply(Command::Quit).is_break());
    assert!(app.apply(Command::MoveDown(1)).is_continue());
}

/// Directories `a`, `b`, `c` in a temp dir.
fn three_dirs() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["a", "b", "c"] {
        fs::create_dir(tmp.path().join(name)).unwrap();
    }
    tmp
}

fn history_rows(app: &App) -> Vec<(PathBuf, bool)> {
    let Mode::Dirs { items, .. } = &app.mode else {
        panic!("history list expected");
    };
    items
        .iter()
        .map(|r| {
            let now = std::time::Instant::now();
            let gone = app.dir_presence(&r.location, now) == crate::dir_check::Presence::Gone;
            (r.location.path().to_path_buf(), gone)
        })
        .collect()
}

#[test]
fn ctrl_o_and_tab_go_back_and_forward_per_pane() {
    let tmp = three_dirs();
    let root = tmp.path();
    let mut app = app_in(root);
    let _ = app.apply(Command::ChangeDir(root.join("a")));
    let _ = app.apply(Command::ChangeDir(root.join("b")));
    // A refresh is not a move.
    let _ = app.apply(Command::Refresh);
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(app.left.current_dir(), root.join("a"));
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(app.left.current_dir(), root);
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(app.left.current_dir(), root);
    assert_eq!(message(&app), "No older directory");
    let _ = app.apply(Command::HistoryForward(2));
    assert_eq!(app.left.current_dir(), root.join("b"));
    let _ = app.apply(Command::HistoryForward(1));
    assert_eq!(message(&app), "No newer directory");

    // Back, then somewhere else: the newer entry (b) is dropped.
    let _ = app.apply(Command::HistoryBack(1));
    let _ = app.apply(Command::MoveLeft); // parent: root
    assert_eq!(app.left.current_dir(), root);
    let _ = app.apply(Command::HistoryForward(1));
    assert_eq!(message(&app), "No newer directory");
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(app.left.current_dir(), root.join("a"));

    // The right pane has a history of its own.
    app.switch_pane();
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(message(&app), "No older directory");
    assert_eq!(app.right.current_dir(), root);
}

#[test]
fn history_keys_do_nothing_outside_the_file_list() {
    let tmp = three_dirs();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::ChangeDir(tmp.path().join("a")));
    app.mode = Mode::Visual {
        anchor: PathBuf::new(),
    };
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(app.left.current_dir(), tmp.path().join("a"));
}

#[test]
fn the_history_list_jumps_like_back_and_forward() {
    let tmp = three_dirs();
    let root = tmp.path();
    let mut app = app_in(root);
    for d in ["a", "b", "c"] {
        let _ = app.apply(Command::ChangeDir(root.join(d)));
    }
    let _ = app.apply(Command::ToggleHistory);
    // Newest first, starting on the current directory.
    let rows: Vec<PathBuf> = history_rows(&app).into_iter().map(|r| r.0).collect();
    assert_eq!(
        rows,
        [root.join("c"), root.join("b"), root.join("a"), root.into()]
    );
    let Mode::Dirs { selected, .. } = &app.mode else {
        unreachable!()
    };
    assert_eq!(*selected, 0);
    assert_eq!(
        app.dir_list_current(crate::history::DirListKind::History, 4),
        Some(0)
    );
    let _ = app.apply(Command::MoveDown(2));
    let _ = app.apply(Command::Open);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(app.left.current_dir(), root.join("a"));
    // The newer entries are kept: Tab goes forward to b.
    let _ = app.apply(Command::HistoryForward(1));
    assert_eq!(app.left.current_dir(), root.join("b"));

    // The list opens on the current entry; H, q and Esc close it.
    let _ = app.apply(Command::ToggleHistory);
    let Mode::Dirs { selected, .. } = &app.mode else {
        panic!("history list expected");
    };
    assert_eq!(*selected, 1);
    let _ = app.apply(Command::GoBottom);
    let Mode::Dirs { selected, .. } = &app.mode else {
        unreachable!()
    };
    assert_eq!(*selected, 3);
    let _ = app.apply(Command::ToggleHistory);
    assert!(matches!(app.mode, Mode::Filer));
    let _ = app.apply(Command::ToggleHistory);
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(app.left.current_dir(), root.join("b"));
}

#[test]
fn a_folder_that_is_gone_is_dimmed_and_reports_an_error() {
    let tmp = three_dirs();
    let root = tmp.path();
    let mut app = app_in(root);
    let _ = app.apply(Command::ChangeDir(root.join("a")));
    let _ = app.apply(Command::ChangeDir(root.join("b")));
    fs::remove_dir(root.join("a")).unwrap();
    let _ = app.apply(Command::ToggleHistory);
    assert_eq!(
        history_rows(&app),
        [
            (root.join("b"), false),
            (root.join("a"), true),
            (root.to_path_buf(), false)
        ]
    );
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::Open);
    assert_eq!(app.left.current_dir(), root.join("b"));
    let msg = app.message.as_ref().unwrap();
    assert_eq!(msg.level, MessageLevel::Error);
    assert!(msg.text.ends_with(": a"), "{}", msg.text);
    // The history did not move.
    assert_eq!(app.left.history.index(), 2);
    // Ctrl-o and Tab skip it, without an error.
    app.message = None;
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(app.left.current_dir(), root);
    assert!(app.message.is_none());
    let _ = app.apply(Command::HistoryForward(1));
    assert_eq!(app.left.current_dir(), root.join("b"));

    // Only gone folders in that direction: nothing older / newer.
    let mut app = app_in(&root.join("c"));
    let _ = app.apply(Command::ChangeDir(root.join("b")));
    let _ = app.apply(Command::ChangeDir(root.into()));
    let _ = app.apply(Command::HistoryBack(2));
    assert_eq!(app.left.current_dir(), root.join("c"));
    fs::remove_dir(root.join("b")).unwrap();
    let _ = app.apply(Command::HistoryForward(1));
    assert_eq!(app.left.current_dir(), root);
    fs::remove_dir(root.join("c")).unwrap();
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(message(&app), "No older directory");
    assert_eq!(app.left.current_dir(), root);
}

#[test]
fn b_bookmarks_the_folder_and_removes_it_again() {
    let tmp = three_dirs();
    let state = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut app = app_with_bookmarks(root, state.path());
    let _ = app.apply(Command::ChangeDir(root.join("b")));
    let _ = app.apply(Command::ToggleBookmark);
    assert!(
        message(&app).starts_with("Bookmarked "),
        "{}",
        message(&app)
    );
    let _ = app.apply(Command::ChangeDir(root.join("a")));
    let _ = app.apply(Command::ToggleBookmark);
    let b = root.join("b").display().to_string();
    let a = root.join("a").display().to_string();
    assert_eq!(bookmark_file(&app), format!("{b}\n{a}\n"));
    // Again on b: removed, a stays.
    let _ = app.apply(Command::ChangeDir(root.join("b")));
    let _ = app.apply(Command::ToggleBookmark);
    assert!(message(&app).starts_with("Removed bookmark "));
    assert_eq!(bookmark_file(&app), format!("{a}\n"));
    assert!(matches!(app.mode, Mode::Filer));
}

#[test]
fn folders_under_the_home_are_saved_as_a_tilde() {
    let tmp = three_dirs();
    let state = tempfile::tempdir().unwrap();
    // Pane paths are canonical, like the home kura expands `~` to.
    let root = &tmp.path().canonicalize().unwrap();
    let mut app = app_with_bookmarks(root, state.path());
    app.homes = crate::home::home_dirs(Some(root.as_os_str()));
    let _ = app.apply(Command::ChangeDir(root.join("a")));
    let _ = app.apply(Command::ToggleBookmark);
    assert_eq!(message(&app), "Bookmarked ~/a");
    assert_eq!(bookmark_file(&app), "~/a\n");
    // A hand-written `~/b` is read as the folder, and `b` removes it.
    let file = app.bookmarks_file.clone().unwrap();
    fs::write(&file, "~/a\n~/b\n").unwrap();
    let _ = app.apply(Command::ToggleBookmarks);
    assert_eq!(
        bookmark_rows(&app),
        [(root.join("a"), false), (root.join("b"), false)]
    );
    let _ = app.apply(Command::Back);
    let _ = app.apply(Command::ChangeDir(root.join("b")));
    let _ = app.apply(Command::ToggleBookmark);
    assert_eq!(message(&app), "Removed bookmark ~/b");
    assert_eq!(bookmark_file(&app), "~/a\n");
}

#[test]
fn without_a_place_for_the_file_b_and_capital_b_report_it() {
    let tmp = three_dirs();
    let mut app = app_in(tmp.path());
    assert_eq!(app.bookmarks_file, None);
    let _ = app.apply(Command::ToggleBookmark);
    assert_eq!(message(&app), crate::bookmarks::NO_FILE.en);
    app.message = None;
    let _ = app.apply(Command::ToggleBookmarks);
    assert_eq!(message(&app), crate::bookmarks::NO_FILE.en);
    assert!(matches!(app.mode, Mode::Filer));
}

#[test]
fn the_no_bookmarks_message_names_the_key_in_effect() {
    use crate::keymap::{Key, KeyMode};
    let tmp = three_dirs();
    let state = tempfile::tempdir().unwrap();
    let mut app = app_with_bookmarks(tmp.path(), state.path());
    let key = |s| Key::parse(s).unwrap();
    app.keymap.bind(KeyMode::Filer, key("b"), None);
    app.keymap
        .bind(KeyMode::Filer, key("M"), Some(Command::ToggleBookmark));
    let _ = app.apply(Command::ToggleBookmarks);
    assert_eq!(message(&app), "No bookmarks (M adds the current folder)");
    app.keymap.bind(KeyMode::Filer, key("M"), None);
    let _ = app.apply(Command::ToggleBookmarks);
    assert_eq!(message(&app), "No bookmarks");
}

#[test]
fn the_bookmark_list_jumps_and_removes_in_the_order_added() {
    let tmp = three_dirs();
    let state = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut app = app_with_bookmarks(root, state.path());
    let _ = app.apply(Command::ToggleBookmarks);
    assert_eq!(message(&app), "No bookmarks (b adds the current folder)");
    assert!(matches!(app.mode, Mode::Filer));
    for d in ["c", "a"] {
        let _ = app.apply(Command::ChangeDir(root.join(d)));
        let _ = app.apply(Command::ToggleBookmark);
    }
    // Another kura (or the user) adds one: read when the list opens.
    let file = app.bookmarks_file.clone().unwrap();
    let text = fs::read_to_string(&file).unwrap();
    fs::write(
        &file,
        format!("{text}# note\n{}\n", root.join("b").display()),
    )
    .unwrap();

    let _ = app.apply(Command::ToggleBookmarks);
    assert_eq!(
        bookmark_rows(&app),
        [
            (root.join("c"), false),
            (root.join("a"), false),
            (root.join("b"), false)
        ]
    );
    // It opens on the current folder, marked `*`.
    let Mode::Dirs { selected, .. } = &app.mode else {
        unreachable!()
    };
    assert_eq!(*selected, 1);
    assert_eq!(
        app.dir_list_current(crate::history::DirListKind::Bookmarks, 3),
        Some(1)
    );
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::Open);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(app.left.current_dir(), root.join("b"));
    // The jump is in the history like any other move.
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(app.left.current_dir(), root.join("a"));

    // `d` removes the highlighted one from the file, keeping the note.
    let _ = app.apply(Command::ToggleBookmarks);
    let _ = app.apply(Command::GoTop);
    let _ = app.apply(Command::RemoveBookmark);
    assert!(message(&app).starts_with("Removed bookmark "));
    assert_eq!(
        bookmark_rows(&app),
        [(root.join("a"), false), (root.join("b"), false)]
    );
    assert_eq!(
        bookmark_file(&app),
        format!(
            "{}\n# note\n{}\n",
            root.join("a").display(),
            root.join("b").display()
        )
    );
    // The last row removed: the cursor stays on the new last row.
    let _ = app.apply(Command::GoBottom);
    let _ = app.apply(Command::RemoveBookmark);
    let _ = app.apply(Command::RemoveBookmark);
    assert!(bookmark_rows(&app).is_empty());
    let _ = app.apply(Command::RemoveBookmark); // nothing left
    assert_eq!(bookmark_file(&app), "# note\n");
    // B closes it.
    let _ = app.apply(Command::ToggleBookmarks);
    assert!(matches!(app.mode, Mode::Filer));
}

#[test]
fn a_bookmarked_folder_that_is_gone_is_dimmed_and_reports_an_error() {
    let tmp = three_dirs();
    let state = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut app = app_with_bookmarks(root, state.path());
    let _ = app.apply(Command::ChangeDir(root.join("a")));
    let _ = app.apply(Command::ToggleBookmark);
    let _ = app.apply(Command::ChangeDir(root.into()));
    fs::remove_dir(root.join("a")).unwrap();
    let _ = app.apply(Command::ToggleBookmarks);
    assert_eq!(bookmark_rows(&app), [(root.join("a"), true)]);
    let _ = app.apply(Command::Open);
    assert_eq!(app.left.current_dir(), root);
    let msg = app.message.as_ref().unwrap();
    assert_eq!(msg.level, MessageLevel::Error);
    assert!(msg.text.ends_with(": a"), "{}", msg.text);
}

#[test]
fn remove_bookmark_does_nothing_in_the_history_list() {
    let tmp = three_dirs();
    let state = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mut app = app_with_bookmarks(root, state.path());
    let _ = app.apply(Command::ToggleBookmark);
    let before = bookmark_file(&app);
    let _ = app.apply(Command::ToggleHistory);
    let _ = app.apply(Command::RemoveBookmark);
    assert_eq!(bookmark_file(&app), before);
    assert!(matches!(app.mode, Mode::Dirs { .. }));
}
