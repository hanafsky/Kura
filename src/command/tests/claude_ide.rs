use super::*;
use crate::claude_ide::tests::{call, connect_ready, next_or_ping, open_diff, read_json, start};
use serde_json::{json, Value};
use std::net::TcpStream;
use tungstenite::WebSocket;

struct Setup {
    app: App,
    ws: Option<WebSocket<TcpStream>>,
    _locks: tempfile::TempDir,
}

/// kura in `dir` with the server on (its lock files elsewhere),
/// and a Claude Code connected if `connect`.
fn setup(dir: &Path, connect: bool) -> Setup {
    let locks = tempfile::tempdir().unwrap();
    let (ide, path, lock) = start(locks.path(), vec![dir.to_path_buf()]);
    let ws = connect.then(|| connect_ready(&ide, &lock, &path));
    let mut app = app_in(dir);
    app.agent.claude_ide = Some(ide);
    Setup {
        app,
        ws,
        _locks: locks,
    }
}

fn mentioned(ws: &mut WebSocket<TcpStream>, n: usize) -> Vec<Value> {
    (0..n).map(|_| read_json(ws)["params"].clone()).collect()
}

#[test]
fn y_mentions_the_marked_entries_while_connected() {
    let tmp = abcd();
    let mut s = setup(tmp.path(), true);
    let _ = s.app.apply(Command::MoveDown(1));
    let _ = s.app.apply(Command::ToggleMark);
    let _ = s.app.apply(Command::MoveDown(2));
    let _ = s.app.apply(Command::ToggleMark);
    let _ = s.app.apply(Command::CopyAtPaths);
    let path = |n: &str| tmp.path().join(n).to_str().unwrap().to_string();
    assert_eq!(
        mentioned(s.ws.as_mut().unwrap(), 2),
        [
            json!({"filePath": path("b")}),
            json!({"filePath": path("d")})
        ]
    );
    assert_eq!(message(&s.app), "Sent 2 path(s) to Claude Code");
    assert!(marked(&s.app).is_empty());
    // Not copied as well.
    assert_eq!(last_copy(), None);
}

#[test]
fn y_without_marks_mentions_the_cursor_entry_folders_too() {
    let tmp = abcd();
    fs::create_dir(tmp.path().join("dir")).unwrap();
    let mut s = setup(tmp.path(), true);
    while selected_name(&s.app) != "dir" {
        let _ = s.app.apply(Command::MoveDown(1));
    }
    let _ = s.app.apply(Command::CopyAtPaths);
    let dir = tmp.path().join("dir").to_str().unwrap().to_string();
    assert_eq!(
        mentioned(s.ws.as_mut().unwrap(), 1),
        [json!({"filePath": dir})]
    );
}

#[test]
fn y_copies_as_before_while_not_connected_and_says_so() {
    let tmp = abcd();
    let mut s = setup(tmp.path(), false);
    let _ = s.app.apply(Command::CopyAtPaths);
    assert_eq!(last_copy().as_deref(), Some("@a"));
    assert_eq!(
        message(&s.app),
        "Copied 1 path(s) (Claude Code not connected)"
    );
}

#[test]
fn y_copies_as_before_when_the_feature_is_off() {
    let tmp = abcd();
    let mut app = app_in(tmp.path());
    let _ = app.apply(Command::CopyAtPaths);
    assert_eq!(last_copy().as_deref(), Some("@a"));
    assert_eq!(message(&app), "Copied 1 path(s)");
}

#[test]
fn y_refuses_entries_on_an_ssh_host_or_in_an_archive() {
    use crate::vfs::{mem::MemFs, Location};
    let tmp = abcd();
    let mut s = setup(tmp.path(), true);
    let fs = MemFs::with(&["/r"], &[("/r/a.txt", "hello")]);
    let remote = Location::Remote {
        host: "web".into(),
        path: "/r".into(),
    };
    let archive = Location::Archive {
        outer: Box::new(Location::Local(tmp.path().join("x.zip"))),
        path: "/r".into(),
    };
    for location in [remote, archive] {
        s.app.left = Pane::with_fs(Arc::<MemFs>::clone(&fs), location).unwrap();
        s.app.message = None;
        let _ = s.app.apply(Command::CopyAtPaths);
        assert_eq!(message(&s.app), crate::claude_ide::LOCAL_ONLY.en);
        assert_eq!(last_copy(), None);
    }
    // Nothing reached Claude Code: the next message is a later
    // mention from the local pane.
    s.app.left = Pane::new(tmp.path().to_path_buf()).unwrap();
    let _ = s.app.apply(Command::CopyAtPaths);
    let a = tmp.path().join("a").to_str().unwrap().to_string();
    assert_eq!(
        mentioned(s.ws.as_mut().unwrap(), 1),
        [json!({"filePath": a})]
    );
}

#[test]
fn y_refuses_paths_denied_to_ai() {
    let tmp = abcd();
    let mut s = setup(tmp.path(), true);
    s.app.guard.policy = deny_policy(tmp.path(), &["a"]);
    let _ = s.app.apply(Command::CopyAtPaths);
    assert!(message(&s.app).starts_with("Not sent to Claude Code"));
    assert!(message(&s.app).contains(crate::ade::DENIED_WARNING.en));
    let _ = s.app.apply(Command::MoveDown(1));
    let _ = s.app.apply(Command::CopyAtPaths);
    let b = tmp.path().join("b").to_str().unwrap().to_string();
    // `a` never went.
    assert_eq!(
        mentioned(s.ws.as_mut().unwrap(), 1),
        [json!({"filePath": b})]
    );
}

fn send(ws: &mut WebSocket<TcpStream>, msg: &Value) {
    ws.send(tungstenite::Message::text(msg.to_string()))
        .unwrap();
}

/// Poll kura until `f` holds.
fn until(app: &mut App, mut f: impl FnMut(&App) -> bool) -> bool {
    crate::claude_ide::tests::wait_for(|| {
        let _ = app.poll_claude_ide();
        f(app)
    })
}

fn viewer_lines(app: &App) -> Vec<String> {
    match &app.mode {
        Mode::Viewer {
            doc, diff: true, ..
        } => doc.lines.iter().map(ToString::to_string).collect(),
        _ => Vec::new(),
    }
}

fn in_diff(app: &App) -> bool {
    matches!(app.mode, Mode::Viewer { diff: true, .. })
}

#[test]
fn claude_codes_edit_opens_as_a_diff_and_goes_when_answered() {
    let tmp = abcd();
    let mut s = setup(tmp.path(), true);
    let ws = s.ws.as_mut().unwrap();
    let a = tmp.path().join("a").to_str().unwrap().to_string();
    send(ws, &open_diff(5, &a, "A\n", "t1"));
    assert!(until(&mut s.app, in_diff));
    let lines = viewer_lines(&s.app);
    assert!(lines.contains(&"-a".to_string()), "{lines:?}");
    assert!(lines.contains(&"+A".to_string()), "{lines:?}");
    // kura answers nothing; the user answers in Claude Code.
    assert_eq!(next_or_ping(ws)["id"], 999);
    // Answered there: Claude Code closes it.
    send(ws, &call(6, "close_tab", json!({"tab_name": "t1"})));
    assert!(until(&mut s.app, |app| matches!(app.mode, Mode::Filer)));
    // The file itself is untouched.
    assert_eq!(fs::read_to_string(tmp.path().join("a")).unwrap(), "a");
}

#[test]
fn a_new_file_shows_all_its_lines_added() {
    let tmp = abcd();
    let mut s = setup(tmp.path(), true);
    let ws = s.ws.as_mut().unwrap();
    let n = tmp.path().join("new.txt").to_str().unwrap().to_string();
    send(ws, &open_diff(5, &n, "1\n2\n", "t1"));
    assert!(until(&mut s.app, in_diff));
    let lines = viewer_lines(&s.app);
    assert!(lines.contains(&"--- /dev/null".to_string()), "{lines:?}");
    assert!(lines.contains(&"+1".to_string()) && lines.contains(&"+2".to_string()));
    send(ws, &call(6, "closeAllDiffTabs", json!({})));
    assert!(until(&mut s.app, |app| matches!(app.mode, Mode::Filer)));
}

#[test]
fn a_diff_waits_while_the_user_is_elsewhere() {
    let tmp = abcd();
    let mut s = setup(tmp.path(), true);
    let _ = s.app.apply(Command::SortMenu);
    let a = tmp.path().join("a").to_str().unwrap().to_string();
    send(s.ws.as_mut().unwrap(), &open_diff(5, &a, "A\n", "t1"));
    assert!(until(&mut s.app, |app| message(app)
        .contains("back in the file list")));
    std::thread::sleep(std::time::Duration::from_millis(100));
    let _ = s.app.poll_claude_ide();
    assert!(matches!(s.app.mode, Mode::Sort { .. }));
    let _ = s.app.apply(Command::Back);
    assert!(until(&mut s.app, in_diff));
    // Closed by the user: it does not open again by itself.
    let _ = s.app.apply(Command::Back);
    let _ = s.app.poll_claude_ide();
    assert!(matches!(s.app.mode, Mode::Filer));
}

#[test]
fn edits_kura_cannot_show_are_answered_not_implemented_and_said_loudly() {
    let tmp = abcd();
    let big = tmp.path().join("big");
    fs::write(&big, vec![b'x'; 1 << 21]).unwrap();
    let mut s = setup(tmp.path(), true);
    let ws = s.ws.as_mut().unwrap();
    let path = |n: &str| tmp.path().join(n).to_str().unwrap().to_string();
    for (id, file) in [(6, path("big")), (7, "rel/x".to_string())] {
        send(ws, &open_diff(id, &file, "A\n", "t"));
        assert!(until(&mut s.app, |app| message(app)
            .contains("Cannot show the diff")));
        // Claude Code shows none either: the user is told so, as an
        // error.
        assert!(message(&s.app).contains("answer No if unsure"));
        assert!(s
            .app
            .message
            .as_ref()
            .is_some_and(|m| m.level == crate::app::MessageLevel::Error));
        let reply = read_json(ws);
        assert_eq!(reply["id"], id);
        // "Not implemented": Claude Code keeps its own Yes / No.
        assert_eq!(reply["error"]["code"], -32601);
        assert!(reply.get("result").is_none());
        s.app.message = None;
    }
    assert!(matches!(s.app.mode, Mode::Filer));
}

#[test]
fn a_diff_cut_short_says_so_in_its_title() {
    let tmp = abcd();
    let mut s = setup(tmp.path(), true);
    let n = tmp.path().join("long").to_str().unwrap().to_string();
    let long: String = (0..crate::claude_diff::MAX_SHOWN_LINES + 10)
        .map(|i| format!("{i}\n"))
        .collect();
    send(s.ws.as_mut().unwrap(), &open_diff(5, &n, &long, "t1"));
    assert!(until(&mut s.app, in_diff));
    let Mode::Viewer { doc, .. } = &s.app.mode else {
        unreachable!()
    };
    assert!(doc.title.contains("lines only"), "{}", doc.title);
}

/// A reader that hangs, as on a hung mount, until `open` is told;
/// paths ending in `boom` panic instead.
fn hanging_reader(app: &mut App) -> std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)> {
    let gate = std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
    let g = std::sync::Arc::clone(&gate);
    app.agent.claude_ide.as_mut().unwrap().diffs.read = std::sync::Arc::new(move |p| {
        assert!(!p.ends_with("boom"), "boom");
        let (open, cv) = &*g;
        let mut o = open.lock().unwrap();
        while !*o {
            o = cv.wait(o).unwrap();
        }
        crate::claude_diff::read_old(p)
    });
    gate
}

fn running(app: &App) -> usize {
    app.agent.claude_ide.as_ref().unwrap().diffs.running()
}

#[test]
fn diffs_held_by_a_hung_mount_are_limited() {
    let tmp = abcd();
    let mut s = setup(tmp.path(), true);
    let gate = hanging_reader(&mut s.app);
    let max = crate::claude_diff::MAX_RUNNING;
    let a = tmp.path().join("a").to_str().unwrap().to_string();
    let ws = s.ws.as_mut().unwrap();
    for i in 0..max {
        send(ws, &open_diff(i as u64, &a, "A\n", &format!("t{i}")));
    }
    assert!(until(&mut s.app, |app| running(app) == max));
    // One more: no thread started, answered -32601, said loudly.
    send(ws, &open_diff(50, &a, "A\n", "t50"));
    assert!(until(&mut s.app, |app| message(app).contains("(busy)")));
    assert!(message(&s.app).contains("Claude Code shows none either"));
    let reply = read_json(ws);
    assert_eq!(
        (reply["id"].clone(), reply["error"]["code"].clone()),
        (json!(50), json!(-32601))
    );
    assert_eq!(running(&s.app), max);
    // The mount comes back: the threads end, and are counted so.
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
    assert!(until(&mut s.app, |app| running(app) == 0 && in_diff(app)));
    // The held ones are not answered.
    assert_eq!(next_or_ping(ws)["id"], 999);
}

#[test]
fn a_diff_thread_that_panics_is_no_longer_counted() {
    let tmp = abcd();
    let mut s = setup(tmp.path(), true);
    let _gate = hanging_reader(&mut s.app);
    let boom = tmp.path().join("boom").to_str().unwrap().to_string();
    let ws = s.ws.as_mut().unwrap();
    for i in 0..=crate::claude_diff::MAX_RUNNING {
        send(ws, &open_diff(i as u64, &boom, "A\n", &format!("t{i}")));
        assert!(until(&mut s.app, |app| message(app).contains("internal error")));
        assert_eq!(read_json(ws)["error"]["code"], -32601);
        s.app.message = None;
    }
    assert_eq!(running(&s.app), 0);
}

#[test]
fn paths_denied_to_ai_are_shown_to_the_user() {
    let tmp = abcd();
    let mut s = setup(tmp.path(), true);
    s.app.guard.policy = deny_policy(tmp.path(), &["a"]);
    let ws = s.ws.as_mut().unwrap();
    let a = tmp.path().join("a").to_str().unwrap().to_string();
    send(ws, &open_diff(5, &a, "A\n", "t1"));
    assert!(until(&mut s.app, in_diff));
    assert!(viewer_lines(&s.app).contains(&"+A".to_string()));
    // Nothing goes back to Claude Code.
    assert_eq!(next_or_ping(ws)["id"], 999);
}

#[test]
fn past_the_limit_the_oldest_diff_goes_unanswered() {
    let tmp = abcd();
    let mut s = setup(tmp.path(), true);
    // Elsewhere, so that the diffs wait.
    let _ = s.app.apply(Command::SortMenu);
    let ws = s.ws.as_mut().unwrap();
    let a = tmp.path().join("a").to_str().unwrap().to_string();
    let max = crate::claude_diff::MAX_DIFFS;
    for i in 0..=max {
        send(
            ws,
            &open_diff(i as u64, &a, &format!("{i}\n"), &format!("t{i}")),
        );
        // One at a time: not past [`MAX_RUNNING`] being made.
        let tab = format!("t{i}");
        assert!(until(&mut s.app, |app| running(app) == 0
            && app.agent.claude_ide.as_ref().unwrap().diffs.tabs().last()
                == Some(&tab)));
    }
    assert!(until(&mut s.app, |app| message(app)
        .contains("opens back in the file list")
        && app.agent.claude_ide.as_ref().unwrap().diffs.tabs().last()
            == Some(&format!("t{max}"))));
    let tabs = s.app.agent.claude_ide.as_ref().unwrap().diffs.tabs();
    assert_eq!(tabs.len(), max);
    assert_eq!(tabs[0], "t1");
    // None answered, not even the one dropped.
    assert_eq!(next_or_ping(ws)["id"], 999);
    // The oldest kept opens first.
    let _ = s.app.apply(Command::Back);
    assert!(until(&mut s.app, in_diff));
    assert!(viewer_lines(&s.app).contains(&"+1".to_string()));
}

#[test]
fn send_confirm_asks_before_y_sends_to_claude_code() {
    let tmp = abcd();
    let mut s = setup(tmp.path(), true);
    s.app.agent.claude_ide.as_mut().unwrap().confirm = true;
    let _ = s.app.apply(Command::CopyAtPaths);
    match &s.app.mode {
        Mode::SendTarget { targets, .. } => {
            assert_eq!(targets.len(), 1);
            assert_eq!(targets[0].label(), "Claude Code (/ide)");
        }
        _ => panic!("no send dialog"),
    }
    // Cancelled: nothing sent.
    let _ = s.app.apply(Command::Back);
    assert!(matches!(s.app.mode, Mode::Filer));
    let ws = s.ws.as_mut().unwrap();
    assert_eq!(next_or_ping(ws)["id"], 999);
    // Confirmed: sent.
    let _ = s.app.apply(Command::CopyAtPaths);
    let _ = s.app.apply(Command::SendConfirm);
    let a = tmp.path().join("a").to_str().unwrap().to_string();
    assert_eq!(
        mentioned(s.ws.as_mut().unwrap(), 1),
        [json!({"filePath": a})]
    );
    assert_eq!(message(&s.app), "Sent 1 path(s) to Claude Code");
}

#[test]
fn the_lock_file_lists_the_start_folders_but_never_root_or_home() {
    let tmp = abcd();
    fs::create_dir(tmp.path().join("sub")).unwrap();
    let mut app = app_in(tmp.path());
    app.right = Pane::new(tmp.path().join("sub")).unwrap();
    let folders = |app: &App, home: &Path| crate::claude_ide::workspace_folders(app, Some(home));
    let elsewhere = Path::new("/nonexistent-home");
    assert_eq!(
        folders(&app, elsewhere),
        [tmp.path().to_path_buf(), tmp.path().join("sub")]
    );
    // A Claude Code anywhere below `/` or the home folder would
    // take kura for its IDE.
    app.right = Pane::new(PathBuf::from("/")).unwrap();
    assert_eq!(folders(&app, elsewhere), [tmp.path().to_path_buf()]);
    assert_eq!(folders(&app, tmp.path()), Vec::<PathBuf>::new());
    // Nor a folder denied to AI.
    app.right = Pane::new(tmp.path().join("sub")).unwrap();
    app.guard.policy = deny_policy(tmp.path(), &["sub"]);
    assert_eq!(folders(&app, elsewhere), [tmp.path().to_path_buf()]);
}
