use super::*;

#[test]
fn the_send_target_keys_show_on_a_narrow_screen() {
    let agents = vec![
        crate::ade::Agent::claude_ide(),
        crate::ade::Agent {
            pane_id: "w1-3".into(),
            workspace_id: "w1".into(),
            tab_id: "t1".into(),
            agent: Some("codex".into()),
            name: Some("レビュー係".into()),
            cwd: None,
        },
    ];
    shows_on_small_screens(
        "send target",
        || {
            vec![
                Tr::new(
                    "(Enter: send, Esc/q: cancel)",
                    "(Enter: 送る, Esc/q: やめる)",
                )
                .get()
                .into(),
                "codex\"レビュー係\"(w1-3)".into(),
            ]
        },
        |f| {
            draw_send_target(f, &agents, 0);
        },
    );
}

/// The menus drawn by `ui` (sort, drop) show every label and key on a
/// narrow screen, in English and Japanese.
#[test]
fn the_sort_and_drop_menus_show_their_labels_on_a_narrow_screen() {
    use crate::i18n::{use_lang, Lang};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    std::fs::write(root.join("a.txt"), "a").unwrap();
    std::fs::write(root.join("b.txt"), "b").unwrap();
    let mut app = App::with_dir(ratatui_image::picker::Picker::halfblocks(), root.clone()).unwrap();
    for lang in [Lang::En, Lang::Ja] {
        let _lang = use_lang(lang);
        for (w, h) in [(40, 12), (60, 15)] {
            let _ = app.apply(crate::command::Command::SortMenu);
            let rows = dialog_rows(w, h, |f| ui(f, &mut app));
            let text = squeezed(&rows);
            let want: String = tf!("Directories first: {}", "フォルダを先に: {}", "")
                .split_whitespace()
                .collect();
            assert!(
                text.contains(&want),
                "sort {lang:?} {w}x{h}\n{}",
                rows.join("\n")
            );
            let _ = app.apply(crate::command::Command::Back);

            let paths = vec![root.join("a.txt"), root.join("b.txt")];
            let _ = app.apply(crate::command::Command::OfferDrop(paths));
            let rows = dialog_rows(w, h, |f| ui(f, &mut app));
            let text = squeezed(&rows);
            let want: String = Tr::new("h/l: choose the pane", "h/l: ペインを選ぶ")
                .get()
                .split_whitespace()
                .collect();
            assert!(
                text.contains(&want),
                "drop {lang:?} {w}x{h}\n{}",
                rows.join("\n")
            );
            let _ = app.apply(crate::command::Command::Back);
        }
    }
}

/// The copy menu (`t`) shows every key and label, and how to leave it,
/// on a narrow screen, however long the name copied; in English and
/// Japanese. The name is shown harmless.
#[test]
fn the_copy_menu_shows_its_keys_on_a_narrow_screen() {
    use crate::copy_names::{CopyAs, CANCEL};
    use crate::i18n::{use_lang, Lang};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    // Within 255 bytes (the limit of Linux; 3 bytes each), 120 cells wide.
    let long = format!("{}.txt", "長い名前".repeat(15));
    assert!(long.len() <= 255);
    std::fs::write(root.join(&long), "a").unwrap();
    std::fs::write(root.join(EVIL), "a").unwrap();
    let mut app = App::with_dir(ratatui_image::picker::Picker::halfblocks(), root.clone()).unwrap();
    for lang in [Lang::En, Lang::Ja] {
        let _lang = use_lang(lang);
        for (w, h) in [(40, 12), (60, 15), (120, 30)] {
            for name in [long.as_str(), EVIL] {
                app.current_pane_mut().marked.clear();
                app.current_pane_mut().marked.insert(root.join(name));
                let _ = app.apply(crate::command::Command::CopyNames);
                assert!(matches!(app.mode, Mode::CopyNames { .. }));
                let rows = dialog_rows(w, h, |f| ui(f, &mut app));
                if name == EVIL {
                    harmless(&rows);
                }
                let text = squeezed(&rows);
                let wants = CopyAs::ALL
                    .iter()
                    .map(|how| format!("{}{}", how.key(), how.label().get()))
                    .chain([
                        format!("Esc{}", CANCEL.get()),
                        Tr::new("Esc: cancel", "Esc: やめる").get().to_string(),
                    ]);
                for want in wants {
                    let want: String = want.split_whitespace().collect();
                    assert!(
                        text.contains(&want),
                        "{want} {lang:?} {w}x{h}\n{}",
                        rows.join("\n")
                    );
                }
                let _ = app.apply(crate::command::Command::Back);
            }
        }
    }
}

/// The command menu (`:`) lists kura's own commands with their key,
/// also without commands of the config file.
/// One name with a line break shows on one row, as one entry (no `…`).
#[test]
fn the_copy_menu_shows_one_name_with_a_line_break_as_one() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    std::fs::write(root.join("x\ny.txt"), "a").unwrap();
    let mut app = App::with_dir(ratatui_image::picker::Picker::halfblocks(), root.clone()).unwrap();
    app.current_pane_mut().marked.insert(root.join("x\ny.txt"));
    let _ = app.apply(crate::command::Command::CopyNames);
    let rows = dialog_rows(100, 15, |f| ui(f, &mut app));
    let row = rows
        .iter()
        .find(|r| r.contains("n   Name"))
        .expect("the name row");
    assert!(row.contains("x?y.txt"), "{row}");
    assert!(!row.contains('…'), "{row}");
}

#[test]
fn the_command_menu_lists_copy_names_with_its_key() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().into(),
    )
    .unwrap();
    let _ = app.apply(crate::command::Command::CommandMenu);
    let rows = dialog_rows(100, 15, |f| ui(f, &mut app));
    let text = squeezed(&rows);
    assert!(text.contains("Copynames/pathst"), "{}", rows.join("\n"));
    // Where to add commands of one's own, while there are none.
    let hint = "[[commands]]inconfig.toml";
    assert!(text.contains(hint), "{}", rows.join("\n"));
    let _ = app.apply(crate::command::Command::Back);
    app.externals = vec![crate::external::tests::external(
        "One",
        "true",
        crate::external::RunMode::Terminal,
    )];
    let _ = app.apply(crate::command::Command::CommandMenu);
    let rows = dialog_rows(100, 15, |f| ui(f, &mut app));
    assert!(!squeezed(&rows).contains(hint), "{}", rows.join("\n"));
}
