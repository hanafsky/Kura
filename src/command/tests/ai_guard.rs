use super::*;

/// The start folder `proj` (with `a.txt`, `.env`, `secrets/key`), a
/// folder `out` outside it, and an app started in `proj` whose AI
/// log is `log`.
struct Setup {
    _tmp: tempfile::TempDir,
    proj: PathBuf,
    out: PathBuf,
    log: PathBuf,
    app: App,
}

fn setup() -> Setup {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (proj, out) = (root.join("proj"), root.join("out"));
    fs::create_dir_all(proj.join("secrets")).unwrap();
    fs::create_dir_all(&out).unwrap();
    fs::write(proj.join("a.txt"), "a").unwrap();
    fs::write(proj.join(".env"), "e").unwrap();
    fs::write(proj.join("secrets/key"), "k").unwrap();
    fs::write(out.join("o.txt"), "o").unwrap();
    fs::write(out.join("id.pem"), "p").unwrap();
    let mut app = app_in(&proj);
    app.guard.policy = deny_policy(&proj, &[".env", "secrets", "*.pem"]);
    let log = root.join("state/ai-actions.log");
    app.guard.log = Some(log.clone());
    Setup {
        _tmp: tmp,
        proj,
        out,
        log,
        app,
    }
}

fn log_lines(log: &Path) -> Vec<serde_json::Value> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[test]
fn kura_msg_is_refused_outside_the_allowed_folders() {
    let mut s = setup();
    let err = s
        .app
        .apply_external(Command::Reveal(s.out.join("o.txt")))
        .unwrap_err();
    assert!(err.starts_with("AI guard refused reveal:"), "{err}");
    assert!(!err.contains("o.txt") && !err.contains(s.out.to_str().unwrap()));
    assert_eq!(message(&s.app), err);
    assert_eq!(s.app.current_pane().current_dir(), s.proj);
    let err = s
        .app
        .apply_external(Command::ChangeDir(s.out.clone()))
        .unwrap_err();
    assert!(err.starts_with("AI guard refused cd:"), "{err}");
    // `..` and a link do not get out.
    let up = s.proj.join("../out");
    assert!(s.app.apply_external(Command::ChangeDir(up)).is_err());
    std::os::unix::fs::symlink(&s.out, s.proj.join("door")).unwrap();
    let door = s.proj.join("door");
    assert!(s.app.apply_external(Command::ChangeDir(door)).is_err());
    assert_eq!(s.app.current_pane().current_dir(), s.proj);
    // Revealing the start folder lists the folder above it.
    let proj = s.proj.clone();
    assert!(s.app.apply_external(Command::Reveal(proj)).is_err());
}

#[test]
fn kura_msg_is_refused_in_denied_places_without_naming_them() {
    let mut s = setup();
    for path in [s.proj.join(".env"), s.proj.join("secrets/key")] {
        let err = s.app.apply_external(Command::Reveal(path)).unwrap_err();
        assert!(err.contains("[ai] deny"), "{err}");
        assert!(!err.contains(".env") && !err.contains("secrets"), "{err}");
    }
    let secrets = s.proj.join("secrets");
    assert!(s.app.apply_external(Command::ChangeDir(secrets)).is_err());
    // A link with a harmless name to a denied file.
    std::os::unix::fs::symlink(s.proj.join(".env"), s.proj.join("notes")).unwrap();
    let notes = s.proj.join("notes");
    assert!(s.app.apply_external(Command::Reveal(notes)).is_err());
    assert_eq!(s.app.current_pane().current_dir(), s.proj);
}

#[test]
fn allowed_requests_run_and_everything_is_logged() {
    let mut s = setup();
    let a = s.proj.join("a.txt");
    assert_eq!(s.app.apply_external(Command::Reveal(a.clone())), Ok(()));
    assert_eq!(selected_name(&s.app), "a.txt");
    let _ = s.app.apply_external(Command::Reveal(s.out.join("o.txt")));
    let lines = log_lines(&s.log);
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["op"], "reveal");
    assert_eq!(lines[0]["path"], a.to_str().unwrap());
    assert_eq!(lines[0]["result"], "allowed");
    assert_eq!(lines[1]["result"], "refused");
    assert!(lines[1]["reason"].as_str().unwrap().contains("outside"));
    assert!(lines[0]["time"].as_str().unwrap().ends_with('Z'));
    // The log names the rule that matched.
    let _ = s.app.apply_external(Command::Reveal(s.proj.join(".env")));
    let last = log_lines(&s.log).pop().unwrap();
    assert!(last["reason"].as_str().unwrap().contains(".env"), "{last}");
}

#[test]
fn nothing_from_ai_runs_unrecorded() {
    let mut s = setup();
    // The log's folder is a file: the log cannot be written.
    fs::write(s.log.parent().unwrap(), "").unwrap();
    let a = s.proj.join("a.txt");
    let err = s.app.apply_external(Command::Reveal(a)).unwrap_err();
    assert!(err.contains("cannot write the AI log"), "{err}");
    assert_ne!(selected_name(&s.app), "a.txt");
}

#[test]
fn keys_are_not_checked() {
    let mut s = setup();
    let out = s.out.clone();
    let _ = s
        .app
        .apply_from(Origin::User, Command::ChangeDir(out.clone()));
    assert_eq!(s.app.current_pane().current_dir(), out);
    assert!(log_lines(&s.log).is_empty());
}

#[test]
fn copying_a_denied_place_into_the_agents_folder_asks() {
    let mut s = setup();
    let out = s.out.clone();
    s.app.left.change_dir(out.clone()).unwrap();
    // `id.pem` (denied) from `out` to `proj` (allowed).
    while selected_name(&s.app) != "id.pem" {
        let _ = s.app.apply(Command::MoveDown(1));
    }
    let _ = s.app.apply(Command::CopyToOther);
    let Mode::ConfirmTransfer { reason, .. } = &s.app.mode else {
        panic!("no warning");
    };
    assert!(
        reason.contains("id.pem") && reason.contains("*.pem"),
        "{reason}"
    );
    let _ = s.app.apply(Command::Back);
    assert!(matches!(s.app.mode, Mode::Filer));
    assert_eq!(message(&s.app), "Copy cancelled");
    assert!(!s.proj.join("id.pem").exists());
    let _ = s.app.apply(Command::CopyToOther);
    let _ = s.app.apply(Command::ConfirmTransfer);
    assert!(s.proj.join("id.pem").exists());
    // `m` asks too.
    fs::remove_file(s.proj.join("id.pem")).unwrap();
    let _ = s.app.apply(Command::MoveToOther);
    assert!(matches!(s.app.mode, Mode::ConfirmTransfer { .. }));
    let _ = s.app.apply(Command::Back);
    assert!(out.join("id.pem").exists());
    // A file that is not denied is copied at once.
    while selected_name(&s.app) != "o.txt" {
        let _ = s.app.apply(Command::MoveDown(1));
    }
    let _ = s.app.apply(Command::CopyToOther);
    assert!(matches!(s.app.mode, Mode::Filer));
    assert!(s.proj.join("o.txt").exists());
}

#[test]
fn the_reason_to_ask_keeps_the_denied_name_as_it_is() {
    let mut s = setup();
    let out = s.out.clone();
    let name = format!("{EVIL}.pem");
    fs::write(out.join(&name), "p").unwrap();
    s.app.left.change_dir(out.clone()).unwrap();
    while selected_name(&s.app) != name {
        let _ = s.app.apply(Command::MoveDown(1));
    }
    let _ = s.app.apply(Command::CopyToOther);
    let Mode::ConfirmTransfer { reason, .. } = &s.app.mode else {
        panic!("no warning");
    };
    // As it is; the dialog makes it harmless
    // (`ui::tests::the_transfer_reason_is_harmless`).
    assert!(reason.contains(&name), "{reason:?}");
    // The copy keeps the name as it is.
    let _ = s.app.apply(Command::ConfirmTransfer);
    assert!(s.proj.join(&name).is_file());
}

#[test]
fn a_folder_holding_a_denied_place_asks_and_p_asks_too() {
    let mut s = setup();
    let out = s.out.clone();
    fs::create_dir_all(out.join("box/deep")).unwrap();
    fs::write(out.join("box/deep/.env"), "e").unwrap();
    s.app.left.change_dir(out.clone()).unwrap();
    let _ = s.app.apply(Command::GoTop);
    assert_eq!(selected_name(&s.app), "box");
    let _ = s.app.apply(Command::CopyToOther);
    assert!(matches!(s.app.mode, Mode::ConfirmTransfer { .. }));
    let _ = s.app.apply(Command::Back);
    // `y` then `p` in the agent's folder.
    let _ = s.app.apply(Command::Yank);
    s.app.switch_pane();
    let _ = s.app.apply(Command::Paste);
    assert!(matches!(s.app.mode, Mode::ConfirmTransfer { .. }));
    let _ = s.app.apply(Command::ConfirmTransfer);
    assert!(s.proj.join("box/deep/.env").exists());
}

#[test]
fn copying_out_of_the_agents_folders_does_not_ask() {
    let mut s = setup();
    let out = s.out.clone();
    s.app.right.change_dir(out.clone()).unwrap();
    // `.env` from `proj` to `out` (not allowed to AI).
    while selected_name(&s.app) != ".env" {
        let _ = s.app.apply(Command::MoveDown(1));
    }
    let _ = s.app.apply(Command::CopyToOther);
    assert!(matches!(s.app.mode, Mode::Filer));
    assert!(out.join(".env").exists());
}

#[test]
fn a_prompt_open_refuses_ai_requests_while_a_warning_is_shown() {
    let mut s = setup();
    let out = s.out.clone();
    s.app.left.change_dir(out).unwrap();
    while selected_name(&s.app) != "id.pem" {
        let _ = s.app.apply(Command::MoveDown(1));
    }
    let _ = s.app.apply(Command::CopyToOther);
    let a = s.proj.join("a.txt");
    assert_eq!(
        s.app.apply_external(Command::Reveal(a)),
        Err("Cannot reveal: finish the current prompt first".into())
    );
    assert!(matches!(s.app.mode, Mode::ConfirmTransfer { .. }));
}
