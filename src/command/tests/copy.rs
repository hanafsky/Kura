use super::*;

#[test]
fn copy_at_paths_copies_marked_entries_relative_to_launch_dir() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::MoveDown(3));
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::MoveUp(2));
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::CopyAtPaths);
    assert_eq!(last_copy().as_deref(), Some("@b @d"));
    assert!(marked(&app).is_empty());
    assert_eq!(app.message.as_ref().unwrap().text, "Copied 2 path(s)");
}

#[test]
fn copy_at_paths_without_marks_uses_the_cursor_entry() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::MoveDown(2));
    let _ = app.apply(Command::CopyAtPaths);
    assert_eq!(last_copy().as_deref(), Some("@c"));
    assert_eq!(app.message.as_ref().unwrap().text, "Copied 1 path(s)");
}

#[test]
fn copy_at_paths_is_ignored_outside_the_file_list() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::SortMenu);
    let _ = app.apply(Command::CopyAtPaths);
    assert_eq!(last_copy(), None);
}

#[test]
fn copying_a_path_denied_to_ai_warns() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    app.guard.policy = deny_policy(tmp.path(), &["a"]);
    let _ = app.apply(Command::CopyAtPaths);
    assert_eq!(last_copy().as_deref(), Some("@a"));
    assert!(message(&app).contains(crate::ade::DENIED_WARNING.en));
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::CopyAtPaths);
    assert_eq!(message(&app), "Copied 1 path(s)");
}

#[test]
fn copy_at_paths_in_herdr_core_uses_the_clipboard() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    app.agent.ade = crate::ade::Ade::HerdrCore {
        terminal_id: "t7".into(),
    };
    let _ = app.apply(Command::CopyAtPaths);
    assert_eq!(last_copy().as_deref(), Some("@a"));
}
