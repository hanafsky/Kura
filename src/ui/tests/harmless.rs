use super::*;

#[test]
fn the_paste_conflict_makes_the_name_harmless() {
    // An escape sequence and a right-to-left override in the name.
    let (_tmp, app) = paste_conflict_app_named("a\u{1b}[2Jb\u{202e}txt.exe");
    let Mode::PasteConflict { pending } = &app.mode else {
        unreachable!()
    };
    let rows = dialog_rows(60, 15, |f| draw_paste_conflict(f, pending));
    let text = rows.concat();
    assert!(!text.contains('\u{1b}'), "{text:?}");
    assert!(!text.contains('\u{202e}'), "{text:?}");
    assert!(text.contains("a?[2Jb?txt.exe"), "{}", rows.join("\n"));
}

/// An app in a folder named [`EVIL`] holding a file named so, the
/// cursor on it.
fn evil_app() -> (tempfile::TempDir, App) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap().join(EVIL);
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join(EVIL), "a").unwrap();
    let app = App::with_dir(ratatui_image::picker::Picker::halfblocks(), dir).unwrap();
    (tmp, app)
}

#[test]
fn the_pane_title_makes_the_folder_name_harmless() {
    let (_tmp, mut app) = evil_app();
    // Wide enough for the whole path in the title (the second row).
    let rows = dialog_rows(300, 12, |f| ui(f, &mut app));
    harmless(&rows[1..2]);
}

#[test]
fn the_git_branch_is_harmless() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().into(),
    )
    .unwrap();
    let mut git = crate::git::GitStatus::default();
    git.branch = Some(EVIL.into());
    app.left.git = Some(git);
    harmless(&dialog_rows(100, 12, |f| ui(f, &mut app)));
}

#[test]
fn the_rename_prompt_makes_the_names_harmless() {
    let (_tmp, mut app) = evil_app();
    let _ = app.apply(crate::command::Command::RenameStart);
    assert!(matches!(app.mode, Mode::Rename { .. }));
    let rows = dialog_rows(100, 12, |f| ui(f, &mut app));
    assert!(
        rows.iter()
            .any(|r| r.contains("rename: a?[2Jb?txt.exe -> a?[2Jb?txt.exe")),
        "{}",
        rows.join("\n")
    );
    harmless(&rows);
}

#[test]
fn the_undo_question_makes_the_name_harmless() {
    let question = format!("Undo: Renamed {EVIL} to x? (y/n)");
    harmless(&dialog_rows(80, 15, |f| draw_confirm_undo(f, &question)));
}

#[test]
fn the_viewer_and_preview_titles_make_the_name_harmless() {
    let doc = crate::text_view::TextDoc::plain(EVIL.into(), "x");
    let content = PreviewContent::Text(doc);
    harmless(&dialog_rows(80, 10, |f| {
        draw_text_preview(
            f,
            f.area(),
            &content,
            &crate::keymap::Keymap::default(),
            None,
        );
    }));
    let (_tmp, mut app) = evil_app();
    let _ = app.apply(crate::command::Command::Open);
    assert!(matches!(app.mode, Mode::Viewer { .. }), "not in the viewer");
    harmless(&dialog_rows(80, 10, |f| ui(f, &mut app)));
}

#[test]
fn a_message_in_the_text_preview_is_harmless() {
    // An error from the host, for one.
    let content = PreviewContent::Message(format!("Cannot read: {EVIL}"));
    harmless(&dialog_rows(80, 10, |f| {
        draw_text_preview(
            f,
            f.area(),
            &content,
            &crate::keymap::Keymap::default(),
            None,
        );
    }));
}

#[test]
fn the_worktrees_make_branches_paths_and_agents_harmless() {
    let tmp = tempfile::tempdir().unwrap();
    let app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().into(),
    )
    .unwrap();
    let wt = |branch: &str, path: &str, agents: Vec<String>| crate::worktrees::Worktree {
        path: PathBuf::from("/w").join(path),
        head: None,
        branch: Some(branch.into()),
        detached: false,
        bare: false,
        locked: false,
        prunable: false,
        agents,
    };
    for items in [
        vec![wt(EVIL, "p", vec![])],
        vec![wt("main", EVIL, vec![])],
        vec![wt("main", "p", vec![format!("claude \"{EVIL}\" (%1)")])],
    ] {
        harmless(&dialog_rows(100, 8, |f| {
            draw_worktrees(f, f.area(), &app, &items, 0);
        }));
    }
}

#[test]
fn the_plan_screen_makes_a_failed_steps_error_harmless() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let mut app = App::with_dir(ratatui_image::picker::Picker::halfblocks(), root.clone()).unwrap();
    let plan = serde_json::json!({
        "version": 1,
        "title": "t",
        "steps": [{"op": "mkdir", "path": "photos"}],
    });
    app.open_plan(plan, None).unwrap();
    // As the OS or an sftp server may say it.
    let error = format!("No such file: {EVIL}");
    app.plan.as_mut().unwrap().rows[0].outcome = Some(crate::plan::Outcome2::Failed(error.clone()));
    harmless(&dialog_rows(160, 20, |f| ui(f, &mut app)));
    // What goes back to the sender is as it was.
    let result = app.plan.as_ref().unwrap().result();
    assert_eq!(result["steps"][0]["error"], error.as_str());
}

#[test]
fn the_agent_changes_make_the_paths_harmless() {
    let (_tmp, mut app) = evil_app();
    // The start folder (the title) and a changed file (a row).
    let dir = app.launch_dir.clone();
    harmless(&dialog_rows(300, 10, |f| {
        draw_changes(f, f.area(), &app, &[dir.join(EVIL)], 0);
    }));
    app.launch_dir = PathBuf::from("/plain");
    harmless(&dialog_rows(300, 10, |f| {
        draw_changes(f, f.area(), &app, &[dir.join(EVIL)], 0);
    }));
    harmless(&dialog_rows(300, 10, |f| {
        draw_changes(f, f.area(), &app, &[PathBuf::from("/plain").join(EVIL)], 0);
    }));
}

#[test]
fn my_changes_make_the_paths_harmless() {
    let (_tmp, mut app) = evil_app();
    let entry = |from: &str| -> crate::human_log::Entry {
        serde_json::from_value(serde_json::json!({
            "time": "2026-12-09T00:00:00.000Z",
            "seq": 1,
            "op": "rename",
            "from": from,
            "to": "/plain/b",
            "result": "ok",
            "group": "g",
            "instance": {"pid": 1, "started": "2026-12-09T00:00:00Z"},
        }))
        .unwrap()
    };
    // The start folder (the title), then a path from the log (a row).
    harmless(&dialog_rows(300, 10, |f| {
        draw_my_changes(f, f.area(), &app, &[entry("/plain/a")], 0);
    }));
    app.launch_dir = PathBuf::from("/plain");
    harmless(&dialog_rows(300, 10, |f| {
        draw_my_changes(f, f.area(), &app, &[entry(&format!("/x/{EVIL}"))], 0);
    }));
}

#[test]
fn the_hosts_make_the_names_harmless() {
    // The local folder, then a host from `~/.ssh/config`.
    let (_tmp, app) = evil_app();
    harmless(&dialog_rows(300, 10, |f| {
        draw_hosts(f, f.area(), &app, &["plain".into()], 0);
    }));
    let tmp = tempfile::tempdir().unwrap();
    let app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().into(),
    )
    .unwrap();
    harmless(&dialog_rows(300, 10, |f| {
        draw_hosts(f, f.area(), &app, &[EVIL.into()], 0);
    }));
}

#[test]
fn the_folder_lists_make_the_folders_harmless() {
    use crate::history::{DirListKind, DirRow};
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().into(),
    )
    .unwrap();
    let rows = |name: &str| {
        vec![DirRow::new(crate::vfs::Location::Local(
            PathBuf::from("/x").join(name),
        ))]
    };
    for kind in [
        DirListKind::History,
        DirListKind::Bookmarks,
        DirListKind::Zoxide,
    ] {
        harmless(&dialog_rows(200, 10, |f| {
            draw_dirs(f, f.area(), &app, kind, &rows(EVIL), 0);
        }));
    }
    // What was typed to narrow zoxide's list down (pasted, maybe).
    app.zoxide.query = EVIL.into();
    harmless(&dialog_rows(200, 10, |f| {
        draw_dirs(f, f.area(), &app, DirListKind::Zoxide, &rows("plain"), 0);
    }));
}

#[test]
fn the_files_found_are_drawn_harmless() {
    use crate::history::{DirListKind, DirRow};
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().into(),
    )
    .unwrap();
    let found = |path: &str| {
        vec![DirRow {
            location: crate::vfs::Location::Local(PathBuf::from("/").join(path)),
            is_dir: false,
        }]
    };
    // The name, the folder it is in and what was typed.
    for (path, query) in [(EVIL, ""), (&*format!("{EVIL}/x"), ""), ("x/plain", EVIL)] {
        app.find.query = query.into();
        harmless(&dialog_rows(200, 10, |f| {
            draw_dirs(f, f.area(), &app, DirListKind::Find, &found(path), 0);
        }));
    }
}

#[test]
fn the_input_lines_make_what_is_typed_harmless() {
    let tmp = tempfile::tempdir().unwrap();
    let mut app = App::with_dir(
        ratatui_image::picker::Picker::halfblocks(),
        tmp.path().into(),
    )
    .unwrap();
    for mode in [
        Mode::Search { query: EVIL.into() },
        Mode::MakeDir {
            buffer: EVIL.into(),
        },
        Mode::Pattern {
            kind: crate::mode::PatternKind::Mark,
            buffer: EVIL.into(),
        },
    ] {
        app.mode = mode;
        harmless(&dialog_rows(100, 10, |f| ui(f, &mut app)));
    }
}

#[test]
fn the_delete_dialog_makes_the_names_harmless() {
    let items = vec![PathBuf::from("/x").join(EVIL), PathBuf::from("/x/b")];
    let text = render(&items, DeleteKind::Normal, 60, 15);
    harmless(&[text]);
}

#[test]
fn the_pane_list_makes_the_names_harmless() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    std::fs::write(root.join(EVIL), "a").unwrap();
    let mut app = App::with_dir(ratatui_image::picker::Picker::halfblocks(), root.clone()).unwrap();
    harmless(&dialog_rows(80, 12, |f| ui(f, &mut app)));
}

#[test]
fn the_drop_menu_makes_the_name_harmless() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let outside = tmp.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join(EVIL), "a").unwrap();
    let mut app = App::with_dir(ratatui_image::picker::Picker::halfblocks(), root.clone()).unwrap();
    let _ = app.apply(crate::command::Command::OfferDrop(vec![outside.join(EVIL)]));
    assert!(matches!(app.mode, Mode::Drop { .. }));
    harmless(&dialog_rows(100, 15, |f| ui(f, &mut app)));
    // What is dropped is the file itself.
    let Mode::Drop { offer, .. } = &app.mode else {
        unreachable!()
    };
    assert_eq!(offer.paths, vec![outside.join(EVIL)]);
}

#[test]
fn the_send_target_makes_the_agent_names_harmless() {
    let agents = vec![crate::ade::Agent {
        pane_id: "w1-3".into(),
        workspace_id: "w1".into(),
        tab_id: "t1".into(),
        agent: Some("codex".into()),
        name: Some(EVIL.into()),
        cwd: None,
    }];
    harmless(&dialog_rows(80, 12, |f| {
        draw_send_target(f, &agents, 0);
    }));
}

#[test]
fn the_transfer_reason_is_harmless() {
    let (_tmp, app) = paste_conflict_app();
    let Mode::PasteConflict { pending } = &app.mode else {
        unreachable!()
    };
    let reason = format!("{EVIL} is denied to AI by *.exe (config)");
    harmless(&dialog_rows(80, 15, |f| {
        draw_confirm_transfer(f, pending, &reason);
    }));
}
