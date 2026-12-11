use super::*;
use crate::ade::tmux::tests::TestServer;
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
fn sends_marked_entries_to_the_agent_pane() {
    let tmp = abcd();
    // tmux reports the agent's directory without symlinks.
    let dir = tmp.path().canonicalize().unwrap();
    let Some(server) = TestServer::start() else {
        return;
    };
    let Some(w) = server.with_agent(&dir) else {
        return;
    };
    let mut app = app_in(&dir);
    app.agent.ade = Ade::Tmux(w.env.clone());
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::MoveDown(1));
    let _ = app.apply(Command::ToggleMark);
    let _ = app.apply(Command::CopyAtPaths);
    // Off the event loop: the key returns before tmux is asked.
    assert!(app.agent.ade_sends.busy());
    wait_for_send(&mut app); // the agents
    wait_for_send(&mut app); // the typing
    assert_eq!(message(&app), "Sent 2 path(s) to codex");
    let (shown, cursor_y) = server.shown(&w.agent_pane, "@c");
    assert_eq!(shown, "@b @c");
    assert_eq!(cursor_y, "0");
    assert!(marked(&app).is_empty());
    assert_eq!(last_copy(), None);
}

#[test]
fn unmarks_the_pane_it_sent_from_after_tab() {
    let tmp = abcd();
    let dir = tmp.path().canonicalize().unwrap();
    let Some(server) = TestServer::start() else {
        return;
    };
    let Some(w) = server.with_agent(&dir) else {
        return;
    };
    let mut app = app_in(&dir);
    app.agent.ade = Ade::Tmux(w.env.clone());
    let _ = app.apply(Command::ToggleMark);
    assert_eq!(app.active, PaneType::Left);
    let _ = app.apply(Command::CopyAtPaths);
    // `Tab` while kura waits for tmux, then mark in the other pane.
    app.switch_pane();
    let _ = app.apply(Command::ToggleMark);
    wait_for_send(&mut app);
    assert_eq!(message(&app), "Sent 1 path(s) to codex");
    assert!(app.left.marked.is_empty(), "{:?}", app.left.marked);
    assert_eq!(app.right.marked.len(), 1);
}

#[test]
fn a_second_y_waits_for_the_first() {
    let tmp = abcd();
    let dir = tmp.path().canonicalize().unwrap();
    let Some(server) = TestServer::start() else {
        return;
    };
    let Some(w) = server.with_agent(&dir) else {
        return;
    };
    let mut app = app_in(&dir);
    app.agent.ade = Ade::Tmux(w.env.clone());
    let _ = app.apply(Command::CopyAtPaths);
    // The agents came back; the typing is on its way.
    let start = std::time::Instant::now();
    while !app.poll_ade_sends() {
        assert!(start.elapsed() < std::time::Duration::from_secs(10));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(app.agent.ade_sends.busy());
    let _ = app.apply(Command::CopyAtPaths);
    assert_eq!(
        message(&app),
        "Still sending to the agent: try again when it is done"
    );
    wait_for_send(&mut app);
    assert_eq!(message(&app), "Sent 1 path(s) to codex");
    // Typed once.
    std::thread::sleep(std::time::Duration::from_millis(300));
    let (shown, _) = server.shown(&w.agent_pane, "@a");
    assert_eq!(shown, "@a");
}

#[test]
fn copies_instead_while_the_panes_are_synchronized() {
    let tmp = abcd();
    let dir = tmp.path().canonicalize().unwrap();
    let Some(server) = TestServer::start() else {
        return;
    };
    let Some(w) = server.with_agent(&dir) else {
        return;
    };
    server.synchronize(true);
    let mut app = app_in(&dir);
    app.agent.ade = Ade::Tmux(w.env.clone());
    let _ = app.apply(Command::CopyAtPaths);
    wait_for_send(&mut app);
    assert_eq!(
        message(&app),
        "Not typed: the panes are synchronized (synchronize-panes); copied 1 path(s)"
    );
    assert_eq!(last_copy().as_deref(), Some("@a"));
    server.synchronize(false);
    for pane in [&w.kura_pane, &w.agent_pane] {
        assert_eq!(server.out(&["capture-pane", "-p", "-t", pane]), "");
    }
}
