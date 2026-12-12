use super::*;

#[test]
fn sort_keeps_cursor_and_marks_on_the_same_files() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("a"), "xx").unwrap();
    fs::write(tmp.path().join("b"), "x").unwrap();
    fs::write(tmp.path().join("c"), "xxx").unwrap();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::ToggleMark); // a
    let _ = app.apply(Command::MoveDown(1)); // b
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::MoveDown(2));
    let _ = app.apply(Command::SortConfirm); // File size
    assert_eq!(names(&app), ["c", "a", "b"]);
    assert_eq!(selected_name(&app), "b");
    assert_eq!(marked(&app), vec![1]); // still "a"
}

#[test]
fn refresh_keeps_sort_cursor_and_marks_after_external_changes() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("b"), "x").unwrap();
    fs::write(tmp.path().join("d"), "xxx").unwrap();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::MoveDown(2));
    let _ = app.apply(Command::SortConfirm); // File size: d, b
    let _ = app.apply(Command::GoTop);
    let _ = app.apply(Command::ToggleMark); // d
    let _ = app.apply(Command::MoveDown(1)); // b

    // Files appear from outside kura.
    fs::write(tmp.path().join("a"), "xxxxx").unwrap();
    fs::write(tmp.path().join("c"), "").unwrap();
    app.current_pane_mut().refresh().unwrap();

    assert_eq!(names(&app), ["a", "d", "b", "c"]);
    assert_eq!(selected_name(&app), "b");
    assert_eq!(marked(&app), vec![1]);
    assert_eq!(app.current_pane().sort, Some(SortBy::Size));
}

#[test]
fn refresh_drops_marks_of_removed_files_and_clamps_cursor() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::ToggleMark); // a
    let _ = app.apply(Command::GoBottom);
    let _ = app.apply(Command::ToggleMark); // d
    fs::remove_file(tmp.path().join("d")).unwrap();
    app.current_pane_mut().refresh().unwrap();
    assert_eq!(selected_name(&app), "c");
    assert_eq!(marked(&app), vec![0]);
    assert_eq!(app.current_pane().marked.len(), 1);
}

#[test]
fn c_and_m_copy_and_move_between_local_folders() {
    let tmp = abcd();
    fs::create_dir_all(tmp.path().join("dir/inner")).unwrap();
    fs::write(tmp.path().join("dir/inner/f"), "f").unwrap();
    let out = tempfile::tempdir().unwrap();
    fs::write(out.path().join("b"), "old").unwrap();
    let mut app = app_in(tmp.path());
    app.right.change_dir(out.path().to_path_buf()).unwrap();

    // `a` (cursor after `dir`) is copied; the source stays.
    let _ = app.apply(Command::MoveDown(1));
    assert_eq!(selected_name(&app), "a");
    let _ = app.apply(Command::CopyToOther);
    assert!(message(&app).starts_with("Copied 1 item(s) to "));
    assert_eq!(fs::read_to_string(out.path().join("a")).unwrap(), "a");
    assert!(tmp.path().join("a").exists());

    // `dir` and `b` are moved; `b` collides and is overwritten.
    let _ = app.apply(Command::GoTop);
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::MoveDown(2));
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::MoveToOther);
    assert!(matches!(app.mode, Mode::PasteConflict { .. }));
    let _ = app.apply(Command::ResolvePaste(ConflictChoice::Resolve(
        crate::paste::Resolution::Overwrite,
        false,
    )));
    assert!(message(&app).starts_with("Moved 2 item(s) to "));
    assert_eq!(fs::read_to_string(out.path().join("b")).unwrap(), "b");
    assert_eq!(
        fs::read_to_string(out.path().join("dir/inner/f")).unwrap(),
        "f"
    );
    assert!(!tmp.path().join("dir").exists() && !tmp.path().join("b").exists());
    assert!(app.left.marked.is_empty());
    assert_eq!(names_of(&app.left), ["a", "c", "d"]);
    assert_eq!(names_of(&app.right), ["dir", "a", "b"]);
    // No staging leftovers.
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 3);
}

#[test]
fn sort_setting_is_kept_when_changing_directory() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("sub")).unwrap();
    fs::write(tmp.path().join("sub/small"), "x").unwrap();
    fs::write(tmp.path().join("sub/big"), "xxxxxxxx").unwrap();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::MoveDown(2));
    let _ = app.apply(Command::SortConfirm); // File size
    let _ = app.apply(Command::Open); // sub
    assert_eq!(app.current_pane().sort, Some(SortBy::Size));
    assert_eq!(names(&app), ["big", "small"]);
}

#[test]
fn sort_menu_sorts_by_extension() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["b.txt", "a.rs", "Makefile", ".gitignore", "c.TXT"] {
        fs::write(tmp.path().join(name), "").unwrap();
    }
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::MoveDown(4));
    let _ = app.apply(Command::SortConfirm); // Extension
    assert_eq!(app.current_pane().sort, Some(SortBy::Extension));
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(
        names(&app),
        [".gitignore", "Makefile", "a.rs", "b.txt", "c.TXT"]
    );
}

#[test]
fn reverse_toggles_from_the_menu_row_and_the_r_key_and_is_kept() {
    let tmp = tempfile::tempdir().unwrap();
    fs::create_dir(tmp.path().join("x")).unwrap();
    fs::create_dir(tmp.path().join("y")).unwrap();
    fs::write(tmp.path().join("x/small"), "x").unwrap();
    fs::write(tmp.path().join("x/big"), "xxxxxxxx").unwrap();
    fs::write(tmp.path().join("a"), "").unwrap();
    fs::write(tmp.path().join("b"), "").unwrap();
    let mut app = app_in(tmp.path());
    assert!(!app.current_pane().reverse);
    assert_eq!(names(&app), ["x", "y", "a", "b"]);

    // The "Reverse order" row, just above "Directories first" (the
    // last row). Directories and files are each reversed.
    let _ = app.apply(Command::GoBottom); // b
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::MoveUp(2));
    assert!(matches!(app.mode, Mode::Sort { selected } if selected == REVERSE_ROW));
    let _ = app.apply(Command::SortConfirm);
    assert!(matches!(app.mode, Mode::Filer));
    assert!(app.current_pane().reverse);
    assert_eq!(names(&app), ["y", "x", "b", "a"]);
    assert_eq!(selected_name(&app), "b");

    // Kept by refresh, by changing the sort and in other directories.
    app.current_pane_mut().refresh().unwrap();
    assert_eq!(names(&app), ["y", "x", "b", "a"]);
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::MoveDown(2));
    let _ = app.apply(Command::SortConfirm); // File size
    assert!(app.current_pane().reverse);
    let _ = app.apply(Command::GoTop);
    let _ = app.apply(Command::MoveDown(1)); // x
    assert_eq!(selected_name(&app), "x");
    let _ = app.apply(Command::Open);
    assert_eq!(names(&app), ["small", "big"]); // smallest first

    // `r` in the menu flips it back from any row and closes the menu.
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::SortReverse);
    assert!(matches!(app.mode, Mode::Filer));
    assert!(!app.current_pane().reverse);
    assert_eq!(names(&app), ["big", "small"]);
    // Only the active pane changes.
    assert!(!app.left.reverse && !app.right.reverse);

    // Outside the sort menu it does nothing.
    let _ = app.apply(Command::SortReverse);
    assert!(!app.current_pane().reverse);
}

#[test]
fn rename_keeps_other_marks() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::GoBottom);
    let _ = app.apply(Command::ToggleMark); // d
    let _ = app.apply(Command::GoTop);
    let _ = app.apply(Command::RenameStart);
    let _ = app.apply(Command::InsertChar('z'));
    let _ = app.apply(Command::RenameCommit);
    assert_eq!(names(&app), ["az", "b", "c", "d"]);
    assert_eq!(selected_name(&app), "az");
    assert_eq!(marked(&app), vec![3]);
}

#[test]
fn toggle_git_filter_shows_changed_entries_only() {
    let tmp = abcd();
    if !git(tmp.path(), &["init", "-q", "-b", "main"]) {
        return;
    }
    assert!(git(tmp.path(), &["add", "."]));
    assert!(git(tmp.path(), &["commit", "-qm", "init"]));
    fs::write(tmp.path().join("c"), "changed").unwrap();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::ToggleGitFilter);
    assert!(app.current_pane().git_filter_active());
    assert_eq!(selected_name(&app), "c");
    assert_eq!(app.current_pane().items.len(), 1);
    // Ignored outside the file list.
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::ToggleGitFilter);
    let _ = app.apply(Command::Back);
    assert!(app.current_pane().git_filter_active());
    let _ = app.apply(Command::ToggleGitFilter);
    assert!(!app.current_pane().git_filter_active());
    assert_eq!(app.current_pane().items.len(), 5); // .git, a, b, c, d
}

/// A folder `sub` (with `deep/f`, 2 KiB and `g`, 1 KiB) next to `a`..`d`,
/// the cursor on `sub`.
fn with_sub() -> (tempfile::TempDir, App) {
    let tmp = abcd();
    fs::create_dir_all(tmp.path().join("sub/deep")).unwrap();
    fs::write(tmp.path().join("sub/deep/f"), [0; 2048]).unwrap();
    fs::write(tmp.path().join("sub/g"), [0; 1024]).unwrap();
    let mut app = app_in(tmp.path());
    let pane = app.current_pane_mut();
    pane.selected = pane
        .items
        .iter()
        .position(|e| e.file_name() == "sub")
        .unwrap();
    (tmp, app)
}

fn sub_total(app: &App) -> Option<u64> {
    let pane = app.current_pane();
    let e = &pane.items[pane.selected];
    app.dir_size(pane, e).map(|t| t.bytes)
}

#[test]
fn shift_i_adds_up_the_folder_under_the_cursor() {
    let (_tmp, mut app) = with_sub();
    assert_eq!(sub_total(&app), None);
    let _ = app.apply(Command::CountSizes);
    assert_eq!(sub_total(&app), Some(3072));
    assert_eq!(app.message.as_ref().unwrap().text, "sub: 3.0K in 2 file(s)");
    // Re-reading by hand (`R`) forgets it.
    let _ = app.apply(Command::Refresh);
    assert_eq!(sub_total(&app), None);
}

#[test]
fn shift_i_on_a_file_says_there_is_no_folder() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::CountSizes);
    assert_eq!(app.message.as_ref().unwrap().text, "No folder to count");
    assert!(!app.background.sizes.active());
}

#[test]
fn shift_i_adds_up_the_marked_folders_only() {
    let (tmp, mut app) = with_sub();
    fs::create_dir(tmp.path().join("two")).unwrap();
    fs::write(tmp.path().join("two/h"), [0; 100]).unwrap();
    app.refresh_all();
    let sub = tmp.path().join("sub");
    let two = tmp.path().join("two");
    let pane = app.current_pane_mut();
    pane.marked
        .extend([sub.clone(), two.clone(), tmp.path().join("a")]);
    let _ = app.apply(Command::CountSizes);
    assert_eq!(
        app.message.as_ref().unwrap().text,
        "2 folders: 3.1K in 3 file(s)"
    );
    assert_eq!(
        app.background.sizes.get(None, &sub).unwrap().total.bytes,
        3072
    );
    assert_eq!(
        app.background.sizes.get(None, &two).unwrap().total.bytes,
        100
    );
}

#[test]
fn a_change_seen_by_the_watcher_forgets_the_total() {
    let (tmp, mut app) = with_sub();
    let _ = app.apply(Command::CountSizes);
    assert_eq!(sub_total(&app), Some(3072));
    app.handle_fs_event(&crate::watch::FsEvent::Changed(vec![tmp
        .path()
        .join("sub/g")]));
    assert_eq!(sub_total(&app), None);
    // A change reported for the pane's own folder keeps the totals of
    // the folders in it.
    let _ = app.apply(Command::CountSizes);
    app.handle_fs_event(&crate::watch::FsEvent::Changed(vec![tmp
        .path()
        .to_path_buf()]));
    assert_eq!(sub_total(&app), Some(3072));
}

#[test]
fn esc_stops_adding_up_before_it_cancels_a_task() {
    let (tmp, mut app) = with_sub();
    app.background.sizes.threaded = true;
    app.background.tasks.hold_for_tests(Vec::new());
    // A walk not polled yet: it runs until then.
    app.background.sizes.start(
        Arc::new(crate::vfs::LocalFs),
        vec![crate::dir_size::Root {
            place: crate::vfs::Location::Local(tmp.path().join("sub")),
            stamp: None,
        }],
    );
    assert!(app.background.sizes.active());
    assert!(app.background.sizes.line().unwrap().contains("Counting"));
    let _ = app.apply(Command::CancelTask);
    assert!(!app.background.sizes.active());
    assert_eq!(app.message.as_ref().unwrap().text, "Stopped counting");
    assert!(app.background.tasks.active(), "the task waits on");
}

#[test]
fn toggle_git_filter_outside_repo_reports_it() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    if app.current_pane().git.is_some() {
        return; // the temp dir sits inside a repository on this machine
    }
    let _ = app.apply(Command::ToggleGitFilter);
    assert!(!app.current_pane().git_filter);
    assert_eq!(app.current_pane().items.len(), 4);
    let msg = app.message.as_ref().unwrap();
    assert_eq!(msg.text, "Not a git repository");
}

#[test]
fn toggle_hidden_hides_dot_entries_and_drops_their_marks() {
    let tmp = abcd();
    fs::write(tmp.path().join(".env"), "").unwrap();
    fs::create_dir(tmp.path().join(".cache")).unwrap();
    fs::write(tmp.path().join("a:Zone.Identifier"), "").unwrap();
    let mut app = app_in(tmp.path());
    // Dot files are shown by default, `[startup] hide` is not (#214).
    assert_eq!(app.current_pane().hiding, Hiding::Matches);
    assert_eq!(names(&app), [".cache", ".env", "a", "b", "c", "d"]);
    // `.` once: everything.
    let _ = app.apply(Command::ToggleHidden);
    assert_eq!(app.current_pane().hiding, Hiding::Nothing);
    assert_eq!(
        names(&app),
        [".cache", ".env", "a", "a:Zone.Identifier", "b", "c", "d"]
    );
    assert_eq!(
        app.message.as_ref().unwrap().text,
        "Showing everything, also the names of [startup] hide"
    );
    let _ = app.apply(Command::ToggleMark); // .cache
    let _ = app.apply(Command::MoveDown(3)); // a:Zone.Identifier
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::MoveDown(1)); // b
    let _ = app.apply(Command::ToggleMark);
    // `.` again: dot files and `[startup] hide`.
    let _ = app.apply(Command::ToggleHidden);
    assert_eq!(app.current_pane().hiding, Hiding::All);
    assert_eq!(names(&app), ["a", "b", "c", "d"]);
    assert_eq!(selected_name(&app), "b");
    assert_eq!(app.current_pane().marked, [tmp.path().join("b")].into());
    assert_eq!(
        app.message.as_ref().unwrap().text,
        "Hiding hidden files and the names of [startup] hide"
    );

    // Kept when changing directory; per pane.
    fs::create_dir(tmp.path().join("sub")).unwrap();
    fs::write(tmp.path().join("sub/.x"), "").unwrap();
    fs::write(tmp.path().join("sub/y"), "").unwrap();
    app.current_pane_mut()
        .change_dir(tmp.path().join("sub"))
        .unwrap();
    assert_eq!(names(&app), ["y"]);
    assert_eq!(app.right.hiding, Hiding::Matches);

    // `.` a third time: back to the start.
    let _ = app.apply(Command::ToggleHidden);
    assert_eq!(names(&app), [".x", "y"]);
    assert_eq!(
        app.message.as_ref().unwrap().text,
        "Showing hidden files, hiding the names of [startup] hide"
    );
    // Ignored outside the file list.
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::ToggleHidden);
    assert_eq!(app.current_pane().hiding, Hiding::Matches);
}

#[test]
fn toggle_hidden_without_names_to_hide_only_flips_dot_files() {
    let tmp = abcd();
    fs::write(tmp.path().join(".env"), "").unwrap();
    fs::write(tmp.path().join("a:Zone.Identifier"), "").unwrap();
    let mut app = app_in(tmp.path());
    // `[startup] hide = []`
    app.left.set_hide(Vec::new()).unwrap();
    assert_eq!(
        names(&app),
        [".env", "a", "a:Zone.Identifier", "b", "c", "d"]
    );
    let _ = app.apply(Command::ToggleHidden);
    assert_eq!(app.current_pane().hiding, Hiding::All);
    assert_eq!(names(&app), ["a", "a:Zone.Identifier", "b", "c", "d"]);
    assert_eq!(app.message.as_ref().unwrap().text, "Hiding hidden files");
    let _ = app.apply(Command::ToggleHidden);
    assert_eq!(app.current_pane().hiding, Hiding::Matches);
    assert_eq!(app.message.as_ref().unwrap().text, "Showing hidden files");
}

#[test]
fn toggle_ignored_outside_repo_reports_it() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    if app.current_pane().git.is_some() {
        return;
    }
    let _ = app.apply(Command::ToggleIgnored);
    assert!(!app.current_pane().hide_ignored);
    assert_eq!(app.message.as_ref().unwrap().text, "Not a git repository");
}

/// Text of the diff viewer, one `\n`-terminated line per row.
fn diff_content(app: &App) -> String {
    match &app.mode {
        Mode::Viewer {
            doc, diff: true, ..
        } => doc.lines.iter().map(|l| format!("{l}\n")).collect(),
        _ => panic!("not in the diff viewer"),
    }
}

#[test]
fn diff_shows_files_under_both_cursors_left_to_right() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    fs::write(left.path().join("a"), "same\nold\n").unwrap();
    fs::write(right.path().join("a"), "same\nnew\n").unwrap();
    let mut app = app_in(left.path());
    app.right.change_dir(right.path().to_path_buf()).unwrap();
    let _ = app.apply(Command::MoveRight); // focus the right pane
    let _ = app.apply(Command::Diff);
    let content = diff_content(&app);
    assert!(content.contains("\n-old\n"), "{content}");
    assert!(content.contains("\n+new\n"), "{content}");
    // Scrolls like the text viewer and closes back to the file list.
    let _ = app.apply(Command::MoveDown(2));
    assert!(matches!(app.mode, Mode::Viewer { offset: 2, .. }));
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));
}

#[test]
fn diff_reports_same_file_identical_files_and_directories() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    if app.current_pane().git.is_some() {
        return; // the temp dir sits inside a repository on this machine
    }
    let _ = app.apply(Command::Diff);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(message(&app), diff::SAME_FILE.en);

    let other = tempfile::tempdir().unwrap();
    fs::write(other.path().join("a"), "a").unwrap();
    app.right.change_dir(other.path().to_path_buf()).unwrap();
    let _ = app.apply(Command::Diff);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(message(&app), "Files are identical");

    fs::create_dir(other.path().join("0dir")).unwrap();
    app.right.refresh().unwrap();
    app.right.selected = 0;
    let _ = app.apply(Command::Diff);
    assert_eq!(message(&app), diff::DIRECTORY.en);
}

#[test]
fn diff_is_ignored_outside_the_file_list() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    fs::write(left.path().join("a"), "1").unwrap();
    fs::write(right.path().join("a"), "2").unwrap();
    let mut app = app_in(left.path());
    app.right.change_dir(right.path().to_path_buf()).unwrap();
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::Diff);
    assert!(matches!(app.mode, Mode::Sort { .. }));
}

#[test]
fn diff_of_repo_file_against_directory_or_itself_is_against_head() {
    let tmp = abcd();
    if !git(tmp.path(), &["init", "-q", "-b", "main"]) {
        return;
    }
    assert!(git(tmp.path(), &["add", "."]));
    assert!(git(tmp.path(), &["commit", "-qm", "init"]));
    fs::write(tmp.path().join("a"), "changed\n").unwrap();
    let mut app = app_in(tmp.path());
    // The right pane's cursor is on `.git`, a directory.
    assert_eq!(app.right.selected_path().unwrap(), tmp.path().join(".git"));
    let _ = app.apply(Command::MoveDown(1)); // a
    let _ = app.apply(Command::Diff);
    let content = diff_content(&app);
    assert!(content.contains("\n-a"), "{content}");
    assert!(content.contains("\n+changed\n"), "{content}");

    // Both panes on the same file: also against HEAD.
    let _ = app.apply(Command::Back);
    app.right.selected = 1; // a
    let _ = app.apply(Command::Diff);
    assert!(diff_content(&app).contains("\n+changed\n"));

    // An unchanged file has nothing to show.
    let _ = app.apply(Command::Back);
    app.right.selected = 0; // .git
    let _ = app.apply(Command::MoveDown(1)); // b
    let _ = app.apply(Command::Diff);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(message(&app), "No changes against HEAD");
}
