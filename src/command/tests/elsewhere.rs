use super::*;
use crate::vfs::{mem::MemFs, Fs, Location};
use crate::watch::FsEvent;

fn remote(path: &str) -> Location {
    Location::Remote {
        host: "web".into(),
        path: path.into(),
    }
}

/// `app.left` lists `/r` on `fs`; the right pane is the local `dir`.
fn app_with(dir: &Path, fs: &Arc<MemFs>) -> App {
    let mut app = app_in(dir);
    app.left = Pane::with_fs(Arc::<MemFs>::clone(fs), remote("/r")).unwrap();
    app
}

fn fake() -> Arc<MemFs> {
    MemFs::with(&["/r/sub"], &[("/r/a.txt", "hello"), ("/r/sub/b", "b")])
}

fn info(app: &App) -> &str {
    app.message.as_ref().map_or("", |m| m.text.as_str())
}

#[test]
fn patterns_and_the_mask_work_on_a_host_and_keep_case() {
    let tmp = abcd();
    let memfs = MemFs::with(&["/r/sub"], &[("/r/a.txt", ""), ("/r/B.TXT", "")]);
    let mut app = app_with(tmp.path(), &memfs);
    assert!(!app.left.ignores_case());
    type_pattern(&mut app, Command::MarkPattern, "*.txt");
    assert_eq!(app.left.marked, [PathBuf::from("/r/a.txt")].into());
    let _ = app.apply(Command::InvertMarks);
    assert_eq!(
        app.left.marked,
        [PathBuf::from("/r/sub"), PathBuf::from("/r/B.TXT")].into()
    );
    type_pattern(&mut app, Command::UnmarkPattern, "*/");
    assert_eq!(app.left.marked, [PathBuf::from("/r/B.TXT")].into());
    type_pattern(&mut app, Command::Mask, "*.TXT");
    assert_eq!(names(&app), ["sub", "B.TXT"]);
    assert_eq!(info(&app), "Showing only *.TXT and the folders");
}

#[test]
fn startup_hide_works_on_a_host() {
    let tmp = abcd();
    let memfs = MemFs::with(
        &["/r/sub"],
        &[
            ("/r/a.txt", ""),
            ("/r/a.txt:Zone.Identifier", ""),
            ("/r/.env", ""),
        ],
    );
    let mut app = app_with(tmp.path(), &memfs);
    assert_eq!(names(&app), ["sub", ".env", "a.txt"]);
    let _ = app.apply(Command::ToggleHidden);
    assert_eq!(
        names(&app),
        ["sub", ".env", "a.txt", "a.txt:Zone.Identifier"]
    );
    let _ = app.apply(Command::ToggleHidden);
    assert_eq!(names(&app), ["sub", "a.txt"]);
}

#[test]
fn a_host_is_compared_by_name_time_and_size_but_not_contents() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("a.txt"), "hello").unwrap();
    fs::write(tmp.path().join("c"), "").unwrap();
    let mut app = app_with(tmp.path(), &fake());
    let _ = app.apply(Command::Compare(CompareBy::Size));
    assert_eq!(
        app.left.marked,
        [PathBuf::from("/r/sub")].into_iter().collect()
    );
    assert_eq!(
        app.right.marked,
        [tmp.path().join("c")].into_iter().collect()
    );
    assert_eq!(info(&app), "Left only 1, right only 1, different 0");
    let _ = app.apply(Command::Compare(CompareBy::Contents));
    assert_eq!(info(&app), "Contents are compared in local folders only");
    // Nothing changed.
    assert_eq!(app.right.marked.len(), 1);
}

#[test]
fn lists_moves_and_opens_files_through_the_pane_fs() {
    let tmp = abcd();
    let mut app = app_with(tmp.path(), &fake());
    assert_eq!(names(&app), ["sub", "a.txt"]);
    assert!(app.left.git.is_none());
    assert_eq!(app.left.local_dir(), None);

    let _ = app.apply(Command::Open);
    assert_eq!(app.left.current_dir(), Path::new("/r/sub"));
    assert_eq!(names(&app), ["b"]);
    let _ = app.apply(Command::MoveLeft);
    assert_eq!(app.left.current_dir(), Path::new("/r"));
    assert_eq!(selected_name(&app), "sub");

    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::Open);
    let Mode::Viewer { doc, .. } = &app.mode else {
        panic!(
            "viewer expected, got {:?}",
            app.message.as_ref().map(|m| &m.text)
        );
    };
    assert_eq!(doc.title, "a.txt");
    assert_eq!(doc.lines[0].to_string(), "hello");
}

#[test]
fn renames_deletes_and_pastes_on_the_pane_fs() {
    let tmp = abcd();
    let fs = fake();
    let mut app = app_with(tmp.path(), &fs);
    let _ = app.apply(Command::MoveDown(1)); // a.txt
    let _ = app.apply(Command::RenameStart);
    for _ in 0.."a.txt".len() {
        let _ = app.apply(Command::DeleteChar);
    }
    for c in "z.txt".chars() {
        let _ = app.apply(Command::InsertChar(c));
    }
    let _ = app.apply(Command::RenameCommit);
    assert_eq!(fs.read("/r/z.txt").as_deref(), Some("hello"));
    assert!(!fs.exists("/r/a.txt"));
    assert_eq!(selected_name(&app), "z.txt");

    // Pasting onto itself keeps both, copied by streaming.
    let _ = app.apply(Command::Yank);
    let _ = app.apply(Command::Paste);
    assert_eq!(fs.read("/r/z (copy).txt").as_deref(), Some("hello"));
    let _ = app.apply(Command::GoTop); // sub
    let _ = app.apply(Command::Yank);
    let _ = app.apply(Command::Paste);
    assert_eq!(fs.read("/r/sub (copy)/b").as_deref(), Some("b"));

    let _ = app.apply(Command::GoTop);
    let _ = app.apply(Command::Delete(DeleteKind::Permanent));
    let _ = app.apply(Command::ConfirmDelete);
    assert!(!fs.exists("/r/sub"));
    assert!(fs.exists("/r/sub (copy)/b"));
    assert_eq!(info(&app), "Deleted 1 item(s)");
    // The local files were not touched.
    assert!(tmp.path().join("a").exists());
}

#[test]
fn pasting_a_folder_with_an_unreadable_entry_reports_it() {
    let tmp = abcd();
    let fs = fake();
    fs.make_unreadable("/r/sub/b");
    let mut app = app_with(tmp.path(), &fs);
    assert_eq!(selected_name(&app), "sub");
    let _ = app.apply(Command::Yank);
    let _ = app.apply(Command::Paste);
    let msg = app.message.as_ref().unwrap();
    assert_eq!(msg.level, MessageLevel::Error);
    assert_eq!(msg.text, "Permission denied: sub (pasted 0, failed 1)");
}

#[test]
fn open_editor_on_a_remote_document_is_refused() {
    let tmp = abcd();
    let memfs = MemFs::with(&[], &[("/r/a.pptx", "")]);
    let mut app = app_with(tmp.path(), &memfs);
    app.open_external = |_| panic!("must not open a remote file");
    let _ = app.apply(Command::OpenEditor);
    assert_eq!(info(&app), LOCAL_ONLY.en);
    assert_eq!(app.pending.edit, None);
}

#[test]
fn local_only_features_refuse() {
    let tmp = abcd();
    fs::write(tmp.path().join("p.png"), "").unwrap();
    let memfs = MemFs::with(
        &[],
        &[("/r/a.txt", "a"), ("/r/d.pdf", ""), ("/r/p.png", "")],
    );
    let mut app = app_with(tmp.path(), &memfs);
    for cmd in [
        Command::OpenEditor,
        Command::OpenExternal,
        Command::CopyAtPaths,
        Command::CopyFiles,
        Command::Diff,
        Command::ToggleWorktrees,
        Command::Find,
    ] {
        app.message = None;
        let _ = app.apply(cmd);
        assert_eq!(info(&app), LOCAL_ONLY.en);
        assert!(matches!(app.mode, Mode::Filer));
    }
    // `C` handed nothing to a clipboard tool.
    assert!(!app.background.clip_files.running);
    assert_eq!(app.pending.edit, None);
    // Diff needs both panes local, whichever is active.
    app.switch_pane();
    app.message = None;
    let _ = app.apply(Command::Diff);
    assert_eq!(info(&app), LOCAL_ONLY.en);
    app.switch_pane();

    // Only the local pane is watched.
    assert_eq!(app.watch_targets(), vec![tmp.path().to_path_buf()]);
    // A watcher event never re-reads it; `R` does.
    memfs.open_write(Path::new("/r/new")).unwrap();
    app.handle_fs_event(&FsEvent::Rescan);
    assert_eq!(names(&app), ["a.txt", "d.pdf", "p.png"]);
    let _ = app.apply(Command::Refresh);
    assert_eq!(names(&app), ["a.txt", "d.pdf", "new", "p.png"]);
}

/// PNG bytes of a `w` x `h` image.
fn png(w: u32, h: u32) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(w, h)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

fn put(fs: &MemFs, path: &str, bytes: &[u8]) {
    let mut w = fs.open_write(Path::new(path)).unwrap();
    std::io::Write::write_all(&mut w, bytes).unwrap();
    std::io::Write::flush(&mut w).unwrap();
}

#[test]
fn images_on_a_host_are_fetched_and_previewed_with_enter_and_p() {
    let tmp = abcd();
    let memfs = MemFs::with(&[], &[("/r/a.txt", "a")]);
    put(&memfs, "/r/p.png", &png(32, 8));
    put(&memfs, "/r/q.png", &png(12, 6));
    let mut app = app_with(tmp.path(), &memfs);
    assert_eq!(media_flags(&app.left), [false, true, true]);

    // Enter: the gallery, fetched in the background.
    let _ = app.apply(Command::MoveDown(1)); // p.png
    let _ = app.apply(Command::Open);
    assert!(matches!(app.mode, Mode::Preview));
    assert_eq!(app.preview.current(), Some(Path::new("/r/p.png")));
    app.preview.wait_idle();
    assert!(app.preview.shown_info().unwrap()[0].starts_with("32x8  PNG"));
    // j steps to the next image on the host (prefetched).
    let _ = app.apply(Command::MoveDown(1));
    assert_eq!(app.preview.current(), Some(Path::new("/r/q.png")));
    app.preview.wait_idle();
    assert!(app.preview.shown_info().unwrap()[0].starts_with("12x6  PNG"));
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));

    // `P`: the pane preview shows it too.
    let _ = app.apply(Command::MoveUp(1)); // p.png
    let _ = app.apply(Command::ToggleTextPreview);
    assert!(app.pane_preview_shows_media());
    assert_eq!(app.preview.current(), Some(Path::new("/r/p.png")));
    app.preview.wait_idle();
    assert!(app.preview.shown_info().unwrap()[0].starts_with("32x8  PNG"));
    // `o` still needs a local file.
    let _ = app.apply(Command::OpenExternal);
    assert_eq!(info(&app), LOCAL_ONLY.en);
}

#[test]
fn a_file_over_the_limit_is_reported_in_the_status_line_once() {
    let tmp = abcd();
    let memfs = MemFs::with(&[], &[("/r/a.png", "")]);
    put(&memfs, "/r/b.png", &png(32, 8));
    let mut app = app_with(tmp.path(), &memfs);
    app.preview.set_remote_max(10);
    let _ = app.apply(Command::MoveDown(1)); // b.png
    let _ = app.apply(Command::Open);
    app.preview.wait_idle();
    app.report_fetch_error();
    let m = app.message.take().unwrap();
    assert!(matches!(m.level, crate::app::MessageLevel::Error));
    assert!(
        m.text.starts_with("Too large to preview over ssh (")
            && m.text.ends_with("; limit 10 B): b.png"),
        "{}",
        m.text
    );
    // Not again on the next draws.
    app.report_fetch_error();
    assert!(app.message.is_none());
}

#[test]
fn documents_on_a_host_get_the_install_hint_of_this_machine() {
    let tmp = abcd();
    let memfs = MemFs::with(&["/r/dir.pdf"], &[("/r/d.pdf", "")]);
    let mut app = app_with(tmp.path(), &memfs);
    assert_eq!(names(&app), ["dir.pdf", "d.pdf"]);
    // A folder is never previewed, whatever its name.
    assert!(!media_flags(&app.left)[0]);
    assert_eq!(app.missing_preview_hint(Path::new("/r/dir.pdf")), None);
    let _ = app.apply(Command::MoveDown(1)); // d.pdf
    let tools = crate::document::Tools::get();
    let kind = crate::document::DocKind::Pdf;
    let expected = crate::document::choose_backend(kind, tools)
        .is_none()
        .then(|| crate::document::missing_hint(kind, tools));
    assert_eq!(app.missing_preview_hint(Path::new("/r/d.pdf")), expected);
}

#[test]
fn a_local_path_from_outside_switches_back_to_the_local_fs() {
    let tmp = abcd();
    let mut app = app_with(tmp.path(), &fake());
    let _ = app.apply(Command::ChangeDir(tmp.path().to_path_buf()));
    assert_eq!(app.left.local_dir(), Some(tmp.path()));
    assert_eq!(names(&app), ["a", "b", "c", "d"]);
}

#[test]
fn large_files_on_a_host_are_not_opened_in_the_viewer() {
    let tmp = abcd();
    let big = "z".repeat(crate::app::REMOTE_VIEW_MAX as usize + 1);
    let fs = MemFs::with(&[], &[("/r/big.txt", &big)]);
    let mut app = app_with(tmp.path(), &fs);
    let _ = app.apply(Command::Open);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(info(&app), "Too large to view over ssh: big.txt");
}

#[test]
fn archives_on_a_host_are_listed_even_when_large() {
    use crate::archive::fixtures::{gzip, tar_bytes, zip_bytes};
    let tmp = abcd();
    let memfs = MemFs::with(&[], &[("/r/a.txt", "a")]);
    let big = vec![0; crate::app::REMOTE_VIEW_MAX as usize + 1];
    put(&memfs, "/r/big.zip", &zip_bytes(&[(b"huge.bin", 0, &big)]));
    let tar = tar_bytes(&[(b"t", tar::EntryType::Regular, &[1; 5000], None)]);
    put(&memfs, "/r/c.tgz", &gzip(&tar));
    let mut app = app_with(tmp.path(), &memfs);
    assert_eq!(names(&app), ["a.txt", "big.zip", "c.tgz"]);
    let _ = app.apply(Command::MoveDown(1)); // big.zip
                                             // `Enter` goes into it (#204), read through the session.
    let _ = app.apply(Command::Open);
    assert_eq!(names(&app), ["huge.bin"], "{:?}", info(&app));
    assert_eq!(app.left.location.host(), Some("web"));
    let mut read = Vec::new();
    let huge = std::path::Path::new("/r/big.zip/huge.bin");
    let mut r = app.left.fs.open_read(huge).unwrap();
    // Read whole; the fixture writes no CRC-32, which is checked.
    let e = r.read_to_end(&mut read).unwrap_err();
    assert_eq!(e.to_string(), crate::archive_fs::DAMAGED.en);
    assert_eq!(read.len(), big.len());
    // Out again, on the session, with the cursor on the archive.
    let _ = app.apply(Command::MoveLeft);
    assert_eq!(names(&app), ["a.txt", "big.zip", "c.tgz"]);
    assert!(app.left.fs.archive_base().is_none());
    assert_eq!(app.left.selected, 1);

    // A compressed tar has to be read through: within the limit only.
    app.preview.set_remote_max(10);
    let _ = app.apply(Command::MoveDown(1)); // c.tgz
    let _ = app.apply(Command::ToggleTextPreview);
    let text = match app.text.preview.as_ref().map(|p| &p.content) {
        Some(PreviewContent::Message(m)) => m.clone(),
        _ => "no message".into(),
    };
    assert!(
        text.starts_with("Too large to list over ssh (over 10; "),
        "{text}"
    );
    app.preview.set_remote_max(1 << 20);
    let _ = app.apply(Command::ToggleTextPreview);
    let _ = app.apply(Command::ToggleTextPreview);
    let Some(PreviewContent::Text(doc)) = app.text.preview.as_ref().map(|p| &p.content) else {
        panic!("a listing expected");
    };
    assert!(doc.lines[0]
        .to_string()
        .starts_with("tar.gz archive: 1 item(s), "));
}

#[test]
fn x_on_a_host_asks_for_permanent_deletion() {
    let tmp = abcd();
    let fs = fake();
    let mut app = app_with(tmp.path(), &fs);
    let _ = app.apply(Command::MoveDown(1)); // a.txt
    let _ = app.apply(Command::Delete(DeleteKind::Normal));
    let Mode::ConfirmDelete { items, kind } = &app.mode else {
        panic!("delete dialog expected");
    };
    assert_eq!(*kind, DeleteKind::Permanent);
    assert_eq!(items, &[PathBuf::from("/r/a.txt")]);
    let _ = app.apply(Command::ConfirmDelete);
    assert!(!fs.exists("/r/a.txt"));
    assert_eq!(info(&app), "Deleted 1 item(s)");
}

#[test]
fn deleting_on_a_host_shows_its_progress_and_can_be_cancelled() {
    let tmp = abcd();
    let tree = || {
        MemFs::with(
            &["/r/sub/e"],
            &[("/r/a.txt", "a"), ("/r/sub/b", "b"), ("/r/sub/c", "c")],
        )
    };
    let delete_all = |app: &mut App, stop_at: usize| {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        app.progress = Box::new(Recorder {
            seen: Arc::clone(&seen),
            stop_at,
        });
        let _ = app.apply(Command::GoTop); // sub
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::MoveDown(1)); // a.txt
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::Delete(DeleteKind::Permanent));
        let _ = app.apply(Command::ConfirmDelete);
        let seen = seen.lock().unwrap().clone();
        seen
    };

    // Counted first (sub, b, c, e, a.txt), then removed one by one.
    let fs = tree();
    let mut app = app_with(tmp.path(), &fs);
    let seen = delete_all(&mut app, usize::MAX);
    assert_eq!(seen[0], "Counting 1 sub  Esc: cancel");
    assert_eq!(seen[5], "Deleting 1/5 b  Esc: cancel");
    assert_eq!(seen[8], "Deleting 4/5 sub  Esc: cancel");
    assert_eq!(seen.last().unwrap(), "Deleting 5/5 a.txt  Esc: cancel");
    assert_eq!(info(&app), "Deleted 2 item(s)");
    assert!(!fs.exists("/r/sub") && !fs.exists("/r/a.txt"));

    // `Esc` after two entries of `sub`: they stay deleted, the rest
    // is left, and the status line says so.
    let fs = tree();
    let mut app = app_with(tmp.path(), &fs);
    let _ = delete_all(&mut app, 5 + 3);
    assert!(!fs.exists("/r/sub/b") && !fs.exists("/r/sub/c"));
    assert!(fs.exists("/r/sub/e") && fs.exists("/r/a.txt"));
    let msg = app.message.as_ref().unwrap();
    assert_eq!(msg.level, MessageLevel::Error);
    assert_eq!(
        msg.text,
        "Delete cancelled (deleted 0 item(s), removed 2/5 entries)"
    );
    // The listing shows what is left.
    let names: Vec<_> = app
        .left
        .items
        .iter()
        .map(crate::vfs::Entry::file_name)
        .collect();
    assert_eq!(names, ["sub", "a.txt"]);

    // `Esc` after `sub`, before `a.txt`.
    let fs = tree();
    let mut app = app_with(tmp.path(), &fs);
    let _ = delete_all(&mut app, 5 + 5);
    assert!(!fs.exists("/r/sub") && fs.exists("/r/a.txt"));
    assert_eq!(
        info(&app),
        "Delete cancelled (deleted 1 item(s), removed 4/5 entries)"
    );

    // `Esc` while counting: nothing is deleted.
    let fs = tree();
    let mut app = app_with(tmp.path(), &fs);
    let _ = delete_all(&mut app, 2);
    assert!(fs.exists("/r/sub/b") && fs.exists("/r/a.txt"));
    assert_eq!(info(&app), "Delete cancelled; nothing was deleted");
}

#[test]
fn an_entry_on_a_host_that_cannot_be_deleted_leaves_the_others_going() {
    let tmp = abcd();
    let fs = fake();
    fs.make_unreadable("/r/sub/b");
    let mut app = app_with(tmp.path(), &fs);
    let _ = app.apply(Command::ToggleMark); // sub
    let _ = app.apply(Command::MoveDown(1)); // a.txt
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::Delete(DeleteKind::Permanent));
    let _ = app.apply(Command::ConfirmDelete);
    assert!(fs.exists("/r/sub/b"));
    assert!(!fs.exists("/r/a.txt"));
    let msg = app.message.as_ref().unwrap();
    assert_eq!(msg.level, MessageLevel::Error);
    assert_eq!(msg.text, "Permission denied: sub (deleted 1, failed 1)");
}

#[test]
fn deleting_on_a_host_is_said_in_japanese() {
    let _ja = crate::i18n::use_lang(crate::i18n::Lang::Ja);
    let tmp = abcd();
    let fs = fake();
    let mut app = app_with(tmp.path(), &fs);
    app.progress = Box::new(Recorder {
        seen: Arc::new(std::sync::Mutex::new(Vec::new())),
        stop_at: 3 + 2,
    });
    let _ = app.apply(Command::ToggleMark); // sub
    let _ = app.apply(Command::MoveDown(1)); // a.txt
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::Delete(DeleteKind::Permanent));
    let _ = app.apply(Command::ConfirmDelete);
    assert_eq!(info(&app), "削除をやめた（0 件を削除・1/3 個を消した）");
}

/// A `~/.ssh/config` listing `web` and `db`.
fn with_hosts(app: &mut App, home: &Path) {
    fs::create_dir_all(home.join(".ssh")).unwrap();
    fs::write(home.join(".ssh/config"), "Host web db\nHost *\n").unwrap();
    app.ssh_config = Some(crate::app::SshConfig {
        config: home.join(".ssh/config"),
        home: home.to_path_buf(),
    });
}

#[test]
fn the_host_list_connects_and_goes_back_to_the_local_disk() {
    let tmp = abcd();
    let home = tempfile::tempdir().unwrap();
    let mut app = app_in(tmp.path());
    with_hosts(&mut app, home.path());
    let _ = app.apply(Command::ToggleHosts);
    let Mode::Hosts { items, selected } = &app.mode else {
        panic!("host list expected");
    };
    assert_eq!(items, &["web", "db"]);
    assert_eq!(*selected, 0); // Local
    let _ = app.apply(Command::MoveDown(5));
    let _ = app.apply(Command::MoveUp(1));
    let _ = app.apply(Command::Open); // web
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(app.pending.connect.as_deref(), Some("web"));

    // What `remote::connect` does once ssh is up.
    let fs = fake();
    app.pending.connect = None;
    app.open_remote("web", Arc::<MemFs>::clone(&fs), "/r".into());
    assert_eq!(app.left.location, remote("/r"));
    assert_eq!(info(&app), "Connected to web");
    assert_eq!(names(&app), ["sub", "a.txt"]);

    // The other pane reuses the session: no second login.
    app.switch_pane();
    let _ = app.apply(Command::ToggleHosts);
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::Open);
    assert_eq!(app.pending.connect, None);
    assert_eq!(app.right.location, remote("/r"));

    // "Local" takes it back to where it was.
    let _ = app.apply(Command::ToggleHosts);
    let Mode::Hosts { selected, .. } = &app.mode else {
        panic!("host list expected");
    };
    assert_eq!(*selected, 1); // starts on the pane's host
    let _ = app.apply(Command::GoTop);
    let _ = app.apply(Command::Open);
    assert_eq!(app.right.local_dir(), Some(tmp.path()));
    assert_eq!(app.exit_dir(), tmp.path());
    app.switch_pane();
    // The active pane is remote: the other one's directory.
    assert_eq!(app.exit_dir(), tmp.path());

    // `S` and `Esc` close the list.
    let _ = app.apply(Command::ToggleHosts);
    let _ = app.apply(Command::ToggleHosts);
    assert!(matches!(app.mode, Mode::Filer));
}

#[test]
fn a_broken_session_is_not_reused() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let fs = fake();
    app.open_remote("web", Arc::<MemFs>::clone(&fs), "/r".into());
    fs.kill();
    app.switch_pane();
    app.connect_host("web");
    assert_eq!(app.pending.connect.as_deref(), Some("web"));
    assert_eq!(app.right.local_dir(), Some(tmp.path()));
    // The new session replaces the broken one.
    let fresh = fake();
    app.open_remote("web", Arc::<MemFs>::clone(&fresh), "/r".into());
    assert_eq!(app.connections.len(), 1);
    app.pending.connect = None;
    app.connect_host("web");
    assert_eq!(app.pending.connect, None);
}

#[test]
fn the_history_goes_back_to_a_host_and_reconnects() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let fs = fake();
    app.open_remote("web", Arc::<MemFs>::clone(&fs), "/r".into());
    let _ = app.apply(Command::Open); // /r/sub
    assert_eq!(app.left.location, remote("/r/sub"));
    let _ = app.apply(Command::ToggleHosts);
    let _ = app.apply(Command::Open); // Local
    assert_eq!(app.left.local_dir(), Some(tmp.path()));

    // On the open session.
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(app.left.location, remote("/r/sub"));
    assert_eq!(app.pending.connect, None);
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(app.left.location, remote("/r"));
    let _ = app.apply(Command::HistoryForward(2));
    assert_eq!(app.left.local_dir(), Some(tmp.path()));

    // The list shows `host:/path`.
    let _ = app.apply(Command::ToggleHistory);
    let Mode::Dirs { items, .. } = &app.mode else {
        panic!("history list expected");
    };
    let labels: Vec<String> = items
        .iter()
        .map(|r| crate::history::location_label(&r.location, &[]))
        .collect();
    assert_eq!(labels[1..3], ["web:/r/sub", "web:/r"]);
    let now = std::time::Instant::now();
    // Folders on a host are not asked about.
    assert!(items
        .iter()
        .filter(|r| r.location.host().is_some())
        .all(|r| app.dir_presence(&r.location, now) == crate::dir_check::Presence::Unknown));

    // The session ended: choosing /r/sub connects again, then
    // lists it (not the home) and makes it the current entry.
    fs.kill();
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::Open);
    assert_eq!(app.pending.connect.as_deref(), Some("web"));
    assert_eq!(app.left.local_dir(), Some(tmp.path()));
    assert_eq!(app.left.history.index(), 3);
    app.pending.connect = None;
    app.open_remote("web", fake(), "/r".into());
    assert_eq!(app.left.location, remote("/r/sub"));
    assert_eq!(info(&app), "Connected to web");
    assert_eq!(app.left.history.index(), 2);
    assert_eq!(app.left.history.entries().len(), 4);
    // The next connection from the host list opens the home again.
    assert_eq!(app.pending.dir, None);
    assert_eq!(app.pending.history, None);
}

#[test]
fn a_history_folder_gone_from_the_host_reports_an_error() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let fs = fake();
    app.open_remote("web", Arc::<MemFs>::clone(&fs), "/r".into());
    let _ = app.apply(Command::Open); // /r/sub
    let _ = app.apply(Command::ToggleHosts);
    let _ = app.apply(Command::Open); // Local
    fs.remove_dir_all(Path::new("/r/sub")).unwrap();
    let _ = app.apply(Command::HistoryBack(1));
    assert_eq!(app.left.local_dir(), Some(tmp.path()));
    assert_eq!(
        app.message.as_ref().map(|m| m.level),
        Some(crate::app::MessageLevel::Error)
    );
    assert_eq!(app.left.history.index(), 3);
}

#[test]
fn a_bookmark_on_a_host_is_host_path_and_reconnects() {
    let tmp = abcd();
    let state = tempfile::tempdir().unwrap();
    let mut app = app_with_bookmarks(tmp.path(), state.path());
    let fs = fake();
    app.open_remote("web", Arc::<MemFs>::clone(&fs), "/r".into());
    let _ = app.apply(Command::Open); // /r/sub
    let _ = app.apply(Command::ToggleBookmark);
    assert_eq!(info(&app), "Bookmarked web:/r/sub");
    assert_eq!(bookmark_file(&app), "web:/r/sub\n");
    let _ = app.apply(Command::ToggleHosts);
    let _ = app.apply(Command::Open); // Local

    // On the open session.
    let _ = app.apply(Command::ToggleBookmarks);
    assert_eq!(bookmark_rows(&app), [(PathBuf::from("/r/sub"), false)]);
    let _ = app.apply(Command::Open);
    assert_eq!(app.left.location, remote("/r/sub"));
    assert_eq!(app.pending.connect, None);
    let _ = app.apply(Command::ToggleHosts);
    let _ = app.apply(Command::Open); // Local

    // The session ended: connect again, then list the folder.
    fs.kill();
    let _ = app.apply(Command::ToggleBookmarks);
    let _ = app.apply(Command::Open);
    assert_eq!(app.pending.connect.as_deref(), Some("web"));
    assert_eq!(app.left.local_dir(), Some(tmp.path()));
    app.pending.connect = None;
    app.open_remote("web", fake(), "/r".into());
    assert_eq!(app.left.location, remote("/r/sub"));
    assert_eq!(info(&app), "Connected to web");
    assert_eq!(app.pending.dir, None);

    // b on the host again removes it.
    let _ = app.apply(Command::ToggleBookmark);
    assert_eq!(info(&app), "Removed bookmark web:/r/sub");
    assert_eq!(bookmark_file(&app), "");
}

#[test]
fn exit_dir_falls_back_to_the_launch_dir() {
    let tmp = abcd();
    let mut app = app_with(tmp.path(), &fake());
    app.right = Pane::with_fs(fake(), remote("/r")).unwrap();
    assert_eq!(app.exit_dir(), tmp.path());
}

#[test]
fn no_hosts_still_offers_local() {
    let tmp = abcd();
    let home = tempfile::tempdir().unwrap();
    let mut app = app_in(tmp.path());
    app.ssh_config = Some(crate::app::SshConfig {
        config: home.path().join(".ssh/config"),
        home: home.path().to_path_buf(),
    });
    let _ = app.apply(Command::ToggleHosts);
    assert!(matches!(&app.mode, Mode::Hosts { items, .. } if items.is_empty()));
    assert_eq!(info(&app), "No hosts in ~/.ssh/config");
}

fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        let _ = app.apply(Command::InsertChar(c));
    }
}

#[test]
fn new_folders_on_a_host_and_locally() {
    let tmp = abcd();
    let fs = fake();
    let mut app = app_with(tmp.path(), &fs);
    let _ = app.apply(Command::MakeDirStart);
    type_text(&mut app, "newx");
    let _ = app.apply(Command::DeleteChar);
    let _ = app.apply(Command::MakeDirCommit);
    assert!(fs.exists("/r/new"));
    assert_eq!(selected_name(&app), "new");
    assert_eq!(info(&app), "Created new");

    let _ = app.apply(Command::MakeDirStart);
    type_text(&mut app, "new");
    let _ = app.apply(Command::MakeDirCommit);
    assert_eq!(app.message.as_ref().unwrap().level, MessageLevel::Error);

    let _ = app.apply(Command::MakeDirStart);
    type_text(&mut app, "a/b");
    let _ = app.apply(Command::MakeDirCommit);
    assert_eq!(info(&app), "Invalid folder name: a/b");

    let _ = app.apply(Command::MakeDirStart);
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));

    app.switch_pane(); // local
    let _ = app.apply(Command::MakeDirStart);
    type_text(&mut app, "dir");
    let _ = app.apply(Command::MakeDirCommit);
    assert!(tmp.path().join("dir").is_dir());
    assert_eq!(selected_name(&app), "dir");
}

#[test]
fn pastes_copy_between_a_host_and_the_local_disk() {
    let tmp = abcd();
    fs::create_dir(tmp.path().join("ld")).unwrap();
    fs::write(tmp.path().join("ld/x"), "x").unwrap();
    let fs = fake();
    let mut app = app_with(tmp.path(), &fs);

    // Host -> local: a file and a folder.
    let _ = app.apply(Command::ToggleMark); // sub
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::ToggleMark); // a.txt
    let _ = app.apply(Command::Yank);
    app.switch_pane();
    let _ = app.apply(Command::Paste);
    assert_eq!(info(&app), "Pasted 2 item(s)");
    assert_eq!(
        fs::read_to_string(tmp.path().join("a.txt")).unwrap(),
        "hello"
    );
    assert_eq!(fs::read_to_string(tmp.path().join("sub/b")).unwrap(), "b");

    // Local -> host, with a collision answered "keep both".
    let _ = app.apply(Command::GoTop); // ld
    let _ = app.apply(Command::Yank);
    let pos = app
        .right
        .items
        .iter()
        .position(|e| e.file_name() == "a.txt");
    app.right.selected = pos.unwrap();
    let _ = app.apply(Command::ToggleMark);
    app.right.selected = 0;
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::Yank);
    app.switch_pane();
    let _ = app.apply(Command::Paste);
    assert!(matches!(app.mode, Mode::PasteConflict { .. }));
    let _ = app.apply(Command::ResolvePaste(ConflictChoice::Resolve(
        crate::paste::Resolution::KeepBoth,
        false,
    )));
    assert_eq!(info(&app), "Pasted 2 item(s)");
    assert_eq!(fs.read("/r/ld/x").as_deref(), Some("x"));
    assert_eq!(fs.read("/r/a (copy).txt").as_deref(), Some("hello"));
}

#[test]
fn copying_from_one_host_to_another_is_refused() {
    let tmp = abcd();
    let mut app = app_with(tmp.path(), &fake());
    app.right = Pane::with_fs(
        fake(),
        Location::Remote {
            host: "db".into(),
            path: "/r".into(),
        },
    )
    .unwrap();
    let _ = app.apply(Command::Yank);
    app.switch_pane();
    let _ = app.apply(Command::Paste);
    assert_eq!(info(&app), "Cannot copy from one ssh host to another");
}

#[test]
fn angle_brackets_share_the_ssh_session() {
    let tmp = abcd();
    let fs = fake();
    let mut app = app_with(tmp.path(), &fs);
    let _ = app.apply(Command::MoveDown(1)); // a.txt
    let _ = app.apply(Command::MoveRight); // focus the local pane
    let _ = app.apply(Command::SyncFromOther);
    assert_eq!(app.right.location, remote("/r"));
    assert!(Arc::ptr_eq(&app.left.fs, &app.right.fs));
    assert_eq!(selected_name(&app), "a.txt");
    assert_eq!(app.right.local_dir(), None);
    assert!(app.right.git.is_none());

    // `>` from a local pane brings the remote one back home.
    let local = tempfile::tempdir().unwrap();
    app.right
        .change_dir_local(local.path().to_path_buf())
        .unwrap();
    let _ = app.apply(Command::SyncToOther);
    assert_eq!(app.left.location, Location::Local(local.path().into()));
    assert!(matches!(app.active, PaneType::Right));
}

/// `/r` with `sub/b`, `a.txt` and an empty `dst`; the left pane
/// lists `/r`, the right one `right` on the same host.
fn same_host(right: &str) -> (App, Arc<MemFs>, tempfile::TempDir) {
    let tmp = abcd();
    let fs = MemFs::with(
        &["/r/sub/in", "/r/dst"],
        &[("/r/a.txt", "hello"), ("/r/sub/b", "b")],
    );
    let mut app = app_with(tmp.path(), &fs);
    app.right = Pane::with_fs(Arc::<MemFs>::clone(&fs), remote(right)).unwrap();
    (app, fs, tmp)
}

fn select(app: &mut App, name: &str) {
    let pane = app.current_pane_mut();
    pane.selected = pane
        .items
        .iter()
        .position(|e| e.file_name() == name)
        .unwrap();
}

#[test]
fn c_and_m_copy_and_move_within_a_host() {
    let (mut app, fs, _tmp) = same_host("/r/dst");
    select(&mut app, "a.txt");
    let _ = app.apply(Command::CopyToOther);
    assert_eq!(info(&app), "Copied 1 item(s) to web:/r/dst");
    assert_eq!(fs.read("/r/dst/a.txt").as_deref(), Some("hello"));
    assert!(fs.exists("/r/a.txt"));
    assert_eq!(names_of(&app.right), ["a.txt"]);

    // Moving both: `a.txt` collides and is overwritten.
    select(&mut app, "sub");
    let _ = app.apply(Command::ToggleMark);
    select(&mut app, "a.txt");
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::MoveToOther);
    assert!(matches!(app.mode, Mode::PasteConflict { .. }));
    assert!(fs.exists("/r/sub"), "nothing moves before the answer");
    let _ = app.apply(Command::ResolvePaste(ConflictChoice::Resolve(
        crate::paste::Resolution::Overwrite,
        false,
    )));
    assert_eq!(info(&app), "Moved 2 item(s) to web:/r/dst");
    assert!(!fs.exists("/r/sub") && !fs.exists("/r/a.txt"));
    assert_eq!(fs.read("/r/dst/sub/b").as_deref(), Some("b"));
    assert_eq!(fs.read("/r/dst/a.txt").as_deref(), Some("hello"));
    // No staging leftovers; both panes re-read; marks cleared.
    assert_eq!(names_of(&app.right), ["sub", "a.txt"]);
    assert_eq!(names(&app), ["dst"]);
    assert!(app.left.marked.is_empty());
}

#[test]
fn move_falls_back_to_copy_when_rename_crosses_devices() {
    let (mut app, fs, _tmp) = same_host("/r/dst");
    fs.refuse_moves();
    select(&mut app, "sub");
    let _ = app.apply(Command::MoveToOther);
    assert_eq!(info(&app), "Moved 1 item(s) to web:/r/dst");
    assert!(!fs.exists("/r/sub"));
    assert_eq!(fs.read("/r/dst/sub/b").as_deref(), Some("b"));
    assert!(fs.exists("/r/dst/sub/in"));
}

#[test]
fn same_folder_and_folder_into_itself_are_refused() {
    let (mut app, fs, _tmp) = same_host("/r");
    let _ = app.apply(Command::MoveToOther);
    assert_eq!(info(&app), "Source and destination are the same");
    let _ = app.apply(Command::CopyToOther);
    assert_eq!(info(&app), "Source and destination are the same");

    let (mut app, fs2, _tmp) = same_host("/r/sub/in");
    select(&mut app, "sub");
    let _ = app.apply(Command::MoveToOther);
    assert_eq!(info(&app), "Cannot move a folder into itself: sub");
    assert_eq!(app.message.as_ref().unwrap().level, MessageLevel::Error);
    let _ = app.apply(Command::CopyToOther);
    assert_eq!(info(&app), "Cannot copy a folder into itself: sub");
    for f in [&fs, &fs2] {
        assert_eq!(f.read("/r/sub/b").as_deref(), Some("b"));
        assert!(f.exists("/r/sub/in") && !f.exists("/r/sub/in/sub"));
    }
    // A file next to it can still go there.
    select(&mut app, "a.txt");
    let _ = app.apply(Command::MoveToOther);
    assert_eq!(fs2.read("/r/sub/in/a.txt").as_deref(), Some("hello"));
}

#[test]
fn cancelling_the_collision_dialog_moves_nothing() {
    let (mut app, fs, _tmp) = same_host("/r/dst");
    select(&mut app, "a.txt");
    let _ = app.apply(Command::CopyToOther);
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::MoveToOther);
    assert!(matches!(app.mode, Mode::PasteConflict { .. }));
    let _ = app.apply(Command::Back);
    assert_eq!(info(&app), "Move cancelled");
    assert!(fs.exists("/r/a.txt"));
    assert_eq!(app.left.marked.len(), 1);
}

#[test]
fn m_moves_between_a_host_and_the_local_disk() {
    let tmp = abcd();
    let fs = fake();
    let mut app = app_with(tmp.path(), &fs);
    let _ = app.apply(Command::ToggleMark); // sub
    select(&mut app, "a.txt");
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::MoveToOther);
    assert!(
        info(&app).starts_with("Moved 2 item(s) to "),
        "{}",
        info(&app)
    );
    assert_eq!(fs::read_to_string(tmp.path().join("sub/b")).unwrap(), "b");
    assert_eq!(
        fs::read_to_string(tmp.path().join("a.txt")).unwrap(),
        "hello"
    );
    assert!(!fs.exists("/r/sub") && !fs.exists("/r/a.txt"));
    assert!(names_of(&app.right).contains(&"a.txt".to_string()));
    assert!(names(&app).is_empty());

    // And back with F5 semantics (copy): the local file stays.
    app.switch_pane();
    select(&mut app, "a");
    let _ = app.apply(Command::CopyToOther);
    assert_eq!(info(&app), "Copied 1 item(s) to web:/r");
    assert_eq!(fs.read("/r/a").as_deref(), Some("a"));
    assert!(tmp.path().join("a").exists());
}

#[test]
fn a_folder_that_is_not_copied_completely_is_kept() {
    let tmp = abcd();
    let fs = fake();
    fs.make_unreadable("/r/sub/b");
    let mut app = app_with(tmp.path(), &fs);
    let _ = app.apply(Command::ToggleMark); // sub
    select(&mut app, "a.txt");
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::MoveToOther);
    let msg = app.message.as_ref().unwrap();
    assert_eq!(msg.level, MessageLevel::Error);
    assert_eq!(msg.text, "Permission denied: sub (moved 1, failed 1)");
    assert!(fs.exists("/r/sub/b"));
    assert!(!fs.exists("/r/a.txt"));
    assert!(tmp.path().join("a.txt").exists());
}

#[test]
fn c_and_m_work_from_one_host_to_another() {
    let tmp = abcd();
    let web = fake();
    let db = MemFs::with(&["/d"], &[]);
    let mut app = app_with(tmp.path(), &web);
    app.right = Pane::with_fs(
        Arc::<MemFs>::clone(&db),
        Location::Remote {
            host: "db".into(),
            path: "/d".into(),
        },
    )
    .unwrap();
    select(&mut app, "a.txt");
    let _ = app.apply(Command::MoveToOther);
    assert_eq!(info(&app), "Moved 1 item(s) to db:/d");
    assert_eq!(db.read("/d/a.txt").as_deref(), Some("hello"));
    assert!(!web.exists("/r/a.txt"));
    let _ = app.apply(Command::CopyToOther); // sub
    assert_eq!(info(&app), "Copied 1 item(s) to db:/d");
    assert_eq!(db.read("/d/sub/b").as_deref(), Some("b"));
    assert!(web.exists("/r/sub/b"));
}

/// Records the progress and cancels at the `stop_at`-th report.
struct Recorder {
    seen: Arc<std::sync::Mutex<Vec<String>>>,
    stop_at: usize,
}

impl crate::progress::Progress for Recorder {
    fn update(&mut self, s: &crate::progress::Status) -> bool {
        let mut seen = self.seen.lock().unwrap();
        seen.push(crate::progress::text(s));
        seen.len() < self.stop_at
    }
}

#[test]
fn copies_with_a_host_report_progress_and_can_be_cancelled() {
    let tmp = abcd();
    let big = "z".repeat(600 * 1024);
    let fs = MemFs::with(&[], &[("/r/1big", &big), ("/r/2small", "s")]);
    let mut app = app_with(tmp.path(), &fs);
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    app.progress = Box::new(Recorder {
        seen: Arc::clone(&seen),
        stop_at: usize::MAX,
    });
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::Yank);
    app.switch_pane();
    let _ = app.apply(Command::Paste);
    assert_eq!(info(&app), "Pasted 2 item(s)");
    assert_eq!(
        seen.lock().unwrap().first().map(String::as_str),
        Some("Copying 1/2 1big 0.0/600.0 KiB  Esc: cancel")
    );
    assert_eq!(
        seen.lock().unwrap().last().map(String::as_str),
        Some("Copying 2/2 2small 1/1 B  Esc: cancel")
    );

    // Cancelled in the middle of the big file: it is removed and
    // the rest is not copied.
    let out = tempfile::tempdir().unwrap();
    let _ = app.apply(Command::ChangeDir(out.path().to_path_buf()));
    app.progress = Box::new(Recorder {
        seen: Arc::clone(&seen),
        stop_at: seen.lock().unwrap().len() + 2,
    });
    let _ = app.apply(Command::Paste);
    assert_eq!(info(&app), "Paste cancelled (pasted 0)");
    assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);
}

#[test]
fn moves_with_a_host_report_moving() {
    let tmp = abcd();
    let fs = fake();
    let mut app = app_with(tmp.path(), &fs);
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    app.progress = Box::new(Recorder {
        seen: Arc::clone(&seen),
        stop_at: usize::MAX,
    });
    select(&mut app, "a.txt");
    let _ = app.apply(Command::MoveToOther);
    assert!(info(&app).starts_with("Moved 1 item(s) to "));
    assert_eq!(
        seen.lock().unwrap().first().map(String::as_str),
        Some("Moving 1/1 a.txt 0/5 B  Esc: cancel")
    );
    // A copy still says `Copying`.
    seen.lock().unwrap().clear();
    let _ = app.apply(Command::CopyToOther); // sub
    assert_eq!(
        seen.lock().unwrap().first().map(String::as_str),
        Some("Copying 1/1 b 0/1 B  Esc: cancel")
    );
}

#[test]
fn the_progress_is_in_japanese_on_a_japanese_screen() {
    let _ja = crate::i18n::use_lang(crate::i18n::Lang::Ja);
    let tmp = abcd();
    let fs = fake();
    let mut app = app_with(tmp.path(), &fs);
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    app.progress = Box::new(Recorder {
        seen: Arc::clone(&seen),
        stop_at: usize::MAX,
    });
    select(&mut app, "a.txt");
    let _ = app.apply(Command::MoveToOther);
    assert_eq!(
        seen.lock().unwrap().first().map(String::as_str),
        Some("移動中 1/1 a.txt 0/5 B  Esc: 止める")
    );
    seen.lock().unwrap().clear();
    let _ = app.apply(Command::CopyToOther); // sub
    assert_eq!(
        seen.lock().unwrap().first().map(String::as_str),
        Some("コピー中 1/1 b 0/1 B  Esc: 止める")
    );
}

#[test]
fn cancel_task_without_a_task_does_nothing() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let before = app.current_pane().selected;
    let _ = app.apply(Command::CancelTask);
    assert!(app.message.is_none());
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(app.current_pane().selected, before);
    assert!(!app.background.tasks.active());
}

#[test]
fn copies_between_local_panes_report_each_file_and_stop_between_files() {
    let tmp = abcd();
    fs::create_dir(tmp.path().join("e")).unwrap();
    for name in ["1.txt", "2.txt", "3.txt"] {
        fs::write(tmp.path().join("e").join(name), name).unwrap();
    }
    let out = tempfile::tempdir().unwrap();
    let mut app = app_in(tmp.path());
    app.right.change_dir(out.path().to_path_buf()).unwrap();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    app.progress = Box::new(Recorder {
        seen: Arc::clone(&seen),
        stop_at: usize::MAX,
    });
    select(&mut app, "a");
    let _ = app.apply(Command::Yank);
    app.switch_pane();
    let _ = app.apply(Command::Paste);
    assert_eq!(info(&app), "Pasted 1 item(s)");
    // Whole files (`fs::copy`), named without sizes.
    assert_eq!(*seen.lock().unwrap(), ["Copying 1/1 a  Esc: cancel"]);

    // Cancelled at the second file of a folder: the folder copied
    // in part is removed, the source stays.
    app.switch_pane();
    select(&mut app, "e");
    seen.lock().unwrap().clear();
    app.progress = Box::new(Recorder {
        seen: Arc::clone(&seen),
        stop_at: 2,
    });
    let _ = app.apply(Command::CopyToOther);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert!(seen
        .iter()
        .all(|s| s.starts_with("Copying 1/1 ") && s.ends_with(".txt  Esc: cancel")));
    assert_eq!(info(&app), "Copy cancelled (copied 0)");
    assert!(!out.path().join("e").exists());
    assert!(tmp.path().join("e").join("3.txt").exists());
}
