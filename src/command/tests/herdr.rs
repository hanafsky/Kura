use super::*;
use crate::ade::tests::FakeHerdr;
use crate::ade::Ade;
use serde_json::{json, Value};

fn sent_texts(fake: &FakeHerdr) -> Vec<Value> {
    fake.requests
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r["method"] == "pane.send_text")
        .map(|r| r["params"].clone())
        .collect()
}

fn agent(pane: &str, cwd: &Path) -> Value {
    json!({"pane_id": pane, "workspace_id": "w1", "tab_id": "w1:t1",
           "agent": "claude", "cwd": cwd})
}

#[test]
fn sends_marked_entries_to_the_only_agent() {
    let tmp = abcd();
    let Some(fake) = FakeHerdr::with_agents(json!([
        // kura's own pane is never a target.
        agent("w1:p1", tmp.path()),
        agent("w1:p2", tmp.path()),
    ])) else {
        return;
    };
    let mut app = app_in(tmp.path());
    app.agent.ade = Ade::Herdr(fake.env());
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::CopyAtPaths);
    assert_eq!(
        sent_texts(&fake),
        [json!({"pane_id": "w1:p2", "text": "@b @c "})]
    );
    assert!(marked(&app).is_empty());
    assert_eq!(
        app.message.as_ref().unwrap().text,
        "Sent 2 path(s) to claude"
    );
    assert_eq!(last_copy(), None);
}

#[test]
fn paths_are_relative_to_the_agent_cwd() {
    let tmp = abcd();
    fs::create_dir(tmp.path().join("sub")).unwrap();
    let Some(fake) = FakeHerdr::with_agents(json!([agent("w1:p2", &tmp.path().join("sub"))]))
    else {
        return;
    };
    let mut app = app_in(tmp.path());
    app.agent.ade = Ade::Herdr(fake.env());
    while selected_name(&app) != "a" {
        let _ = app.apply(Command::MoveDown(1));
    }
    let _ = app.apply(Command::CopyAtPaths);
    // `a` is outside the agent's directory, so it stays absolute.
    let text = sent_texts(&fake)[0]["text"].as_str().unwrap().to_string();
    assert_eq!(text, format!("@{} ", tmp.path().join("a").display()));
}

#[test]
fn several_agents_open_the_target_dialog() {
    let tmp = abcd();
    let Some(fake) = FakeHerdr::with_agents(json!([
        agent("w1:p2", tmp.path()),
        agent("w1:p3", tmp.path()),
    ])) else {
        return;
    };
    let mut app = app_in(tmp.path());
    app.agent.ade = Ade::Herdr(fake.env());
    let _ = app.apply(Command::CopyAtPaths);
    assert!(matches!(app.mode, Mode::SendTarget { selected: 0, .. }));
    assert!(sent_texts(&fake).is_empty());
    // Wraps around like the sort menu.
    let _ = app.apply(Command::MoveDown(3));
    assert!(matches!(app.mode, Mode::SendTarget { selected: 1, .. }));
    let _ = app.apply(Command::SendConfirm);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(
        sent_texts(&fake),
        [json!({"pane_id": "w1:p3", "text": "@a "})]
    );
}

#[test]
fn confirm_always_asks_even_for_the_only_agent() {
    let tmp = abcd();
    let Some(fake) = FakeHerdr::with_agents(json!([agent("w1:p2", tmp.path())])) else {
        return;
    };
    let mut app = app_in(tmp.path());
    let mut env = fake.env();
    env.send_confirm_always = true;
    app.agent.ade = Ade::Herdr(env.clone());
    let _ = app.apply(Command::CopyAtPaths);
    assert!(matches!(
        &app.mode,
        Mode::SendTarget { targets, selected: 0, .. } if targets.len() == 1
    ));
    assert!(sent_texts(&fake).is_empty());
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));
    assert!(sent_texts(&fake).is_empty());

    let _ = app.apply(Command::CopyAtPaths);
    let _ = app.apply(Command::SendConfirm);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(
        sent_texts(&fake),
        [json!({"pane_id": "w1:p2", "text": "@a "})]
    );
}

#[test]
fn a_path_denied_to_ai_asks_even_for_the_only_agent() {
    let tmp = abcd();
    let Some(fake) = FakeHerdr::with_agents(json!([agent("w1:p2", tmp.path())])) else {
        return;
    };
    let mut app = app_in(tmp.path());
    app.guard.policy = deny_policy(tmp.path(), &["a"]);
    app.agent.ade = Ade::Herdr(fake.env());
    // `a` (the cursor) is denied: the dialog opens with a warning.
    let _ = app.apply(Command::CopyAtPaths);
    assert!(matches!(
        &app.mode,
        Mode::SendTarget { targets, .. } if targets.len() == 1
    ));
    assert!(message(&app).contains(crate::ade::DENIED_WARNING.en));
    assert!(sent_texts(&fake).is_empty());
    let _ = app.apply(Command::Back);
    // `b` is not: sent at once, as before.
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::CopyAtPaths);
    assert!(matches!(app.mode, Mode::Filer));
    assert_eq!(
        sent_texts(&fake),
        [json!({"pane_id": "w1:p2", "text": "@b "})]
    );
}

#[test]
fn target_dialog_cancel_sends_nothing() {
    let tmp = abcd();
    let Some(fake) = FakeHerdr::with_agents(json!([
        agent("w1:p2", tmp.path()),
        agent("w1:p3", tmp.path()),
    ])) else {
        return;
    };
    let mut app = app_in(tmp.path());
    app.agent.ade = Ade::Herdr(fake.env());
    let _ = app.apply(Command::CopyAtPaths);
    let _ = app.apply(Command::Back);
    assert!(matches!(app.mode, Mode::Filer));
    let _ = app.apply(Command::SendConfirm);
    assert!(sent_texts(&fake).is_empty());
}

#[test]
fn q_in_the_target_dialog_cancels_without_quitting() {
    use crossterm::event::{KeyCode, KeyEvent};
    let tmp = abcd();
    let Some(fake) = FakeHerdr::with_agents(json!([
        agent("w1:p2", tmp.path()),
        agent("w1:p3", tmp.path()),
    ])) else {
        return;
    };
    let mut app = app_in(tmp.path());
    app.agent.ade = Ade::Herdr(fake.env());
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::CopyAtPaths);
    let cmd = crate::input::KeyState::default()
        .translate(&app.mode, KeyEvent::from(KeyCode::Char('q')))
        .unwrap();
    assert!(app.apply(cmd).is_continue());
    assert!(matches!(app.mode, Mode::Filer));
    assert!(sent_texts(&fake).is_empty());
    assert_eq!(marked(&app), [0]);
}

#[test]
fn no_agent_falls_back_to_the_clipboard() {
    let tmp = abcd();
    let Some(fake) = FakeHerdr::with_agents(json!([agent("w1:p1", tmp.path())])) else {
        return;
    };
    let mut app = app_in(tmp.path());
    app.agent.ade = Ade::Herdr(fake.env());
    let _ = app.apply(Command::CopyAtPaths);
    assert_eq!(last_copy().as_deref(), Some("@a"));
    assert_eq!(
        app.message.as_ref().unwrap().text,
        "No agent pane found; copied 1 path(s)"
    );
}

#[test]
fn unreachable_herdr_reports_an_error() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::ToggleMark);
    app.agent.ade = Ade::Herdr(crate::ade::HerdrEnv {
        socket: tmp.path().join("missing.sock"),
        pane_id: None,
        workspace_id: None,
        tab_id: None,
        send_confirm_always: false,
    });
    let _ = app.apply(Command::CopyAtPaths);
    let msg = app.message.as_ref().unwrap();
    assert_eq!(msg.level, MessageLevel::Error);
    assert!(msg.text.starts_with("Send failed: herdr: "), "{}", msg.text);
    assert_eq!(last_copy(), None);
    // The marks stay for another try.
    assert_eq!(marked(&app), [0]);
}

#[test]
fn failed_send_keeps_the_marks() {
    let tmp = abcd();
    let Some(fake) = FakeHerdr::start(|req| {
        let id = req["id"].clone();
        Some(match req["method"].as_str() {
            Some("agent.list") => json!({"id": id, "result": {"type": "agent_list",
                "agents": [{"pane_id": "w1:p2", "workspace_id": "w1", "tab_id": "w1:t1"}]}}),
            _ => json!({"id": id, "error": {"code": "not_found", "message": "pane gone"}}),
        })
    }) else {
        return;
    };
    let mut app = app_in(tmp.path());
    app.agent.ade = Ade::Herdr(fake.env());
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::CopyAtPaths);
    assert_eq!(
        app.message.as_ref().unwrap().text,
        "Send failed: herdr: pane gone"
    );
    assert_eq!(marked(&app), [0]);
}
