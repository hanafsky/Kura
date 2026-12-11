use super::*;

thread_local! {
    /// Paths given to [`record_open`] on this test's thread.
    static OPENED: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Stand-in for `media::open_external` that launches nothing.
fn record_open(path: &Path) -> std::io::Result<()> {
    OPENED.with(|o| o.borrow_mut().push(path.to_path_buf()));
    Ok(())
}

fn opened() -> Vec<PathBuf> {
    OPENED.with(|o| o.borrow_mut().drain(..).collect())
}

#[test]
fn open_editor_opens_office_documents_and_pdf_with_the_default_app() {
    let tmp = tempfile::tempdir().unwrap();
    for name in ["b.PPTX", "c.pdf", "d.txt"] {
        fs::write(tmp.path().join(name), "").unwrap();
    }
    // A directory with a document-like name is still edited.
    fs::create_dir(tmp.path().join("a.docx")).unwrap();
    let mut app = app_in(tmp.path());
    app.open_external = record_open;
    let mut cases = Vec::new();
    for _ in 0..4 {
        app.message = None;
        let _ = app.apply(Command::OpenEditor);
        cases.push((
            selected_name(&app),
            app.pending.edit.take().is_some(),
            app.message.as_ref().map(|m| (m.level, m.text.clone())),
            opened().len(),
        ));
        let _ = app.apply(Command::MoveDown(1));
    }
    let default_app = Some((MessageLevel::Info, OPENED_WITH_DEFAULT_APP.en.to_string()));
    assert_eq!(
        cases,
        [
            ("a.docx".to_string(), true, None, 0),
            ("b.PPTX".to_string(), false, default_app.clone(), 1),
            ("c.pdf".to_string(), false, default_app, 1),
            ("d.txt".to_string(), true, None, 0),
        ]
    );
}

#[test]
fn open_editor_reports_a_failing_default_app() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join("a.xlsx"), "").unwrap();
    let mut app = app_in(tmp.path());
    app.open_external = |_| Err(std::io::Error::from(std::io::ErrorKind::NotFound));
    let _ = app.apply(Command::OpenEditor);
    assert_eq!(app.pending.edit, None);
    let msg = app.message.as_ref().unwrap();
    assert_eq!(msg.level, MessageLevel::Error);
    assert!(msg.text.contains("a.xlsx"), "{}", msg.text);
}

#[test]
fn open_editor_is_ignored_outside_the_file_list() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::SearchStart);
    let _ = app.apply(Command::OpenEditor);
    assert_eq!(app.pending.edit, None);
}
