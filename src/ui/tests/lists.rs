use super::*;

#[test]
fn drawing_the_agent_changes_reads_the_disk_only_until_told_it_changed() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().to_path_buf(),
    )
    .unwrap();
    let f = tmp.path().join("made.txt");
    std::fs::write(&f, "x").unwrap();
    app.mode = Mode::Changes {
        items: vec![f.clone()],
        selected: 0,
    };
    let deleted = |app: &mut App| full_screen(app, 100, 10).join("\n").contains("(deleted)");
    assert!(!deleted(&mut app));
    // Gone, but the screen is not re-read on every frame.
    std::fs::remove_file(&f).unwrap();
    assert!(!deleted(&mut app));
    // The watcher tells...
    app.handle_fs_event(&crate::watch::FsEvent::Changed(vec![f.clone()]));
    assert!(deleted(&mut app));
    // ...or `R`.
    std::fs::write(&f, "x").unwrap();
    assert!(deleted(&mut app));
    let _ = app.apply(crate::command::Command::Refresh);
    assert!(!deleted(&mut app));
}

#[test]
fn changes_footer_says_send_inside_tmux() {
    let tmux = crate::ade::Ade::Tmux(crate::ade::TmuxEnv {
        socket: "/s/tmux".into(),
        pane_id: "%1".into(),
        send_confirm_always: false,
    });
    let km = crate::keymap::Keymap::default();
    assert!(changes_footer(&tmux, false, &km).contains("Y: send @path"));
}

#[test]
fn changes_footer_says_send_inside_rex() {
    let rex = crate::ade::Ade::Rex(crate::ade::RexEnv {
        program: "rex".into(),
        server: None,
        block_id: "block:01a2".into(),
        send_confirm_always: false,
    });
    let km = crate::keymap::Keymap::default();
    assert!(changes_footer(&rex, false, &km).contains("Y: send @path"));
}

#[test]
fn changes_footer_says_send_only_inside_tui_herdr() {
    use crate::ade::{Ade, HerdrEnv};
    let herdr = Ade::Herdr(HerdrEnv {
        socket: "/s/herdr.sock".into(),
        pane_id: None,
        workspace_id: None,
        tab_id: None,
        send_confirm_always: false,
    });
    let km = crate::keymap::Keymap::default();
    assert!(changes_footer(&herdr, false, &km).contains("Y: send @path"));
    let core = Ade::HerdrCore {
        terminal_id: "t1".into(),
    };
    for ade in [Ade::None, core] {
        assert!(changes_footer(&ade, false, &km).contains("Y: copy @path"));
        // Claude Code connected with `/ide`.
        assert!(changes_footer(&ade, true, &km).contains("Y: send @path"));
    }
}

#[test]
fn the_zoxide_list_shows_what_was_typed() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().to_path_buf(),
    )
    .unwrap();
    app.zoxide.query = "dev ku".into();
    app.mode = Mode::Dirs {
        kind: crate::history::DirListKind::Zoxide,
        items: vec![crate::history::DirRow::new(crate::vfs::Location::Local(
            tmp.path().join("gone"),
        ))],
        selected: 0,
    };
    app.background
        .dir_checks
        .ask(&tmp.path().join("gone"), std::time::Instant::now());
    let mut term = Terminal::new(TestBackend::new(200, 12)).unwrap();
    term.draw(|f| ui(f, &mut app)).unwrap();
    let rows: Vec<String> = {
        let buf = term.backend().buffer();
        (0..12)
            .map(|y| (0..100).map(|x| buf[(x, y)].symbol()).collect())
            .collect()
    };
    let text = rows.join("\n");
    assert!(text.contains(" zoxide dev ku_ "), "{text}");
    assert!(text.contains("(gone)"), "{text}");
    assert!(text.contains("Esc: close"), "{text}");
    // Nothing left after narrowing down.
    app.mode = Mode::Dirs {
        kind: crate::history::DirListKind::Zoxide,
        items: vec![],
        selected: 0,
    };
    term.draw(|f| ui(f, &mut app)).unwrap();
    let buf = term.backend().buffer();
    let text: String = (0..12)
        .map(|y| (0..100).map(|x| buf[(x, y)].symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("No matching folder"), "{text}");
}

#[test]
fn the_files_found_show_the_name_first_then_the_folder() {
    use crate::history::{DirListKind, DirRow};
    use crate::i18n::{use_lang, Lang};
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().into(),
    )
    .unwrap();
    app.find.query = "kaigi".into();
    let row = |path: &str, is_dir| DirRow {
        location: crate::vfs::Location::Local(PathBuf::from("/").join(path)),
        is_dir,
    };
    let items = vec![
        row("notes/weekly/会議メモ.md", false),
        row("会議", true),
        row("a/very/long/way/down/to/the/最後/会議資料.pptx", false),
    ];
    for (lang, title) in [(Lang::En, " Find kaigi_ "), (Lang::Ja, " 探す kaigi_ ")] {
        let _lang = use_lang(lang);
        let rows = dialog_rows(44, 8, |f| {
            draw_dirs(f, f.area(), &app, DirListKind::Find, &items, 0);
        });
        let text = rows.join("\n");
        assert!(rows[0].contains(title), "{text}");
        assert!(rows[1].contains(">> 会議メモ.md  notes/weekly/"), "{text}");
        assert!(rows[2].contains("   会議/ "), "{text}");
        assert!(rows[3].contains("会議資料.pptx  "), "{text}");
        assert!(rows[3].contains("/…/the/最後/"), "{text}");
        // Too narrow for the folder: the name stays.
        let rows = dialog_rows(20, 8, |f| {
            draw_dirs(f, f.area(), &app, DirListKind::Find, &items, 0);
        });
        assert!(rows[3].contains("会議資料.pptx"), "{}", rows.join("\n"));
        let none = dialog_rows(44, 8, |f| {
            draw_dirs(f, f.area(), &app, DirListKind::Find, &[], 0);
        });
        let text = Tr::new("No matching file", "一致するファイルがない").get();
        assert!(none[1].contains(text), "{}", none.join("\n"));
    }
}

#[test]
fn the_folder_lists_keep_the_last_folder_of_long_paths() {
    use crate::history::{DirListKind, DirRow};
    use crate::i18n::{use_lang, Lang};
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().into(),
    )
    .unwrap();
    let deep = PathBuf::from("/x/dev/project/src/components/widgets");
    let items = vec![
        DirRow::new(crate::vfs::Location::Local(deep.join("alpha"))),
        DirRow::new(crate::vfs::Location::Local(deep.join("beta"))),
        DirRow::new(crate::vfs::Location::Local(deep.join("資料").join("会議"))),
    ];
    app.background.dir_checks.learn(
        &deep.join("資料").join("会議"),
        false,
        std::time::Instant::now(),
    );
    let inner = |r: &str| r.trim_end_matches('│').trim_end().to_string();
    for lang in [Lang::En, Lang::Ja] {
        let _lang = use_lang(lang);
        let gone = Tr::new(" (gone)", " (消えた)").get();
        for kind in [
            DirListKind::History,
            DirListKind::Bookmarks,
            DirListKind::Zoxide,
        ] {
            let rows = dialog_rows(30, 8, |f| {
                draw_dirs(f, f.area(), &app, kind, &items, 0);
            });
            let text = rows.join("\n");
            assert!(inner(&rows[1]).ends_with("/alpha"), "{text}");
            assert!(inner(&rows[2]).ends_with("/beta"), "{text}");
            assert!(rows[1].contains("/…/"), "{text}");
            assert!(inner(&rows[3]).ends_with(&format!("/会議{gone}")), "{text}");
            // Too narrow for both: the name stays, `(gone)` goes.
            let rows = dialog_rows(16, 8, |f| {
                draw_dirs(f, f.area(), &app, kind, &items, 0);
            });
            let text = rows.join("\n");
            assert!(inner(&rows[3]).ends_with("/会議"), "{text}");
            assert!(!rows[3].contains('('), "{text}");
            assert!(inner(&rows[1]).ends_with("/alpha"), "{text}");
        }
    }
}
