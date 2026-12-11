use super::*;

#[test]
fn viewer_scrolls_past_65535_lines() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("big.txt"), "x\n".repeat(70_000)).unwrap();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::Open);
    app.text.viewer_size = Some((20, 1));
    let _ = app.apply(Command::GoBottom);
    assert!(matches!(app.mode, Mode::Viewer { offset: 69_999, .. }));
    let _ = app.apply(Command::MoveUp(10));
    assert!(matches!(app.mode, Mode::Viewer { offset: 69_989, .. }));
    let _ = app.apply(Command::MoveDown(10));
    assert!(matches!(app.mode, Mode::Viewer { offset: 69_999, .. }));
}

fn viewer_offset(app: &App) -> usize {
    match &app.mode {
        Mode::Viewer { offset, .. } => *offset,
        _ => panic!("not in the viewer"),
    }
}

#[test]
fn viewer_go_bottom_and_scrolling_stop_at_the_last_wrapped_row() {
    let tmp = tempfile::tempdir().unwrap();
    // One Markdown paragraph (one document line) of many rows.
    let text = format!("# T\n\n{}\n", "日本語の段落を折り返す。".repeat(10));
    fs::write(tmp.path().join("p.md"), &text).unwrap();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::Open);
    app.text.viewer_size = Some((22, 4));
    let max = text_view::max_offset(viewer_doc(&app), 22, 4);
    assert!(max >= viewer_doc(&app).line_count(), "{max}");
    let _ = app.apply(Command::GoBottom);
    assert_eq!(viewer_offset(&app), max);
    // `j` and a count (`5j`) do not go past the end.
    let _ = app.apply(Command::MoveDown(1));
    assert_eq!(viewer_offset(&app), max);
    let _ = app.apply(Command::GoTop);
    let _ = app.apply(Command::MoveDown(1).with_count(1000));
    assert_eq!(viewer_offset(&app), max);
    // So `k` moves up right away.
    let _ = app.apply(Command::MoveUp(1));
    assert_eq!(viewer_offset(&app), max - 1);
}

#[test]
fn viewer_pages_stop_at_the_end() {
    let tmp = tempfile::tempdir().unwrap();
    let text: String = (1..=20).map(|i| format!("{i}\n")).collect();
    fs::write(tmp.path().join("t.txt"), text).unwrap();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::Open);
    // Before the first draw the page size is unknown.
    let _ = app.apply(Command::PageDown(1));
    assert_eq!(viewer_offset(&app), 0);
    // 20 rows on a screen of 6: the last page starts at row 14.
    app.text.viewer_size = Some((20, 6));
    let _ = app.apply(Command::PageDown(1));
    assert_eq!(viewer_offset(&app), 6);
    let _ = app.apply(Command::HalfPageDown(1));
    assert_eq!(viewer_offset(&app), 9);
    let _ = app.apply(Command::HalfPageUp(1));
    assert_eq!(viewer_offset(&app), 6);
    let _ = app.apply(Command::PageUp(1));
    assert_eq!(viewer_offset(&app), 0);
    let _ = app.apply(Command::PageDown(2));
    assert_eq!(viewer_offset(&app), 12);
    assert!(!viewer_at_end(&app));
    let _ = app.apply(Command::PageDown(1));
    assert_eq!(viewer_offset(&app), 14);
    assert!(viewer_at_end(&app));
    let _ = app.apply(Command::PageUp(5));
    assert_eq!(viewer_offset(&app), 0);
    // Half a screen of 1 row is still one row.
    app.text.viewer_size = Some((20, 1));
    let _ = app.apply(Command::HalfPageDown(1));
    assert_eq!(viewer_offset(&app), 1);
}

#[test]
fn file_list_pages_move_the_cursor_by_a_screen() {
    let tmp = tempfile::tempdir().unwrap();
    for i in 1..=20 {
        fs::write(tmp.path().join(format!("f{i:02}")), "").unwrap();
    }
    let mut app = app_in(tmp.path());
    let selected = |app: &App| app.current_pane().selected;
    // Before the first draw the page size is unknown.
    let _ = app.apply(Command::PageDown(1));
    assert_eq!(selected(&app), 0);
    app.layout.list_height = Some(6);
    let _ = app.apply(Command::PageDown(1));
    assert_eq!(selected(&app), 6);
    // A count moves that many screens.
    let _ = app.apply(Command::PageDown(2));
    assert_eq!(selected(&app), 18);
    // Stops at the last / first entry.
    let _ = app.apply(Command::PageDown(1));
    assert_eq!(selected(&app), 19);
    let _ = app.apply(Command::PageUp(1));
    assert_eq!(selected(&app), 13);
    let _ = app.apply(Command::PageUp(5));
    assert_eq!(selected(&app), 0);
    // A pane too low for any entry still moves by one.
    app.layout.list_height = Some(0);
    let _ = app.apply(Command::PageDown(1));
    assert_eq!(selected(&app), 1);
}

#[test]
fn viewer_highlights_known_languages() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("m.rs"), "fn main() {}\n").unwrap();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::Open);
    match &app.mode {
        Mode::Viewer { doc, diff, .. } => {
            assert!(!diff);
            assert_eq!(doc.title, "m.rs");
            assert_eq!(doc.renderer, Renderer::Syntax("Rust".into()));
        }
        _ => panic!("not in the viewer"),
    }
}

fn viewer_doc(app: &App) -> &crate::text_view::TextDoc {
    match &app.mode {
        Mode::Viewer { doc, .. } => doc,
        _ => panic!("not in the viewer"),
    }
}

#[test]
fn viewer_switches_markdown_between_rendered_and_source() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("r.md"), "# Title\n\n- a\n- b\n").unwrap();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::Open);
    assert_eq!(viewer_doc(&app).renderer, Renderer::Markdown);
    assert_eq!(viewer_doc(&app).lines[2].to_string(), "• a");
    let _ = app.apply(Command::MoveDown(2));
    let _ = app.apply(Command::ToggleMarkdown);
    assert_eq!(message(&app), "Markdown: source");
    assert!(matches!(app.mode, Mode::Viewer { offset: 0, .. }));
    let doc = viewer_doc(&app);
    assert_eq!(doc.renderer, Renderer::Syntax("Markdown".into()));
    assert_eq!(doc.lines[2].to_string(), "- a");
    let _ = app.apply(Command::ToggleMarkdown);
    assert_eq!(message(&app), "Markdown: rendered");
    assert_eq!(viewer_doc(&app).renderer, Renderer::Markdown);
}

fn fake_browser() -> crate::html::TestBrowser {
    crate::html::TestBrowser::set(Some(crate::html::Browser {
        program: PathBuf::from("/nonexistent/chrome"),
    }))
}

#[test]
fn html_without_a_browser_opens_as_text_and_says_why() {
    let _none = crate::html::TestBrowser::set(None);
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("s.html"), "<h1>x</h1>\n").unwrap();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::Open);
    assert_eq!(viewer_doc(&app).title, "s.html");
    assert_eq!(
        message(&app),
        "No Chrome / Chromium / Edge found: HTML is shown as text"
    );
    // Nothing to switch to.
    let _ = app.apply(Command::ToggleMarkdown);
    assert_eq!(message(&app), "No Markdown shown");
}

#[test]
fn html_switches_between_the_image_and_the_text() {
    let _browser = fake_browser();
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("s.html"), "<h1>x</h1>\n").unwrap();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::Open);
    assert!(matches!(app.mode, Mode::Preview));
    let _ = app.apply(Command::ToggleMarkdown);
    assert_eq!(message(&app), "HTML: text");
    assert_eq!(viewer_doc(&app).title, "s.html");
    assert!(app.preview.current().is_none(), "the preview is closed");
    let _ = app.apply(Command::ToggleMarkdown);
    assert_eq!(message(&app), "HTML: image");
    assert!(matches!(app.mode, Mode::Preview));
    assert_eq!(
        app.preview.current(),
        Some(tmp.path().join("s.html").as_path())
    );
}

#[test]
fn pane_preview_switches_html_to_text_across_files() {
    let _browser = fake_browser();
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("a.html"), "<p>a</p>\n").unwrap();
    fs::write(tmp.path().join("b.htm"), "<p>b</p>\n").unwrap();
    let mut app = app_in(tmp.path());
    let first_line = |app: &App| match app.text.preview.as_ref().map(|p| &p.content) {
        Some(PreviewContent::Text(doc)) => doc.lines[0].to_string(),
        _ => panic!("no text preview"),
    };
    let _ = app.apply(Command::ToggleTextPreview);
    assert!(app.pane_preview_shows_media());
    let _ = app.apply(Command::ToggleMarkdown);
    assert_eq!(message(&app), "HTML: text");
    assert!(!app.pane_preview_shows_media());
    assert_eq!(first_line(&app), "<p>a</p>");
    // Kept for the next HTML file.
    let _ = app.apply(Command::MoveDown(1));
    app.sync_text_preview();
    assert_eq!(first_line(&app), "<p>b</p>");
    let _ = app.apply(Command::ToggleMarkdown);
    assert_eq!(message(&app), "HTML: image");
    assert!(app.pane_preview_shows_media());
}

#[test]
fn toggle_markdown_reports_when_there_is_no_markdown() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("m.rs"), "fn main() {}\n").unwrap();
    let mut app = app_in(tmp.path());
    // File list without the preview.
    let _ = app.apply(Command::ToggleMarkdown);
    assert_eq!(message(&app), "No Markdown shown");
    app.message = None;
    let _ = app.apply(Command::Open);
    let _ = app.apply(Command::ToggleMarkdown);
    assert_eq!(message(&app), "No Markdown shown");
    assert_eq!(viewer_doc(&app).renderer, Renderer::Syntax("Rust".into()));
}

#[test]
fn text_preview_keeps_the_markdown_view_across_files() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("a.md"), "- a\n").unwrap();
    fs::write(tmp.path().join("b.txt"), "b\n").unwrap();
    fs::write(tmp.path().join("c.markdown"), "- c\n").unwrap();
    let mut app = app_in(tmp.path());
    let first_line = |app: &App| match app.text.preview.as_ref().map(|p| &p.content) {
        Some(PreviewContent::Text(doc)) => doc.lines[0].to_string(),
        _ => panic!("no text preview"),
    };
    let _ = app.apply(Command::ToggleTextPreview);
    assert_eq!(first_line(&app), "• a");
    let _ = app.apply(Command::ToggleMarkdown);
    assert_eq!(message(&app), "Markdown: source");
    assert_eq!(first_line(&app), "- a");
    // A plain text file has nothing to switch.
    let _ = app.apply(Command::MoveDown(1));
    app.sync_text_preview();
    let _ = app.apply(Command::ToggleMarkdown);
    assert_eq!(message(&app), "No Markdown shown");
    assert_eq!(first_line(&app), "b");
    // The next Markdown file opens as source too.
    let _ = app.apply(Command::MoveDown(1));
    app.sync_text_preview();
    assert_eq!(first_line(&app), "- c");
    let _ = app.apply(Command::ToggleMarkdown);
    assert_eq!(first_line(&app), "• c");
}

#[test]
fn text_preview_toggles_and_follows_the_cursor() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let preview_title = |app: &App| match app.text.preview.as_ref().map(|p| &p.content) {
        Some(PreviewContent::Text(doc)) => doc.title.clone(),
        _ => panic!("no text preview"),
    };
    let _ = app.apply(Command::ToggleTextPreview);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(preview_title(&app), "a");
    let _ = app.apply(Command::MoveDown(2));
    app.sync_text_preview(); // done before every draw
    assert_eq!(preview_title(&app), "c");
    let _ = app.apply(Command::ToggleTextPreview);
    assert!(app.text.preview.is_none());
    // D needs the other pane's cursor, which the preview hides.
    let _ = app.apply(Command::ToggleTextPreview);
    let _ = app.apply(Command::Diff);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(message(&app), "Close the preview first");
    // So do `c` / `m` (the destination is hidden) and `<` / `>`.
    for cmd in [
        Command::CopyToOther,
        Command::MoveToOther,
        Command::SyncFromOther,
        Command::SyncToOther,
    ] {
        app.message = None;
        let _ = app.apply(cmd);
        assert_eq!(message(&app), "Close the preview first");
    }
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 4);
    let _ = app.apply(Command::ToggleTextPreview);
    // Only from the file list.
    let _ = app.apply(Command::Open);
    let _ = app.apply(Command::ToggleTextPreview);
    assert!(app.text.preview.is_none());
}

/// An app on `dir` whose files named `slow…` open only once the
/// returned flag is set, read in the background as in kura.
fn slow_app(dir: &Path) -> (App, Arc<std::sync::atomic::AtomicBool>) {
    let slow = crate::text_load::slow::SlowFs::default();
    let open = Arc::clone(&slow.open);
    let fs: Arc<dyn crate::vfs::Fs> = Arc::new(slow);
    let mut app = app_in(dir);
    app.left = Pane::with_fs(fs, crate::vfs::Location::Local(dir.to_path_buf())).unwrap();
    app.text.loads.threaded = true;
    app.text.viewer_load.threaded = true;
    (app, open)
}

fn select_name(app: &mut App, name: &str) {
    let pane = app.current_pane_mut();
    pane.selected = pane
        .items
        .iter()
        .position(|e| e.file_name() == name)
        .unwrap();
}

fn preview_text(app: &App) -> String {
    match app.text.preview.as_ref().map(|p| &p.content) {
        Some(PreviewContent::Text(doc)) => format!("{}: {}", doc.title, doc.lines[0]),
        Some(PreviewContent::Message(m)) => m.clone(),
        None => "off".into(),
    }
}

/// Run the event loop's polling until `done` (at most 10 s).
fn poll_until(app: &mut App, done: impl Fn(&App) -> bool) {
    let start = std::time::Instant::now();
    while !done(app) {
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        app.poll_text_loads();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn a_slow_file_does_not_hold_up_the_preview_and_a_late_one_is_dropped() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("fast.txt"), "fast\n").unwrap();
    fs::write(tmp.path().join("slow.txt"), "slow\n").unwrap();
    let (mut app, open) = slow_app(tmp.path());
    select_name(&mut app, "slow.txt");
    let start = std::time::Instant::now();
    let _ = app.apply(Command::ToggleTextPreview);
    app.sync_text_preview();
    assert!(start.elapsed() < std::time::Duration::from_secs(1));
    assert_eq!(preview_text(&app), "Loading…");
    assert!(app.text.loading());
    // Drawn again meanwhile: not asked for again.
    app.sync_text_preview();
    assert!(!app.poll_text_loads());
    // The cursor moves on before the slow file is read.
    select_name(&mut app, "fast.txt");
    app.sync_text_preview();
    open.store(true, std::sync::atomic::Ordering::SeqCst);
    poll_until(&mut app, |app| !app.text.loading());
    assert_eq!(preview_text(&app), "fast.txt: fast");
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(!app.poll_text_loads());
    assert_eq!(preview_text(&app), "fast.txt: fast");
}

#[test]
fn closing_the_preview_cancels_its_read() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("slow.txt"), "slow\n").unwrap();
    let (mut app, open) = slow_app(tmp.path());
    let _ = app.apply(Command::ToggleTextPreview);
    app.sync_text_preview();
    assert!(app.text.loading());
    let _ = app.apply(Command::ToggleTextPreview);
    assert!(!app.text.loading());
    open.store(true, std::sync::atomic::Ordering::SeqCst);
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(!app.poll_text_loads());
    // Opened again: read again.
    let _ = app.apply(Command::ToggleTextPreview);
    poll_until(&mut app, |app| !app.text.loading());
    assert_eq!(preview_text(&app), "slow.txt: slow");
}

#[test]
fn a_changed_file_keeps_its_old_contents_until_read_again() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("slow.txt");
    fs::write(&file, "old\n").unwrap();
    let (mut app, open) = slow_app(tmp.path());
    open.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = app.apply(Command::ToggleTextPreview);
    poll_until(&mut app, |app| !app.text.loading());
    assert_eq!(preview_text(&app), "slow.txt: old");
    open.store(false, std::sync::atomic::Ordering::SeqCst);
    fs::write(&file, "new\n").unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(later)
        .unwrap();
    app.sync_text_preview();
    assert!(app.text.loading());
    assert_eq!(preview_text(&app), "slow.txt: old", "no Loading… flash");
    open.store(true, std::sync::atomic::Ordering::SeqCst);
    poll_until(&mut app, |app| !app.text.loading());
    assert_eq!(preview_text(&app), "slow.txt: new");
}

#[test]
fn a_host_in_use_by_a_copy_holds_the_preview() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("a.txt"), "a\n").unwrap();
    let busy = crate::text_load::slow::SlowFs {
        busy: true,
        ..Default::default()
    };
    let fs: Arc<dyn crate::vfs::Fs> = Arc::new(busy);
    let mut app = app_in(tmp.path());
    app.left = Pane::with_fs(fs, crate::vfs::Location::Local(tmp.path().to_path_buf())).unwrap();
    app.text.loads.threaded = true;
    let _ = app.apply(Command::ToggleTextPreview);
    poll_until(&mut app, |app| !app.text.loading());
    assert_eq!(
        preview_text(&app),
        "Busy: a copy is using this host; the preview follows when it is done"
    );
    assert!(app.message.is_none(), "not an error");
    // Read at the next sync (after the copy).
    app.left = Pane::new(tmp.path().to_path_buf()).unwrap();
    app.sync_text_preview();
    poll_until(&mut app, |app| !app.text.loading());
    assert_eq!(preview_text(&app), "a.txt: a");
}

#[test]
fn archives_are_listed_in_the_pane_preview_and_the_viewer() {
    use crate::archive::fixtures::{gzip, tar_bytes, zip_bytes, UTF8};
    let tmp = tempfile::tempdir().unwrap();
    let zip = zip_bytes(&[(b"dir/", UTF8, b""), (b"dir/f.txt", UTF8, b"hello")]);
    fs::write(tmp.path().join("a.zip"), zip).unwrap();
    let tar = tar_bytes(&[(b"t.txt", tar::EntryType::Regular, b"x", None)]);
    fs::write(tmp.path().join("b.tgz"), gzip(&tar)).unwrap();
    fs::write(tmp.path().join("c.zip"), "not a zip").unwrap();
    let mut app = app_in(tmp.path());
    let lines = |doc: &TextDoc| -> Vec<String> {
        doc.lines
            .iter()
            .map(std::string::ToString::to_string)
            .collect()
    };
    select_name(&mut app, "a.zip");
    let _ = app.apply(Command::ToggleTextPreview);
    assert!(
        preview_text(&app).starts_with("a.zip: zip archive: 2 item(s), "),
        "{}",
        preview_text(&app)
    );
    let Some(PreviewContent::Text(doc)) = app.text.preview.as_ref().map(|p| &p.content) else {
        panic!("a listing expected");
    };
    assert!(lines(doc).iter().any(|l| l.ends_with("  dir/f.txt")));
    select_name(&mut app, "b.tgz");
    app.sync_text_preview();
    assert!(
        preview_text(&app).starts_with("b.tgz: tar.gz archive: 1 item(s), "),
        "{}",
        preview_text(&app)
    );
    // Not an archive after all: said in the preview, not as an error.
    select_name(&mut app, "c.zip");
    app.sync_text_preview();
    assert!(
        preview_text(&app).starts_with("Cannot read the archive: "),
        "{}",
        preview_text(&app)
    );
    assert!(app.message.is_none());

    // `Enter` goes into it, like into a folder (#204).
    let _ = app.apply(Command::ToggleTextPreview);
    select_name(&mut app, "a.zip");
    let _ = app.apply(Command::Open);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(app.current_pane().current_dir(), tmp.path().join("a.zip"));
    assert_eq!(names(&app), ["dir"]);
}

#[test]
fn the_viewer_opens_at_once_and_shows_a_slow_file_when_read() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("slow.rs"), "fn slow() {}\n").unwrap();
    fs::write(tmp.path().join("slow2.txt"), "two\n").unwrap();
    let (mut app, open) = slow_app(tmp.path());
    select_name(&mut app, "slow.rs");
    let start = std::time::Instant::now();
    let _ = app.apply(Command::Open);
    assert!(start.elapsed() < std::time::Duration::from_secs(1));
    let doc = |app: &App| match &app.mode {
        Mode::Viewer { doc, .. } => format!("{}: {}", doc.title, doc.lines[0]),
        _ => "no viewer".into(),
    };
    assert_eq!(doc(&app), "slow.rs: Loading…");
    let _ = app.apply(Command::MoveDown(3));
    open.store(true, std::sync::atomic::Ordering::SeqCst);
    poll_until(&mut app, |app| !app.text.loading());
    assert_eq!(doc(&app), "slow.rs: fn slow() {}");
    assert!(matches!(
        &app.mode,
        Mode::Viewer { doc, offset: 0, .. } if doc.renderer == Renderer::Syntax("Rust".into())
    ));

    // Left before it was read: the result is not shown.
    let _ = app.apply(Command::Back);
    open.store(false, std::sync::atomic::Ordering::SeqCst);
    select_name(&mut app, "slow2.txt");
    let _ = app.apply(Command::Open);
    assert_eq!(doc(&app), "slow2.txt: Loading…");
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));
    app.poll_text_loads();
    assert!(!app.text.loading());
    open.store(true, std::sync::atomic::Ordering::SeqCst);
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(!app.poll_text_loads());
    assert!(matches!(app.mode, Mode::Filer));
}

#[test]
fn the_viewer_read_goes_on_under_the_key_help() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("slow.txt"), "slow\n").unwrap();
    let (mut app, open) = slow_app(tmp.path());
    let _ = app.apply(Command::Open);
    let _ = app.apply(Command::Help);
    assert!(matches!(app.mode, Mode::Help { .. }));
    open.store(true, std::sync::atomic::Ordering::SeqCst);
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(!app.poll_text_loads(), "not shown under the help");
    assert!(!app.text.loading(), "kept, so the loop need not wake");
    assert!(app.text.viewer_ready.is_some());
    let _ = app.apply(Command::Back);
    assert!(app.poll_text_loads());
    assert!(matches!(
        &app.mode,
        Mode::Viewer { doc, .. } if doc.lines[0].to_string() == "slow"
    ));
}

#[test]
fn the_preview_reads_an_entry_once_until_it_changes() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("a.rs"), "fn a() {}\n").unwrap();
    fs::write(tmp.path().join("b.txt"), "b\n").unwrap();
    fs::create_dir(tmp.path().join("empty")).unwrap();
    let slow = crate::text_load::slow::SlowFs::default();
    let opens = Arc::clone(&slow.opens);
    let fs: Arc<dyn crate::vfs::Fs> = Arc::new(slow);
    let mut app = app_in(tmp.path());
    app.left = Pane::with_fs(fs, crate::vfs::Location::Local(tmp.path().to_path_buf())).unwrap();
    let _ = app.apply(Command::ToggleTextPreview);
    for name in ["a.rs", "a.rs", "b.txt", "b.txt", "a.rs"] {
        select_name(&mut app, name);
        app.sync_text_preview();
        app.sync_text_preview();
    }
    assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 3);
    assert_eq!(preview_text(&app), "a.rs: fn a() {}");
    // An empty folder has no entry to show.
    let _ = app.apply(Command::ChangeDir(tmp.path().join("empty")));
    app.sync_text_preview();
    assert_eq!(preview_text(&app), "");
}

#[test]
fn a_fifo_is_not_read() {
    let tmp = tempfile::tempdir().unwrap();
    let fifo = tmp.path().join("pipe");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .is_ok_and(|s| s.success());
    if !made {
        return; // no mkfifo here
    }
    let mut app = app_in(tmp.path());
    app.text.loads.threaded = true;
    app.text.viewer_load.threaded = true;
    let _ = app.apply(Command::ToggleTextPreview);
    assert_eq!(preview_text(&app), "Not a regular file");
    assert!(!app.text.loading());
    let _ = app.apply(Command::ToggleTextPreview);
    let _ = app.apply(Command::Open);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(message(&app), "Not a regular file: pipe");
    assert!(!app.text.loading());
}

#[test]
fn a_viewer_read_error_goes_back_to_the_list() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("slow.bin"), [0xffu8, 0xfe, 0]).unwrap();
    let (mut app, open) = slow_app(tmp.path());
    let _ = app.apply(Command::Open);
    open.store(true, std::sync::atomic::Ordering::SeqCst);
    poll_until(&mut app, |app| !app.text.loading());
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(
        message(&app),
        "stream did not contain valid UTF-8: slow.bin"
    );
}

#[test]
fn filer_commands_are_ignored_in_other_modes() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::Delete(DeleteKind::Normal));
    let _ = app.apply(Command::Yank);
    assert!(matches!(app.mode, Mode::Sort { .. }));
    assert!(app.clipboard.paths.is_empty());
}
