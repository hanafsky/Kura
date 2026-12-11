use super::*;

#[test]
fn delete_asks_for_the_marked_entries_then_deletes_on_confirm() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::MoveDown(2));
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::Delete(DeleteKind::Permanent));
    match &app.mode {
        Mode::ConfirmDelete { items, kind } => {
            assert_eq!(items, &vec![tmp.path().join("a"), tmp.path().join("c")]);
            assert_eq!(*kind, DeleteKind::Permanent);
        }
        _ => panic!("expected the delete dialog"),
    }
    let _ = app.apply(Command::ConfirmDelete);
    assert!(matches!(app.mode, Mode::Filer));
    assert!(!tmp.path().join("a").exists());
    assert!(!tmp.path().join("c").exists());
    assert!(tmp.path().join("b").exists());
    assert_eq!(app.current_pane().items.len(), 2);
    assert_eq!(app.message.as_ref().unwrap().text, "Deleted 2 item(s)");
}

#[test]
fn viewer_remembers_being_at_the_end_until_moving_up() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("t.txt"), "1\n2\n3\n4\n5\n").unwrap();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::Open);
    app.text.viewer_size = Some((20, 3));
    assert!(!viewer_at_end(&app));
    let _ = app.apply(Command::GoBottom);
    assert!(viewer_at_end(&app));
    // `j` at the end stays at the end.
    let _ = app.apply(Command::MoveDown(1));
    assert!(viewer_at_end(&app));
    for up in [Command::MoveUp(1), Command::PageUp(1), Command::GoTop] {
        let _ = app.apply(Command::GoBottom);
        let _ = app.apply(up.clone());
        assert!(!viewer_at_end(&app), "{up:?}");
    }
    // `j` reaching the end sets it; one row short does not.
    let _ = app.apply(Command::MoveDown(1));
    assert!(!viewer_at_end(&app));
    let _ = app.apply(Command::MoveDown(1));
    assert!(viewer_at_end(&app));
    // Switching to the Markdown source restarts at the top.
    let _ = app.apply(Command::Back);
    fs::write(tmp.path().join("t.md"), "a\n\nb\n\nc\n\nd\n").unwrap();
    let _ = app.apply(Command::Refresh);
    app.current_pane_mut().selected = 0;
    let _ = app.apply(Command::Open);
    let _ = app.apply(Command::GoBottom);
    let _ = app.apply(Command::ToggleMarkdown);
    assert!(!viewer_at_end(&app));
}

fn info_text(app: &App) -> &str {
    app.message.as_ref().map_or("", |m| m.text.as_str())
}

/// `a.jpg`, `b.png`, `c.txt`, `2024-01.md` and the folder `pics.jpg`.
fn pictures() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["a.jpg", "b.png", "c.txt", "2024-01.md"] {
        fs::write(tmp.path().join(name), "").unwrap();
    }
    fs::create_dir(tmp.path().join("pics.jpg")).unwrap();
    tmp
}

#[test]
fn plus_and_minus_mark_and_unmark_by_pattern() {
    let tmp = pictures();
    let mut app = app_in(tmp.path());
    assert_eq!(
        names(&app),
        ["pics.jpg", "2024-01.md", "a.jpg", "b.png", "c.txt"]
    );
    // Files only: not the folder `pics.jpg`.
    type_pattern(&mut app, Command::MarkPattern, "*.jpg");
    assert_eq!(marked(&app), [2]);
    assert_eq!(info_text(&app), "Marked 1 item(s)");
    type_pattern(&mut app, Command::MarkPattern, "*.png; 2024-*");
    assert_eq!(marked(&app), [1, 2, 3]);
    // `*`: every file.
    type_pattern(&mut app, Command::MarkPattern, "*");
    assert_eq!(marked(&app), [1, 2, 3, 4]);
    // A trailing `/`: folders (each alternative on its own).
    type_pattern(&mut app, Command::MarkPattern, "pics*/");
    assert_eq!(marked(&app), [0, 1, 2, 3, 4]);
    type_pattern(&mut app, Command::UnmarkPattern, "*.md;*/");
    assert_eq!(marked(&app), [2, 3, 4]);
    assert_eq!(info_text(&app), "Unmarked 2 item(s)");
    type_pattern(&mut app, Command::UnmarkPattern, "*");
    assert!(app.current_pane().marked.is_empty());
    // `*` (the key) inverts folders too.
    let _ = app.apply(Command::InvertMarks);
    assert_eq!(marked(&app), [0, 1, 2, 3, 4]);
    type_pattern(&mut app, Command::UnmarkPattern, "*;*/");
    assert!(app.current_pane().marked.is_empty());

    // No match: said, nothing changes.
    type_pattern(&mut app, Command::MarkPattern, "*.gif");
    assert!(app.current_pane().marked.is_empty());
    assert_eq!(info_text(&app), "No match: *.gif");
    // Empty: nothing.
    app.message = None;
    type_pattern(&mut app, Command::MarkPattern, " ");
    assert!(app.current_pane().marked.is_empty());
    assert!(app.message.is_none());
    // Esc leaves the prompt without marking.
    let _ = app.apply(Command::MarkPattern);
    let _ = app.apply(Command::InsertChar('*'));
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));
    assert!(app.current_pane().marked.is_empty());
    // Typing and Backspace edit the pattern.
    let _ = app.apply(Command::MarkPattern);
    for c in "c.tx".chars() {
        let _ = app.apply(Command::InsertChar(c));
    }
    let _ = app.apply(Command::DeleteChar);
    let _ = app.apply(Command::InsertChar('*'));
    assert!(matches!(&app.mode, Mode::Pattern { buffer, .. } if buffer == "c.t*"));
    let _ = app.apply(Command::PatternCommit);
    assert_eq!(marked(&app), [4]);
}

#[test]
fn pattern_case_follows_the_os() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("A.JPG"), "").unwrap();
    let mut app = app_in(tmp.path());
    type_pattern(&mut app, Command::MarkPattern, "*.jpg");
    let expected: &[usize] = if cfg!(any(target_os = "macos", target_os = "windows")) {
        &[0]
    } else {
        &[]
    };
    assert_eq!(marked(&app), expected);
}

#[test]
fn star_inverts_the_marks_of_the_listed_entries() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::ToggleMark); // a
    let _ = app.apply(Command::InvertMarks);
    assert_eq!(marked(&app), [1, 2, 3]);
    assert_eq!(info_text(&app), "3 marked");
    let _ = app.apply(Command::InvertMarks);
    assert_eq!(marked(&app), [0]);
    // Only in the file list.
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::InvertMarks);
    let _ = app.apply(Command::Back);
    assert_eq!(marked(&app), [0]);
}

#[test]
fn the_mask_lists_matching_names_and_every_folder() {
    let tmp = pictures();
    fs::write(tmp.path().join(".hidden.jpg"), "").unwrap();
    fs::create_dir(tmp.path().join("sub")).unwrap();
    fs::write(tmp.path().join("sub/x.jpg"), "").unwrap();
    fs::write(tmp.path().join("sub/y.txt"), "").unwrap();
    let mut app = app_in(tmp.path());
    // A mark on an entry the mask hides is dropped.
    let _ = app.apply(Command::MoveDown(6)); // c.txt
    assert_eq!(selected_name(&app), "c.txt");
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::MoveUp(2)); // a.jpg
    let _ = app.apply(Command::ToggleMark);
    type_pattern(&mut app, Command::Mask, "*.jpg");
    assert_eq!(names(&app), ["pics.jpg", "sub", ".hidden.jpg", "a.jpg"]);
    assert_eq!(selected_name(&app), "a.jpg");
    assert_eq!(app.current_pane().marked, [tmp.path().join("a.jpg")].into());
    assert_eq!(info_text(&app), "Showing only *.jpg and the folders");
    assert_eq!(app.current_pane().mask.as_ref().unwrap().as_str(), "*.jpg");

    // Combined with `.`; marking acts on the listed entries only.
    let _ = app.apply(Command::ToggleHidden);
    let _ = app.apply(Command::ToggleHidden);
    assert_eq!(names(&app), ["pics.jpg", "sub", "a.jpg"]);
    type_pattern(&mut app, Command::MarkPattern, "*;*/");
    assert_eq!(app.current_pane().marked.len(), 3);
    let _ = app.apply(Command::ToggleHidden);
    type_pattern(&mut app, Command::UnmarkPattern, "*;*/");
    assert!(app.current_pane().marked.is_empty());

    // Kept in another folder, per pane.
    app.current_pane_mut()
        .change_dir(tmp.path().join("sub"))
        .unwrap();
    assert_eq!(names(&app), ["x.jpg"]);
    assert!(app.right.mask.is_none());

    // `|` starts with the mask in effect; empty lifts it.
    let _ = app.apply(Command::Mask);
    assert!(matches!(&app.mode, Mode::Pattern { buffer, .. } if buffer == "*.jpg"));
    for _ in 0..5 {
        let _ = app.apply(Command::DeleteChar);
    }
    let _ = app.apply(Command::PatternCommit);
    assert!(app.current_pane().mask.is_none());
    assert_eq!(names(&app), ["x.jpg", "y.txt"]);
    assert_eq!(info_text(&app), "Mask lifted");

    // Several patterns.
    type_pattern(&mut app, Command::Mask, "*.txt;*.md");
    assert_eq!(names(&app), ["y.txt"]);
    // Esc keeps the mask.
    let _ = app.apply(Command::Mask);
    let _ = app.apply(Command::Back);
    assert_eq!(names(&app), ["y.txt"]);
}

/// Two folders `l` and `r` in a temp dir, shown in the left and the
/// right pane: `a` (newer on the left), `b` (sizes differ, newer on the
/// right), `same`, `only_l` / `only_r`, the folder `dir` on both sides.
fn two_folders() -> (tempfile::TempDir, App) {
    let tmp = tempfile::tempdir().unwrap();
    let (l, r) = (tmp.path().join("l"), tmp.path().join("r"));
    let t = |secs| std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
    for (dir, files) in [
        (
            &l,
            [
                ("a", "aaa", 200),
                ("b", "b", 100),
                ("same", "s", 100),
                ("only_l", "", 100),
            ],
        ),
        (
            &r,
            [
                ("a", "aaa", 100),
                ("b", "bb", 200),
                ("same", "s", 100),
                ("only_r", "", 100),
            ],
        ),
    ] {
        fs::create_dir_all(dir.join("dir")).unwrap();
        for (name, text, secs) in files {
            fs::write(dir.join(name), text).unwrap();
            let f = fs::File::options()
                .write(true)
                .open(dir.join(name))
                .unwrap();
            f.set_modified(t(secs)).unwrap();
        }
    }
    let mut app = app_in(&l);
    app.right.change_dir(r).unwrap();
    (tmp, app)
}

fn marked_names(pane: &crate::app::Pane) -> Vec<String> {
    let mut v: Vec<String> = pane
        .marked
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn equals_compares_the_two_folders_and_marks_both_panes() {
    let (_tmp, mut app) = two_folders();
    // Marks made before are replaced.
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::Compare(CompareBy::Name));
    assert_eq!(marked_names(&app.left), ["only_l"]);
    assert_eq!(marked_names(&app.right), ["only_r"]);
    assert_eq!(info_text(&app), "Left only 1, right only 1");

    let _ = app.apply(Command::Compare(CompareBy::Time));
    assert_eq!(marked_names(&app.left), ["a", "only_l"]);
    assert_eq!(marked_names(&app.right), ["b", "only_r"]);
    assert_eq!(info_text(&app), "Left only 1, right only 1, newer 2");

    let _ = app.apply(Command::Compare(CompareBy::Size));
    assert_eq!(marked_names(&app.left), ["b", "only_l"]);
    assert_eq!(marked_names(&app.right), ["b", "only_r"]);
    assert_eq!(info_text(&app), "Left only 1, right only 1, different 1");

    // `a`: the same size, other contents.
    fs::write(app.right.current_dir().join("a"), "aab").unwrap();
    app.refresh_all();
    let _ = app.apply(Command::Compare(CompareBy::Contents));
    assert_eq!(marked_names(&app.left), ["a", "b", "only_l"]);
    assert_eq!(marked_names(&app.right), ["a", "b", "only_r"]);
    assert_eq!(info_text(&app), "Left only 1, right only 1, different 2");

    // The same folder on both sides.
    let left_dir = app.left.current_dir().to_path_buf();
    app.right.change_dir(left_dir).unwrap();
    let _ = app.apply(Command::Compare(CompareBy::Contents));
    assert!(app.left.marked.is_empty() && app.right.marked.is_empty());
    assert_eq!(info_text(&app), "No differences");
}

#[test]
fn the_compare_menu_chooses_how_and_closes() {
    let (_tmp, mut app) = two_folders();
    let _ = app.apply(Command::CompareDirs);
    assert!(matches!(app.mode, Mode::Compare { selected: 0 }));
    // `=` again closes it without comparing.
    let _ = app.apply(Command::CompareDirs);
    assert!(matches!(app.mode, Mode::Filer));
    assert!(app.message.is_none());
    // Move and choose: the second row compares by time.
    let _ = app.apply(Command::CompareDirs);
    let _ = app.apply(Command::MoveDown(1));
    assert!(matches!(app.mode, Mode::Compare { selected: 1 }));
    let _ = app.apply(Command::Open);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(info_text(&app), "Left only 1, right only 1, newer 2");
    // Stops at the ends.
    let _ = app.apply(Command::CompareDirs);
    let _ = app.apply(Command::MoveUp(5));
    assert!(matches!(app.mode, Mode::Compare { selected: 0 }));
    let _ = app.apply(Command::GoBottom);
    assert!(matches!(app.mode, Mode::Compare { selected: 3 }));
    let _ = app.apply(Command::MoveDown(5));
    assert!(matches!(app.mode, Mode::Compare { selected: 3 }));
    let _ = app.apply(Command::GoTop);
    assert!(matches!(app.mode, Mode::Compare { selected: 0 }));
    // A key of a way compares at once.
    let _ = app.apply(Command::Compare(CompareBy::Size));
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(marked_names(&app.right), ["b", "only_r"]);
    // `Esc` closes it; `kura msg` closes it too.
    let _ = app.apply(Command::CompareDirs);
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));
    let _ = app.apply(Command::CompareDirs);
    assert!(app.leave_for_external("cd"));
    assert!(matches!(app.mode, Mode::Filer));
    // Only from the file list.
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::CompareDirs);
    let _ = app.apply(Command::Compare(CompareBy::Name));
    assert!(matches!(app.mode, Mode::Sort { .. }));
}

#[test]
fn comparing_contents_can_be_cancelled_and_keeps_the_marks() {
    let (_tmp, mut app) = two_folders();
    struct Stop;
    impl crate::progress::Progress for Stop {
        fn update(&mut self, _: &crate::progress::Status) -> bool {
            false
        }
    }
    let _ = app.apply(Command::ToggleMark);
    let before = app.left.marked.clone();
    app.progress = Box::new(Stop);
    let _ = app.apply(Command::Compare(CompareBy::Contents));
    assert_eq!(app.left.marked, before);
    assert_eq!(info_text(&app), "Comparison cancelled");
    // The progress is given back to the app.
    let _ = app.apply(Command::Compare(CompareBy::Contents));
    assert_eq!(info_text(&app), "Comparison cancelled");
}

#[test]
fn copying_the_marks_leaves_those_of_the_other_pane() {
    let (_tmp, mut app) = two_folders();
    let _ = app.apply(Command::Compare(CompareBy::Time));
    // `a` and `only_l` to the right; `a` is there: overwrite it.
    let _ = app.apply(Command::CopyToOther);
    assert!(matches!(app.mode, Mode::PasteConflict { .. }));
    let _ = app.apply(Command::ResolvePaste(ConflictChoice::Resolve(
        crate::paste::Resolution::Overwrite,
        false,
    )));
    assert!(matches!(app.mode, Mode::Filer));
    assert!(app.left.marked.is_empty());
    assert!(app.right.current_dir().join("only_l").exists());
    // The right pane's marks are still there for its own `c`.
    assert_eq!(marked_names(&app.right), ["b", "only_r"]);
}

#[test]
fn comparing_waits_for_the_preview_to_close() {
    let (_tmp, mut app) = two_folders();
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::ToggleTextPreview);
    assert!(app.text.preview.is_some());
    for cmd in [Command::CompareDirs, Command::Compare(CompareBy::Name)] {
        app.message = None;
        let _ = app.apply(cmd);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(info_text(&app), "Close the preview first");
        assert!(app.right.marked.is_empty());
    }
}

#[test]
fn ai_may_compare_by_name_time_and_size_but_not_contents() {
    for name in ["compare_names", "compare_times", "compare_sizes"] {
        assert!(crate::keymap::ai_action(name).is_some(), "{name}");
    }
    for name in ["compare_contents", "compare_dirs"] {
        assert!(crate::keymap::ai_action(name).is_none(), "{name}");
    }
}

#[test]
fn pattern_prompts_open_from_the_file_list_only() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    for cmd in [Command::MarkPattern, Command::UnmarkPattern, Command::Mask] {
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(cmd.clone());
        assert!(matches!(app.mode, Mode::Sort { .. }), "{cmd:?}");
        let _ = app.apply(Command::Back);
    }
    // `kura msg` is refused while the prompt is open.
    let _ = app.apply(Command::Mask);
    assert!(!app.leave_for_external("cd"));
    assert!(matches!(app.mode, Mode::Pattern { .. }));
}

#[test]
fn n_and_shift_n_repeat_the_last_search_and_wrap() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["apple", "banana", "cherry", "grape"] {
        fs::write(tmp.path().join(name), "").unwrap();
    }
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::SearchNext);
    assert_eq!(app.message.as_ref().unwrap().text, "No previous search");
    assert_eq!(selected_name(&app), "apple");

    let _ = app.apply(Command::GoBottom);
    let _ = app.apply(Command::SearchStart);
    // The match is searched from the cursor over the whole list.
    let _ = app.apply(Command::InsertChar('a'));
    assert_eq!(selected_name(&app), "grape");
    let _ = app.apply(Command::InsertChar('n'));
    assert_eq!(selected_name(&app), "banana"); // wrapped to the top
    let _ = app.apply(Command::Back);
    assert_eq!(app.last_search.as_deref(), Some("an"));

    let _ = app.apply(Command::GoTop);
    let _ = app.apply(Command::SearchNext);
    assert_eq!(selected_name(&app), "banana");
    let _ = app.apply(Command::SearchNext);
    assert_eq!(selected_name(&app), "banana"); // the only match

    let _ = app.apply(Command::SearchStart);
    let _ = app.apply(Command::InsertChar('r'));
    assert_eq!(selected_name(&app), "cherry");
    let _ = app.apply(Command::SearchConfirm); // opens the viewer
    assert_eq!(app.last_search.as_deref(), Some("r"));
    let _ = app.apply(Command::Back);
    let _ = app.apply(Command::SearchNext);
    assert_eq!(selected_name(&app), "grape");
    let _ = app.apply(Command::SearchNext);
    assert_eq!(selected_name(&app), "cherry"); // wrapped
    let _ = app.apply(Command::SearchPrev);
    assert_eq!(selected_name(&app), "grape"); // wrapped back
    let _ = app.apply(Command::SearchPrev);
    assert_eq!(selected_name(&app), "cherry");

    // An empty search keeps the previous query.
    let _ = app.apply(Command::SearchStart);
    let _ = app.apply(Command::Back);
    assert_eq!(app.last_search.as_deref(), Some("r"));

    app.last_search = Some("zzz".into());
    let _ = app.apply(Command::SearchNext);
    assert_eq!(selected_name(&app), "cherry");
    assert_eq!(app.message.as_ref().unwrap().text, "Pattern not found: zzz");
}
