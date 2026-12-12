use super::*;
use crate::ade::rex::tests::fake::FakeRex;
use crate::ade::Ade;

/// Let the event loop pick up `Y`'s background job.
fn wait_for_send(app: &mut App) {
    let start = std::time::Instant::now();
    while app.agent.ade_sends.busy() {
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        app.poll_ade_sends();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn sends_marked_entries_to_the_agent_block() {
    let tmp = abcd();
    let dir = tmp.path().canonicalize().unwrap();
    let Some(rex) = FakeRex::start() else {
        return;
    };
    let s = rex.with_agent(&dir);
    let mut app = app_in(&dir);
    app.agent.ade = Ade::Rex(s.env.clone());
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::CopyAtPaths);
    // Off the event loop: the key returns before rex is asked.
    assert!(app.agent.ade_sends.busy());
    wait_for_send(&mut app); // the agents
    wait_for_send(&mut app); // the typing
    assert_eq!(message(&app), "Sent 2 path(s) to codex");
    // Typed once, into the agent's block only, relative to its directory.
    assert_eq!(rex.sent(), [format!("{}|@b @c ", s.agent_block)]);
    assert!(marked(&app).is_empty());
    assert_eq!(last_copy(), None);
}

#[test]
fn copies_when_no_block_runs_an_agent() {
    let tmp = abcd();
    let dir = tmp.path().canonicalize().unwrap();
    let Some(rex) = FakeRex::start() else {
        return;
    };
    let s = rex.with_agent(&dir);
    let shell = r#"{"pid":3,"user_id":501,"name":"zsh"}"#;
    rex.blocks(&[
        (&s.env.block_id, "window:a", shell),
        (&s.agent_block, "window:a", shell),
    ]);
    let mut app = app_in(&dir);
    app.agent.ade = Ade::Rex(s.env.clone());
    let _ = app.apply(Command::CopyAtPaths);
    wait_for_send(&mut app);
    assert_eq!(last_copy().as_deref(), Some("@a"));
    assert_eq!(rex.sent(), [] as [String; 0]);
}

#[test]
fn says_so_when_rex_does_not_answer() {
    let tmp = abcd();
    let dir = tmp.path().canonicalize().unwrap();
    let Some(rex) = FakeRex::start() else {
        return;
    };
    let s = rex.with_agent(&dir);
    rex.down(true);
    let mut app = app_in(&dir);
    app.agent.ade = Ade::Rex(s.env.clone());
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::CopyAtPaths);
    wait_for_send(&mut app);
    // As with tmux: an error in the status line, and the mark is kept.
    assert_eq!(
        message(&app),
        "Send failed: rex: Error: no Rex server is running, and autostart is disabled"
    );
    assert_eq!(marked(&app).len(), 1);
    assert_eq!(rex.sent(), [] as [String; 0]);
}
