use super::*;

#[test]
fn search_confirm_opens_the_match() {
    let tmp = abcd();
    fs::create_dir(tmp.path().join("sub")).unwrap();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::SearchStart);
    for c in "su".chars() {
        let _ = app.apply(Command::InsertChar(c));
    }
    let _ = app.apply(Command::SearchConfirm);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(app.current_pane().current_dir(), tmp.path().join("sub"));
}

#[test]
fn sort_menu_wraps_and_sorts_by_size() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("small"), "x").unwrap();
    fs::write(tmp.path().join("big"), "xxxxxxxx").unwrap();
    let mut app = app_in(tmp.path());
    // The cursor starts on "big" (name order) and stays on it.
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::MoveUp(1));
    assert!(matches!(
        app.mode,
        Mode::Sort {
            selected: DIRS_FIRST_ROW
        }
    ));
    let _ = app.apply(Command::MoveUp(DIRS_FIRST_ROW - 2));
    let _ = app.apply(Command::SortConfirm); // 2 = File size
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(app.current_pane().sort, Some(SortBy::Size));
    assert_eq!(selected_name(&app), "big");
    let _ = app.apply(Command::MoveDown(1));
    assert_eq!(selected_name(&app), "small");
}

#[test]
fn romaji_finds_japanese_names_and_n_goes_through_them() {
    let tmp = tempfile::tempdir().unwrap();
    for name in [
        "README.md",
        "かいぎ.txt",
        "会議資料.pptx",
        "カイギ.md",
        "メモ",
    ] {
        fs::write(tmp.path().join(name), "").unwrap();
    }
    let fake = tempfile::tempdir().unwrap();
    let mut app = app_in(tmp.path());
    app.migemo = crate::migemo::testing::engine(fake.path());
    // Sorted by name: README.md, かいぎ.txt, カイギ.md, メモ, 会議資料.pptx.
    let _ = app.apply(Command::SearchStart);
    for c in "kaigi".chars() {
        let _ = app.apply(Command::InsertChar(c));
    }
    assert_eq!(selected_name(&app), "かいぎ.txt");
    // The fake cmigemo was started (if it could not be, kura goes on
    // with kana only and the kanji name below is not found).
    let args = fs::read_to_string(fake.path().join("args")).unwrap_or_default();
    assert!(args.starts_with("-q"), "cmigemo not started: {args:?}");
    let _ = app.apply(Command::SearchConfirm);
    let _ = app.apply(Command::Back);
    assert_eq!(app.last_search.as_deref(), Some("kaigi"));
    let _ = app.apply(Command::SearchNext);
    assert_eq!(selected_name(&app), "カイギ.md");
    let _ = app.apply(Command::SearchNext);
    assert_eq!(selected_name(&app), "会議資料.pptx"); // from cmigemo
    let _ = app.apply(Command::SearchNext);
    assert_eq!(selected_name(&app), "かいぎ.txt"); // wrapped
    let _ = app.apply(Command::SearchPrev);
    assert_eq!(selected_name(&app), "会議資料.pptx");

    // Kana only: no kanji.
    app.migemo.mode = Some(crate::migemo::Mode::Kana);
    let _ = app.apply(Command::SearchPrev);
    assert_eq!(selected_name(&app), "カイギ.md");
    let _ = app.apply(Command::SearchNext);
    assert_eq!(selected_name(&app), "かいぎ.txt");
    // Off: the plain search.
    app.migemo.mode = Some(crate::migemo::Mode::Off);
    let _ = app.apply(Command::SearchNext);
    assert_eq!(selected_name(&app), "かいぎ.txt");
    assert_eq!(
        app.message.as_ref().unwrap().text,
        "Pattern not found: kaigi"
    );
}

#[test]
fn a_missing_migemo_dictionary_is_told() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("かいぎ.txt"), "").unwrap();
    fs::write(tmp.path().join("a"), "").unwrap();
    let fake = tempfile::tempdir().unwrap();
    let mut app = app_in(tmp.path());
    app.migemo = crate::migemo::testing::engine(fake.path());
    app.migemo.dict = Some(Some(fake.path().join("nope")));
    let _ = app.apply(Command::SearchStart);
    let message = app.message.as_ref().unwrap();
    assert_eq!(message.level, MessageLevel::Error);
    assert!(
        message.text.contains("migemo dictionary not found"),
        "{}",
        message.text
    );
    // The kana are still found.
    let _ = app.apply(Command::InsertChar('k'));
    let _ = app.apply(Command::InsertChar('a'));
    assert_eq!(selected_name(&app), "かいぎ.txt");
}

#[test]
fn typing_a_query_keeps_the_cursor_on_a_matching_entry() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["read", "ream", "red"] {
        fs::write(tmp.path().join(name), "").unwrap();
    }
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::MoveDown(1)); // ream
    let _ = app.apply(Command::SearchStart);
    let _ = app.apply(Command::InsertChar('r'));
    let _ = app.apply(Command::InsertChar('e'));
    assert_eq!(selected_name(&app), "ream");
    let _ = app.apply(Command::InsertChar('d'));
    assert_eq!(selected_name(&app), "red");
}

#[test]
fn toggle_ignored_hides_gitignored_entries_and_combines_with_m() {
    let tmp = abcd();
    if !git(tmp.path(), &["init", "-q", "-b", "main"]) {
        return;
    }
    fs::write(tmp.path().join(".gitignore"), "target/\n*.log\n").unwrap();
    assert!(git(tmp.path(), &["add", "."]));
    assert!(git(tmp.path(), &["commit", "-qm", "init"]));
    fs::create_dir(tmp.path().join("target")).unwrap();
    fs::write(tmp.path().join("target/out"), "").unwrap();
    fs::write(tmp.path().join("x.log"), "").unwrap();
    fs::write(tmp.path().join("new"), "").unwrap();
    fs::write(tmp.path().join("c"), "changed").unwrap();
    let mut app = app_in(tmp.path());
    assert_eq!(
        names(&app),
        [
            ".git",
            "target",
            ".gitignore",
            "a",
            "b",
            "c",
            "d",
            "new",
            "x.log"
        ]
    );
    let _ = app.apply(Command::GoBottom); // x.log
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::MoveUp(4)); // b
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::ToggleIgnored);
    assert!(app.current_pane().ignore_filter_active());
    assert_eq!(
        names(&app),
        [".git", ".gitignore", "a", "b", "c", "d", "new"]
    );
    assert_eq!(selected_name(&app), "b");
    assert_eq!(app.current_pane().marked, [tmp.path().join("b")].into());
    assert_eq!(
        app.message.as_ref().unwrap().text,
        "Hiding git-ignored files"
    );

    // Combined with `M` and `.`.
    let _ = app.apply(Command::ToggleGitFilter);
    assert_eq!(names(&app), ["c", "new"]);
    let _ = app.apply(Command::ToggleGitFilter);
    let _ = app.apply(Command::ToggleHidden);
    let _ = app.apply(Command::ToggleHidden);
    assert_eq!(names(&app), ["a", "b", "c", "d", "new"]);
    let _ = app.apply(Command::ToggleHidden);

    // Inside an ignored directory nothing is hidden.
    let _ = app.apply(Command::ToggleIgnored);
    let _ = app.apply(Command::GoTop);
    let _ = app.apply(Command::MoveDown(1)); // target
    let _ = app.apply(Command::Open);
    let _ = app.apply(Command::ToggleIgnored);
    assert_eq!(app.current_pane().current_dir(), tmp.path().join("target"));
    assert!(app.current_pane().hide_ignored);
    assert!(!app.current_pane().ignore_filter_active());
    assert_eq!(names(&app), ["out"]);
    assert_eq!(
        app.message.as_ref().unwrap().text,
        "Already inside an ignored directory"
    );
    let _ = app.apply(Command::MoveLeft);
    assert!(!names(&app).contains(&"target".to_string()));

    let _ = app.apply(Command::ToggleIgnored);
    assert_eq!(
        app.message.as_ref().unwrap().text,
        "Showing git-ignored files"
    );
    assert_eq!(names(&app).len(), 9);
}
