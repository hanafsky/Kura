use super::*;
use crate::command::Command;
use crate::i18n::{use_lang, Lang};

/// Words that stay English on a Japanese screen: key names, names
/// of things (`git`, `ssh`, `README`, ...), the test's file names
/// and the action names of the key help (added in `untranslated`).
const KEPT: &[&str] = &[
    "kura",
    "Enter",
    "Esc",
    "Space",
    "Tab",
    "BackTab",
    "PageDown",
    "PageUp",
    "Home",
    "End",
    "Down",
    "Left",
    "Right",
    "ctrl",
    "git",
    "ssh",
    "HEAD",
    "Markdown",
    "README",
    "worktree",
    "path",
    "Local",
    "Halfblocks",
    "txt",
    "notes",
    "sub",
    "dir",
    "plan",
    "photos",
    "herdr",
    "pane",
    "proj",
    "prune",
    "SFTP",
    "zip",
    "myhost",
    "config",
    "toml",
    "commands",
    "opener",
    "mpv",
    "true",
    "general",
    "Undo",
    "Moved",
    "item",
    "Kitty",
    "png",
    "Quick",
    "Look",
    "Finder",
    "name",
    "gone",
    "mkdir",
    "move",
    "copy",
    "rename",
    "trash",
    "down",
    "left",
    "right",
    "enter",
    "home",
    "end",
    "pagedown",
    "pageup",
    "esc",
    "space",
    "tab",
    "backtab",
];

/// The English words left on `rows`, besides [`KEPT`] and the
/// action names.
fn untranslated(rows: &[String]) -> Vec<String> {
    let actions: Vec<&str> = crate::keymap::ACTIONS.iter().map(|(n, _, _)| *n).collect();
    let text = rows.join("\n");
    let mut left: Vec<String> = text
        .split(|c: char| !(c.is_ascii_alphabetic() || c == '_'))
        .filter(|w| w.len() >= 3 && !w.contains('_'))
        .filter(|w| !KEPT.contains(w) && !actions.contains(w))
        .map(str::to_string)
        .collect();
    left.sort();
    left.dedup();
    left
}

fn app_with_files() -> (tempfile::TempDir, App) {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("sub")).unwrap();
    std::fs::write(root.join("notes.txt"), "メモ\n").unwrap();
    std::fs::write(root.join("sub/notes.txt"), "hello\n").unwrap();
    let mut app = App::with_panes(
        ratatui_image::picker::Picker::halfblocks(),
        root.clone(),
        root.join("sub"),
        root.clone(),
    )
    .unwrap();
    // Paths are shown from `~`, not the temp folder's name.
    app.homes = vec![root];
    app.current_pane_mut().selected = 1;
    (tmp, app)
}

/// The rows of the screen 80x24, one char per character (the
/// cell after a wide one left out).
fn text_rows(app: &mut App) -> Vec<String> {
    text_rows_w(app, 80)
}

/// [`text_rows`] `w` columns wide.
fn text_rows_w(app: &mut App, w: u16) -> Vec<String> {
    let mut term = Terminal::new(TestBackend::new(w, 24)).unwrap();
    term.draw(|f| ui(f, app)).unwrap();
    let buf = term.backend().buffer();
    (0..24)
        .map(|y| {
            let mut out = String::new();
            let mut x = 0;
            while x < w {
                let s = buf[(x, y)].symbol();
                out.push_str(s);
                x += UnicodeWidthStr::width(s).max(1) as u16;
            }
            out
        })
        .collect()
}

/// The screen of `app` 80x24 in Japanese; fails on English left.
fn check(app: &mut App, what: &str) -> Vec<String> {
    let rows = text_rows(app);
    assert_eq!(
        untranslated(&rows),
        Vec::<String>::new(),
        "{what}:\n{}",
        rows.join("\n")
    );
    rows
}

#[test]
fn the_drop_menu_is_in_japanese_and_a_drag_lights_the_pane() {
    let _ja = use_lang(Lang::Ja);
    let (_tmp, mut app) = app_with_files();
    let paths: Vec<PathBuf> = app
        .left
        .items
        .iter()
        .map(|e| e.path().to_path_buf())
        .collect();
    let _ = app.apply(Command::OfferDrop(paths[..2].to_vec()));
    let rows = check(&mut app, "drop menu");
    assert!(
        rows.iter().any(|r| r.contains("2 件 を")),
        "{}",
        rows.join("\n")
    );
    assert!(rows.iter().any(|r| r.contains("c   ここへコピー")));
    assert!(rows.iter().any(|r| r.contains("m   ここへ移動")));
    assert!(rows.iter().any(|r| r.contains("o   その場所をここで開く")));
    assert!(rows.iter().any(|r| r.contains("やめる")));
    assert!(rows.iter().any(|r| r.contains("h/l: ペインを選ぶ")));
    let list = app.layout.screen.list.expect("the menu is clickable");
    assert_eq!(list.len, 4);
    // The pane they go into is lit; `l` makes it the right one,
    // named in the title.
    let (left, right) = crate::mouse::split_panes(Rect::new(0, 1, 80, 22), app.layout.pane_ratio);
    let lit = |app: &mut App, r: Rect| {
        let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
        term.draw(|f| ui(f, app)).unwrap();
        term.backend().buffer()[(r.x, r.y)].fg == Color::Cyan
    };
    assert!(lit(&mut app, left) && !lit(&mut app, right));
    let _ = app.apply(Command::DropInto(PaneType::Right));
    assert!(!lit(&mut app, left) && lit(&mut app, right));
    let rows = check(&mut app, "drop menu, right pane");
    assert!(
        rows.iter()
            .any(|r| r.contains("2 件 を") && r.contains("sub へ")),
        "{}",
        rows.join("\n")
    );
    let _ = app.apply(Command::Back);

    // While an entry is dragged over the right pane, its border
    // lines are coloured, not its title.
    let _ = app.apply(Command::DragHover(Some(PaneType::Right)));
    let mut term = Terminal::new(TestBackend::new(80, 24)).unwrap();
    term.draw(|f| ui(f, &mut app)).unwrap();
    let buf = term.backend().buffer();
    let (_, right) = crate::mouse::split_panes(Rect::new(0, 1, 80, 22), app.layout.pane_ratio);
    let corner = &buf[(right.x, right.y)];
    assert_eq!(corner.symbol(), "┌");
    assert_eq!(corner.fg, Color::Cyan);
    assert_ne!(buf[(right.x - 1, right.y)].fg, Color::Cyan);
}

#[test]
fn the_main_screens_are_in_japanese() {
    let _ja = use_lang(Lang::Ja);
    let (_tmp, mut app) = app_with_files();
    // The file list with a message and the filters in the title.
    let _ = app.apply(Command::ToggleHidden);
    assert!(check(&mut app, "all shown")[1].contains("[すべて表示]"));
    let _ = app.apply(Command::ToggleHidden);
    let rows = check(&mut app, "file list");
    assert!(rows[23].contains("隠しファイルと"), "{}", rows[23]);
    assert!(rows[1].contains("[隠しなし]"), "{}", rows[1]);
    let _ = app.apply(Command::ToggleHidden);
    // Marks in the status line.
    let _ = app.apply(Command::ToggleMark);
    assert!(check(&mut app, "marks")[23].contains("1 件選択"));
    let _ = app.apply(Command::ToggleMark);

    // `?`: the key help, wide enough for the descriptions.
    let _ = app.apply(Command::Help);
    let rows = text_rows_w(&mut app, 160);
    assert_eq!(
        untranslated(&rows),
        Vec::<String>::new(),
        "{}",
        rows.join("\n")
    );
    assert!(rows[1].contains("キー: ファイル一覧"), "{}", rows[1]);
    assert!(rows.iter().any(|r| r.contains("kura を終了")));
    let _ = app.apply(Command::Back);

    // The delete dialogs.
    for kind in [DeleteKind::Normal, DeleteKind::Permanent] {
        let _ = app.apply(Command::Delete(kind));
        let rows = check(&mut app, "delete");
        assert!(rows.iter().any(|r| r.contains("やめる (y/N)")));
        let _ = app.apply(Command::Back);
    }
    assert!(check(&mut app, "delete cancelled")[23].contains("削除をやめた"));

    // The sort menu.
    let _ = app.apply(Command::SortMenu);
    let rows = check(&mut app, "sort");
    assert!(rows.iter().any(|r| r.contains("更新日時")));
    let _ = app.apply(Command::Back);

    // Copying onto an entry that exists: the paste dialog.
    let _ = app.apply(Command::CopyToOther);
    assert!(matches!(app.mode, Mode::PasteConflict { .. }));
    let rows = check(&mut app, "paste conflict");
    assert!(rows.iter().any(|r| r.contains("o: 上書き")));
    let _ = app.apply(Command::Back);
    assert!(check(&mut app, "copy cancelled")[23].contains("コピーをやめた"));

    // The text preview in the other pane.
    app.toggle_text_preview();
    let rows = check(&mut app, "preview");
    assert!(rows[22].contains("P: プレビューを閉じる"), "{}", rows[22]);
    app.toggle_text_preview();

    // Prompts.
    let _ = app.apply(Command::MakeDirStart);
    assert!(check(&mut app, "mkdir")[22].contains("新しいフォルダ:"));
    let _ = app.apply(Command::Back);
    let _ = app.apply(Command::MarkPattern);
    assert!(check(&mut app, "mark")[22].contains("印を付ける:"));
    let _ = app.apply(Command::Back);
    let _ = app.apply(Command::UnmarkPattern);
    assert!(check(&mut app, "unmark")[22].contains("印を外す:"));
    let _ = app.apply(Command::Back);
    let _ = app.apply(Command::Mask);
    assert!(check(&mut app, "mask")[22].contains("絞り込み (空で解除):"));
    for c in "*.txt".chars() {
        let _ = app.apply(Command::InsertChar(c));
    }
    let _ = app.apply(Command::PatternCommit);
    let rows = check(&mut app, "masked");
    assert!(rows[1].contains("[絞り込み: *.txt]"), "{}", rows[1]);
    assert!(
        rows[23].contains("*.txt とフォルダだけ表示"),
        "{}",
        rows[23]
    );
    let _ = app.apply(Command::InvertMarks);
    assert!(check(&mut app, "inverted")[23].contains("印は"));
    let _ = app.apply(Command::CompareDirs);
    let rows = check(&mut app, "compare menu");
    let text = rows.join("\n");
    assert!(text.contains("フォルダを比べる"), "{text}");
    assert!(text.contains("n  名前：片方だけのもの"), "{text}");
    assert!(text.contains("c  中身：違うものにも（ローカル）"), "{text}");
    assert!(text.contains("Enter: 比べる  =/q/Esc: 閉じる"), "{text}");
    let _ = app.apply(Command::Open);
    let rows = check(&mut app, "compared");
    assert!(rows[23].contains("左だけ "), "{}", rows[23]);
}

#[test]
fn lists_and_dialogs_are_in_japanese() {
    let _ja = use_lang(Lang::Ja);
    let (_tmp, mut app) = app_with_files();
    let dir = app.current_pane().current_dir().to_path_buf();
    let modes = [
        Mode::Changes {
            items: vec![],
            selected: 0,
        },
        Mode::Hosts {
            items: vec!["myhost".into()],
            selected: 0,
        },
        Mode::Dirs {
            kind: crate::history::DirListKind::History,
            items: vec![crate::history::DirRow::new(crate::vfs::Location::Local(
                dir.join("gone"),
            ))],
            selected: 0,
        },
        Mode::Dirs {
            kind: crate::history::DirListKind::Bookmarks,
            items: vec![],
            selected: 0,
        },
        Mode::Dirs {
            kind: crate::history::DirListKind::Zoxide,
            items: vec![],
            selected: 0,
        },
        Mode::Dirs {
            kind: crate::history::DirListKind::Find,
            items: vec![],
            selected: 0,
        },
        Mode::Worktrees {
            items: vec![],
            selected: 0,
        },
        Mode::ConfirmQuit {
            running: 2,
            tasks: 0,
            back: Box::new(Mode::Filer),
        },
        Mode::ConfirmUndo {
            question: "取り消す: notes.txt を移動? (y/n)".into(),
        },
    ];
    for mode in modes {
        let what = format!("{:?}", std::mem::discriminant(&mode));
        app.mode = mode;
        check(&mut app, &what);
    }
    app.mode = Mode::Filer;
}

#[test]
fn the_worktree_list_says_that_the_agents_are_looked_for() {
    let list = || Mode::Worktrees {
        items: vec![],
        selected: 0,
    };
    // The row with the frame of the list.
    let title = |app: &mut App| text_rows(app)[1].clone();
    let (_tmp, mut app) = app_with_files();
    app.mode = list();
    assert!(
        title(&mut app).contains(" Worktrees "),
        "{}",
        title(&mut app)
    );
    app.agent.worktree_agents = crate::worktrees::AgentsLoad::waiting_for_test();
    let en = title(&mut app);
    assert!(en.contains(" Worktrees (looking for agents…) "), "{en}");
    let _ja = use_lang(Lang::Ja);
    let rows = check(&mut app, "worktrees, agents looked for");
    assert!(
        rows[1].contains(" worktree (エージェントを調べている…) "),
        "{}",
        rows[1]
    );
    // Nothing is said once they came.
    app.agent.worktree_agents = crate::worktrees::AgentsLoad::default();
    assert!(
        !title(&mut app).contains("調べている"),
        "{}",
        title(&mut app)
    );
}

#[test]
fn the_plan_screen_is_in_japanese() {
    let _ja = use_lang(Lang::Ja);
    let (_tmp, mut app) = app_with_files();
    let plan = serde_json::json!({
        "version": 1,
        "title": "整理",
        "steps": [
            {"op": "mkdir", "path": "photos"},
            {"op": "move", "from": "notes.txt", "to": "sub/"},
        ],
    });
    app.open_plan(plan, Some("herdr pane w1".into())).unwrap();
    let rows = check(&mut app, "plan");
    assert!(rows[1].contains("AI からの計画: 整理"), "{}", rows[1]);
    assert!(rows.iter().any(|r| r.contains("y/Enter: 実行")));
    assert!(rows[2].contains("警告 1"), "{}", rows[2]);
}

/// The bottom border of the list in the left half of 80 columns.
fn left_footer(app: &mut App) -> String {
    let row = &text_rows(app)[22];
    let mut out = String::new();
    for c in row.chars() {
        if UnicodeWidthStr::width(out.as_str()) >= 40 {
            break;
        }
        out.push(c);
    }
    out
}

#[test]
fn hints_fit_half_of_80_columns() {
    let _ja = use_lang(Lang::Ja);
    let (_tmp, mut app) = app_with_files();
    let km = app.keymap.clone();
    let cases = [
        (
            Mode::Changes {
                items: vec![],
                selected: 0,
            },
            crate::hints::changes(&km, false),
        ),
        (
            Mode::Worktrees {
                items: vec![],
                selected: 0,
            },
            crate::hints::worktrees(&km),
        ),
        (
            Mode::Hosts {
                items: vec![],
                selected: 0,
            },
            crate::hints::hosts(&km),
        ),
        (
            Mode::Dirs {
                kind: crate::history::DirListKind::Bookmarks,
                items: vec![],
                selected: 0,
            },
            crate::hints::dirs(&km, crate::history::DirListKind::Bookmarks),
        ),
    ];
    for (mode, full) in cases {
        app.mode = mode;
        let shown = left_footer(&mut app);
        let hints: Vec<&str> = full.trim().split("  ").collect();
        // The first and the last hint are there, and each one
        // shown is whole.
        let drawn = shown
            .trim_matches(|c| c == '─' || c == '└' || c == '┘')
            .trim();
        assert!(drawn.starts_with(hints[0]), "{shown}");
        assert!(drawn.ends_with(hints[hints.len() - 1]), "{shown}");
        for part in drawn.split("  ") {
            assert!(hints.contains(&part), "cut in the middle: {shown}");
        }
        let width = UnicodeWidthStr::width(shown.as_str());
        assert_eq!(width, 40, "{shown}");
    }
}

#[test]
fn fit_hints_drops_whole_hints_by_display_width() {
    let line = " Enter: 開く  e: 編集  R: 読み直す  W/q/Esc: 閉じる ";
    assert_eq!(fit_hints(line, 100), line);
    // The ones before the last go first, then the first one.
    assert_eq!(
        fit_hints(line, 40),
        " Enter: 開く  e: 編集  W/q/Esc: 閉じる "
    );
    assert_eq!(fit_hints(line, 30), " Enter: 開く  W/q/Esc: 閉じる ");
    assert_eq!(fit_hints(line, 20), " W/q/Esc: 閉じる ");
    assert_eq!(fit_hints(line, 10), "");
}

#[test]
fn english_screens_stay_as_they_were() {
    let (_tmp, mut app) = app_with_files();
    let _ = app.apply(Command::Help);
    let rows = full_screen(&mut app, 160, 24);
    assert!(rows[1].contains("Keys: file list"), "{}", rows[1]);
    assert!(
        rows.iter().any(|r| r.contains("Move down")),
        "{}",
        rows.join("\n")
    );
}

/// The key help drawn `w` columns wide over the left or the right
/// pane shows every description whole, in English and Japanese;
/// the action names only where there is room for them.
#[test]
fn the_key_help_shows_every_description_whole() {
    for lang in [Lang::En, Lang::Ja] {
        let _lang = use_lang(lang);
        for (w, right) in [
            (80, false),
            (80, true),
            (81, false),
            (81, true),
            (120, false),
        ] {
            let (_tmp, mut app) = app_with_files();
            if right {
                app.active = PaneType::Right;
            }
            let _ = app.apply(Command::Help);
            let Mode::Help { rows, .. } = &app.mode else {
                panic!("no help");
            };
            let rows = rows.clone();
            let panes = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
                .split(Rect::new(0, 0, w, 24));
            let pane = panes[usize::from(right)];
            let what = format!("{lang:?} {w} right={right}");
            let mut actions_seen = false;
            for (i, row) in rows.iter().enumerate() {
                if let Mode::Help { selected, .. } = &mut app.mode {
                    *selected = i;
                }
                let mut term = Terminal::new(TestBackend::new(w, 24)).unwrap();
                term.draw(|f| ui(f, &mut app)).unwrap();
                let buf = term.backend().buffer();
                let mut lines = Vec::new();
                for y in 2..22 {
                    // The borders are in place: nothing ran over them.
                    assert_eq!(buf[(pane.x, y)].symbol(), "│", "{what}");
                    assert_eq!(buf[(pane.right() - 1, y)].symbol(), "│", "{what}");
                    let mut line = String::new();
                    let mut x = pane.x + 1;
                    while x < pane.right() - 1 {
                        let s = buf[(x, y)].symbol();
                        line.push_str(s);
                        x += UnicodeWidthStr::width(s).max(1) as u16;
                    }
                    lines.push(line);
                }
                actions_seen |= lines.iter().any(|l| l.contains("move_down"));
                let squeeze =
                    |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
                let shown = squeeze(&lines.join("").replace(">>", ""));
                assert!(
                    shown.contains(&squeeze(&row.description)),
                    "{what}: {:?} cut off:\n{}",
                    row.description,
                    lines.join("\n")
                );
            }
            // Action names at 120 columns, not at 80.
            assert_eq!(actions_seen, w == 120, "{what}");
        }
    }
}
