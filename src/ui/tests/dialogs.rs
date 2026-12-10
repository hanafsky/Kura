use super::*;

fn ask(app: &App, message: &str) -> crate::ask_edit::Ask {
    crate::ask_edit::Ask {
        path: app.launch_dir.join("notes/answer.md"),
        message: crate::ask_edit::clean_message(message),
        deadline: std::time::Instant::now(),
        shown: true,
        editing: false,
        reply: None,
    }
}

fn ask_app() -> (tempfile::TempDir, App) {
    let tmp = tempfile::tempdir().unwrap();
    let app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().to_path_buf(),
    )
    .unwrap();
    (tmp, app)
}

#[test]
fn ask_edit_shows_the_keys_and_what_the_ai_is_told_on_a_small_screen() {
    use crate::i18n::{use_lang, Lang};
    let (_tmp, app) = ask_app();
    let long =
        "このファイルに、来週の会議で話したい議題と、それぞれにかかりそうな時間を書いてください。"
            .repeat(6);
    for lang in [Lang::En, Lang::Ja] {
        let _lang = use_lang(lang);
        let (keys, told) = crate::i18n::pick(
            || ("otherkeys:decline", "neverwhatyouwrite."),
            || ("ほかのキー:断る", "書いた中身は伝えない。"),
        );
        for (w, h) in [(40, 12), (60, 15), (80, 24)] {
            let a = ask(&app, &long);
            let rows = dialog_rows(w, h, |f| draw_ask_edit(f, &a, &app));
            let text = squeezed(&rows);
            let at = |what: &str| text.find(what);
            assert!(
                at(keys).is_some(),
                "{lang:?} {w}x{h}: keys\n{}",
                rows.join("\n")
            );
            assert!(
                at(told).is_some(),
                "{lang:?} {w}x{h}: told\n{}",
                rows.join("\n")
            );
            assert!(
                text.contains("saved/cancelled/timeout"),
                "{lang:?} {w}x{h}\n{}",
                rows.join("\n")
            );
            if h < 24 {
                // The message is cut short, above the keys.
                let cut = at("…").expect("message cut");
                assert!(cut < at(keys).unwrap(), "{}", rows.join("\n"));
            } else {
                // Room enough: the whole message, as before.
                assert!(
                    text.contains("書いてください。\u{201d}"),
                    "{}",
                    rows.join("\n")
                );
            }
        }
    }
}

#[test]
fn ask_edit_keeps_its_size_on_a_large_screen() {
    let (_tmp, app) = ask_app();
    let a = ask(&app, "Write the agenda for next week");
    let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
    term.draw(|f| draw_ask_edit(f, &a, &app)).unwrap();
    let old = centered_rect(70, 40, Rect::new(0, 0, 120, 40));
    let buf = term.backend().buffer();
    // The frame is where it always was.
    assert_eq!(buf[(old.x, old.y)].symbol(), "┌");
    assert_eq!(buf[(old.right() - 1, old.bottom() - 1)].symbol(), "┘");
}

#[test]
fn the_quit_question_shows_on_a_small_screen() {
    shows_on_small_screens(
        "quit",
        || {
            vec![Tr::new("Quit anyway? (y/n)", "それでも終了? (y/n)")
                .get()
                .into()]
        },
        |f| draw_confirm_quit(f, 2, 3),
    );
}

#[test]
fn the_undo_dialog_shows_what_happens_on_a_small_screen() {
    shows_on_small_screens(
        "undo",
        || {
            vec![
                "notes.txt".into(),
                Tr::new("go to the Trash.", "ゴミ箱へ移す。").get().into(),
                Tr::new(
                    "y: undo   other keys: cancel",
                    "y: 取り消す   ほかのキー: やめる",
                )
                .get()
                .into(),
            ]
        },
        |f| draw_confirm_undo(f, "Undo: move notes.txt? (y/n)"),
    );
}

#[test]
fn the_reload_keys_show_with_many_long_changes() {
    let changes: Vec<String> = (0..12)
        .map(|i| format!("[ai] deny に追加: ~/とても長いフォルダの名前/その{i}/秘密の書類"))
        .collect();
    shows_on_small_screens(
        "reload",
        || {
            vec![Tr::new(
                "(y: reload / other key: keep the current config)",
                "(y: 読み直す / ほかのキー: 今の設定のまま)",
            )
            .get()
            .into()]
        },
        |f| draw_confirm_reload(f, &changes),
    );
}

#[test]
fn the_paste_conflict_keys_show_with_a_long_name() {
    let (_tmp, app) = paste_conflict_app();
    let Mode::PasteConflict { pending } = &app.mode else {
        unreachable!()
    };
    shows_on_small_screens(
        "paste conflict",
        || {
            vec![
                Tr::new(
                    "o: Overwrite   s: Skip   b: Keep both",
                    "o: 上書き   s: 飛ばす   b: 両方残す",
                )
                .get()
                .into(),
                Tr::new(
                    "O / S / B: apply to all remaining",
                    "O / S / B: 残りすべてに同じ答え",
                )
                .get()
                .into(),
                "Esc:".into(),
            ]
        },
        |f| draw_paste_conflict(f, pending),
    );
}

#[test]
fn the_transfer_keys_show_with_a_long_reason() {
    let (_tmp, app) = paste_conflict_app();
    let Mode::PasteConflict { pending } = &app.mode else {
        unreachable!()
    };
    let reason = format!(
        "{} は AI に読ませない場所（[ai] deny）にある",
        "とても長いフォルダの名前/".repeat(8)
    );
    shows_on_small_screens(
        "transfer",
        || {
            vec![crate::i18n::pick(
                || "anyway   other keys: cancel".into(),
                || "ほかのキー: やめる".into(),
            )]
        },
        |f| draw_confirm_transfer(f, pending, &reason),
    );
}

#[test]
fn ask_edit_shows_a_short_message_whole() {
    let (_tmp, app) = ask_app();
    let a = ask(&app, "Write the agenda");
    let rows = dialog_rows(40, 12, |f| draw_ask_edit(f, &a, &app));
    let text = squeezed(&rows);
    assert!(
        text.contains("\u{201c}Writetheagenda\u{201d}"),
        "{}",
        rows.join("\n")
    );
    assert!(!text.contains('…'), "{}", rows.join("\n"));
}

#[test]
fn fit_dialog_keeps_the_old_size_on_a_wide_screen() {
    let area = Rect::new(0, 0, 160, 48);
    let paras = [
        Para::new("A question", Style::default(), 1),
        Para::blank(),
        Para::new("y: yes   other keys: no", Style::default(), Para::KEEP),
    ];
    let (popup, lines) = fit_dialog(area, 70, 40, &paras);
    assert_eq!(popup, centered_rect(70, 40, area));
    assert_eq!(lines.len(), 3);
}

#[test]
fn fit_dialog_cuts_by_level_and_never_the_kept_rows() {
    let area = Rect::new(0, 0, 30, 7); // 5 rows inside
    let paras = [
        Para::new("head", Style::default(), 1),
        Para::blank(),
        Para::new("word ".repeat(40), Style::default(), 2),
        Para::blank(),
        Para::new("keys one", Style::default(), Para::KEEP),
        Para::new("keys two", Style::default(), Para::KEEP),
    ];
    let (popup, lines) = fit_dialog(area, 70, 40, &paras);
    assert!(popup.height <= area.height && popup.width <= area.width);
    let text: Vec<String> = lines.iter().map(ToString::to_string).collect();
    // Blank rows go first, then the level-2 text; level 1 stays.
    assert_eq!(text.len(), 5, "{text:?}");
    assert_eq!(text[0], "head");
    assert!(
        text[1].starts_with("word") && text[2].ends_with('…'),
        "{text:?}"
    );
    assert_eq!(&text[3..], ["keys one", "keys two"]);
    // Even when the kept rows alone overflow, they are not cut by us.
    let tiny = Rect::new(0, 0, 30, 3);
    let (_, lines) = fit_dialog(tiny, 70, 40, &paras);
    let text: Vec<String> = lines.iter().map(ToString::to_string).collect();
    assert_eq!(text, ["keys one", "keys two"]);
}

#[test]
fn delete_dialog_shows_names_and_fits_small_terminal() {
    let items: Vec<PathBuf> = (0..25).map(|i| PathBuf::from(format!("/d/f{i}"))).collect();
    let screen = render(&items, DeleteKind::Permanent, 60, 10);
    assert!(screen.contains("Permanently delete 25 item(s)?"));
    assert!(screen.contains("f0"));
    assert!(screen.contains("more"));
    assert!(screen.contains("(y/N)"));

    let screen = render(&items[..2], DeleteKind::Normal, 80, 30);
    assert!(screen.contains("Move 2 item(s) to Trash?"));
    assert!(screen.contains("f1"));
    assert!(screen.contains("(y/N)"));
    assert!(!screen.contains("cannot be undone"));
}
