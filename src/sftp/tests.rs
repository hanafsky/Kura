use super::*;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};

/// OpenSSH's SFTP server, run directly (no ssh, no network).
fn sftp_server() -> Option<PathBuf> {
    [
        "/usr/libexec/sftp-server",
        "/usr/lib/openssh/sftp-server",
        "/usr/lib/ssh/sftp-server",
        "/usr/libexec/openssh/sftp-server",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|p| p.exists())
}

/// A session with a real `sftp-server` started in `dir`, or `None` (the
/// test is skipped) where OpenSSH's server is not installed.
fn real_server(dir: &Path) -> Option<(SftpFs, PathBuf)> {
    let Some(server) = sftp_server() else {
        eprintln!("sftp-server not found; skipping");
        return None;
    };
    let mut child = Command::new(server)
        .arg("-d")
        .arg(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    Some(SftpFs::start(stdout, stdin, Some(child)).unwrap())
}

fn read_all(fs: &dyn Fs, path: &Path) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    fs.open_read(path)?.read_to_end(&mut out)?;
    Ok(out)
}

fn write_all(fs: &dyn Fs, path: &Path, data: &[u8]) -> io::Result<()> {
    let mut w = fs.open_write(path)?;
    w.write_all(data)?;
    w.flush()
}

#[test]
fn real_server_lists_reads_and_writes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("d")).unwrap();
    std::fs::write(root.join("a.txt"), "hello").unwrap();
    std::os::unix::fs::symlink(root.join("d"), root.join("ld")).unwrap();
    let Some((fs, home)) = real_server(&root) else {
        return;
    };
    assert_eq!(home, root);

    let mut entries = fs.read_dir(&root).unwrap();
    entries.sort_by(|a, b| a.file_name().cmp(b.file_name()));
    let names: Vec<_> = entries.iter().map(crate::vfs::Entry::file_name).collect();
    assert_eq!(names, ["a.txt", "d", "ld"]);
    let [a, d, ld] = &*entries else {
        unreachable!()
    };
    assert_eq!(a.path(), root.join("a.txt"));
    assert_eq!((a.kind(), a.is_dir, a.len()), (FileKind::File, false, 5));
    assert!(a.modified().is_some());
    assert_eq!((d.kind(), d.is_dir), (FileKind::Dir, true));
    assert_eq!((ld.kind(), ld.is_dir), (FileKind::Symlink, true));

    // Larger than one pipelined batch, and not a multiple of a chunk.
    let big: Vec<u8> = (0..(CHUNK * PIPELINE * 2 + 1234))
        .map(|i| (i * 7 % 251) as u8)
        .collect();
    write_all(&fs, &root.join("d/big"), &big).unwrap();
    assert_eq!(std::fs::read(root.join("d/big")).unwrap(), big);
    assert_eq!(read_all(&fs, &root.join("d/big")).unwrap(), big);
    assert_eq!(read_all(&fs, &root.join("a.txt")).unwrap(), b"hello");
    // From an offset on: only the rest is fetched.
    let at = (CHUNK * PIPELINE + 17) as u64;
    let mut tail = Vec::new();
    fs.open_read_at(&root.join("d/big"), at, CHUNK)
        .unwrap()
        .read_to_end(&mut tail)
        .unwrap();
    assert_eq!(tail, big[at as usize..]);
    write_all(&fs, &root.join("empty"), b"").unwrap();
    assert_eq!(read_all(&fs, &root.join("empty")).unwrap(), b"");

    assert!(fs.is_dir(&root.join("ld")));
    assert_eq!(
        fs.symlink_metadata(&root.join("ld")).unwrap().kind,
        FileKind::Symlink
    );
    assert_eq!(fs.canonicalize(&root.join("ld")).unwrap(), root.join("d"));
}

#[test]
fn real_server_changes_files_like_the_local_fs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    std::fs::write(root.join("a"), "a").unwrap();
    std::fs::write(root.join("b"), "b").unwrap();
    let Some((fs, _)) = real_server(&root) else {
        return;
    };

    // Rename never replaces another entry.
    let err = fs.rename(&root.join("a"), &root.join("b")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read_to_string(root.join("b")).unwrap(), "b");
    fs.rename(&root.join("a"), &root.join("c")).unwrap();
    assert!(!root.join("a").exists());

    fs.create_dir(&root.join("d")).unwrap();
    let err = fs.create_dir(&root.join("d")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);

    // The link points at its target (OpenSSH's argument order).
    fs.symlink(Path::new("c"), &root.join("d/link")).unwrap();
    assert_eq!(
        std::fs::read_link(root.join("d/link")).unwrap(),
        Path::new("c")
    );
    assert_eq!(fs.read_link(&root.join("d/link")).unwrap(), Path::new("c"));

    fs.set_mode(&root.join("c"), 0o751).unwrap();
    assert_eq!(fs.metadata(&root.join("c")).unwrap().mode, Some(0o751));

    std::fs::create_dir_all(root.join("d/e/f")).unwrap();
    std::fs::write(root.join("d/e/f/g"), "g").unwrap();
    fs.remove_dir_all(&root.join("d")).unwrap();
    assert!(!root.join("d").exists());
    // The link's target is still there.
    assert!(root.join("c").exists());
    fs.remove_file(&root.join("c")).unwrap();

    let err = fs.metadata(&root.join("missing")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    let err = fs.read_dir(&root.join("missing")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
    let err = fs.open_read(&root.join("missing")).err().unwrap();
    assert_eq!(err.kind(), io::ErrorKind::NotFound);
}

/// One end of a fake server: reads requests from the client, answers with
/// whatever `serve` writes.
fn fake(
    serve: impl FnOnce(&mut UnixStream) + Send + 'static,
    timeout: Duration,
) -> io::Result<(SftpFs, PathBuf)> {
    let limits = Limits {
        reply: timeout,
        ..Limits::default()
    };
    fake_with(serve, limits)
}

/// [`fake`] with the waits of `limits`.
fn fake_with(
    serve: impl FnOnce(&mut UnixStream) + Send + 'static,
    limits: Limits,
) -> io::Result<(SftpFs, PathBuf)> {
    let (client, mut server) = UnixStream::pair().unwrap();
    std::thread::spawn(move || serve(&mut server));
    let reader = client.try_clone().unwrap();
    SftpFs::start_with(reader, client, None, limits)
}

/// Short waits for a busy host and for giving a wait up, far below the
/// reply timeout of 20 seconds: whatever ends inside the tests' bounds
/// (seconds) was ended by these, not by the reply timeout.
fn short_busy() -> Limits {
    Limits {
        reply: Duration::from_secs(20),
        cancel_after: Duration::from_millis(300),
        busy_after: Duration::from_millis(200),
        ..Limits::default()
    }
}

fn packet(ty: u8, body: &[u8]) -> Vec<u8> {
    let mut p = Vec::new();
    put_u32(&mut p, body.len() as u32 + 1);
    p.push(ty);
    p.extend_from_slice(body);
    p
}

/// Read one request: (type, id).
fn request(s: &mut UnixStream) -> Option<(u8, u32)> {
    let p = read_packet(s).ok()??;
    let mut c = Cursor { buf: &p };
    Some((c.u8().ok()?, c.u32().ok()?))
}

fn version(s: &mut UnixStream) {
    request(s).unwrap(); // INIT (the version is read as the id)
    let mut b = Vec::new();
    put_u32(&mut b, 3);
    s.write_all(&packet(fxp::VERSION, &b)).unwrap();
}

fn name_reply(id: u32, name: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    put_u32(&mut b, id);
    put_u32(&mut b, 1);
    put_bytes(&mut b, name);
    put_bytes(&mut b, name);
    put_u32(&mut b, 0);
    packet(fxp::NAME, &b)
}

fn status_reply(id: u32, code: u32, msg: &str) -> Vec<u8> {
    let mut b = Vec::new();
    put_u32(&mut b, id);
    put_u32(&mut b, code);
    put_bytes(&mut b, msg.as_bytes());
    put_bytes(&mut b, b"");
    packet(fxp::STATUS, &b)
}

/// VERSION, then `/home/u` for the REALPATH of `.`.
fn handshake(s: &mut UnixStream) {
    version(s);
    let (ty, id) = request(s).unwrap();
    assert_eq!(ty, fxp::REALPATH);
    s.write_all(&name_reply(id, b"/home/u")).unwrap();
}

#[test]
fn handshake_finds_the_start_directory() {
    let (_, home) = fake(handshake, REPLY_TIMEOUT).unwrap();
    assert_eq!(home, Path::new("/home/u"));
}

#[test]
fn text_from_the_remote_shell_is_reported_instead_of_hanging() {
    let err = fake(
        |s| {
            s.write_all(b"Welcome to the server!\n").unwrap();
            let _ = request(s);
        },
        REPLY_TIMEOUT,
    )
    .err()
    .unwrap();
    assert_eq!(err.to_string(), NOT_SFTP);
}

#[test]
fn a_server_that_hangs_up_before_version_is_reported() {
    let err = fake(|_| {}, REPLY_TIMEOUT).err().unwrap();
    assert_eq!(err.kind(), io::ErrorKind::ConnectionAborted);
    assert_eq!(err.to_string(), "Connection closed");
}

#[test]
fn status_codes_become_io_errors_with_the_server_message() {
    let (fs, _) = fake(
        |s| {
            handshake(s);
            let (_, id) = request(s).unwrap();
            s.write_all(&status_reply(id, status::PERMISSION_DENIED, ""))
                .unwrap();
            let (_, id) = request(s).unwrap();
            s.write_all(&status_reply(
                id,
                4, /* FAILURE */
                "Disk quota exceeded",
            ))
            .unwrap();
            let _ = request(s);
        },
        REPLY_TIMEOUT,
    )
    .unwrap();
    let err = fs.metadata(Path::new("/x")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert_eq!(err.to_string(), "Permission denied");
    let err = fs.remove_file(Path::new("/x")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::Other);
    assert_eq!(err.to_string(), "Disk quota exceeded");
}

#[test]
fn replies_out_of_order_reach_their_requests() {
    let (fs, _) = fake(
        |s| {
            handshake(s);
            // Two READLINKs from one symlink listing would be in order;
            // answer two separate STATs of a READDIR in reverse.
            let (_, open) = request(s).unwrap();
            let mut h = Vec::new();
            put_u32(&mut h, open);
            put_bytes(&mut h, b"h");
            s.write_all(&packet(fxp::HANDLE, &h)).unwrap();
            let (_, rd) = request(s).unwrap();
            let mut b = Vec::new();
            put_u32(&mut b, rd);
            put_u32(&mut b, 2);
            for name in [b"l1", b"l2"] {
                put_bytes(&mut b, name);
                put_bytes(&mut b, name);
                put_u32(&mut b, attr::PERMISSIONS);
                put_u32(&mut b, 0o120_777);
            }
            s.write_all(&packet(fxp::NAME, &b)).unwrap();
            let (_, rd) = request(s).unwrap();
            s.write_all(&status_reply(rd, status::EOF, "")).unwrap();
            let (_, close) = request(s).unwrap();
            s.write_all(&status_reply(close, status::OK, "")).unwrap();
            let (_, st1) = request(s).unwrap();
            let (_, st2) = request(s).unwrap();
            let attrs = |id: u32, mode: u32| {
                let mut b = Vec::new();
                put_u32(&mut b, id);
                put_u32(&mut b, attr::PERMISSIONS);
                put_u32(&mut b, mode);
                packet(fxp::ATTRS, &b)
            };
            // l2 (a file) answered first, then l1 (a directory).
            s.write_all(&attrs(st2, 0o100_644)).unwrap();
            s.write_all(&attrs(st1, 0o040_755)).unwrap();
            let _ = request(s);
        },
        REPLY_TIMEOUT,
    )
    .unwrap();
    let entries = fs.read_dir(Path::new("/d")).unwrap();
    let dirs: Vec<_> = entries
        .iter()
        .map(|e| (e.file_name().to_str().unwrap(), e.is_dir))
        .collect();
    assert_eq!(dirs, [("l1", true), ("l2", false)]);
}

#[test]
fn a_silent_server_times_out_and_the_session_stays_broken() {
    let (fs, _) = fake(
        |s| {
            handshake(s);
            // Never answer, but keep the connection open.
            while request(s).is_some() {}
        },
        Duration::from_millis(100),
    )
    .unwrap();
    assert!(fs.is_alive());
    let err = fs.metadata(Path::new("/x")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    assert!(!fs.is_alive());
    let started = std::time::Instant::now();
    let err = fs.metadata(Path::new("/y")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_millis(100));
}

fn handle_reply(id: u32, handle: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    put_u32(&mut b, id);
    put_bytes(&mut b, handle);
    packet(fxp::HANDLE, &b)
}

/// More than the socket or pipe holds, so that writing it blocks when the
/// server does not read.
const MORE_THAN_A_PIPE: usize = 4 * CHUNK * PIPELINE;

#[test]
fn a_server_that_stops_reading_times_out_the_send_and_the_session_stays_broken() {
    let (hang_up, hung_up) = mpsc::channel::<()>();
    let (fs, _) = fake(
        move |s| {
            handshake(s);
            let (ty, id) = request(s).unwrap();
            assert_eq!(ty, fxp::OPEN);
            s.write_all(&handle_reply(id, b"h")).unwrap();
            // Stop reading, but keep the connection open.
            let _ = hung_up.recv();
        },
        Duration::from_millis(200),
    )
    .unwrap();
    let started = Instant::now();
    let mut w = fs.open_write(Path::new("/big")).unwrap();
    let err = w.write_all(&vec![7; MORE_THAN_A_PIPE]).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    assert_eq!(err.to_string(), STALLED.en);
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(!fs.is_alive());
    // Later requests fail at once, without writing.
    let started = Instant::now();
    drop(w);
    let err = fs.metadata(Path::new("/x")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    assert!(started.elapsed() < Duration::from_millis(200));
    // The blocked write ends once the server goes away.
    drop(hang_up);
}

/// A fake `ssh` that answers the handshake and one OPEN (all written at
/// once), then never reads its input again.
fn deaf_ssh() -> Child {
    let script = concat!(
        // VERSION 3
        r"printf '\000\000\000\005\002\000\000\000\003';",
        // NAME for request 1 (REALPATH): `/`
        r"printf '\000\000\000\027\150\000\000\000\001\000\000\000\001",
        r"\000\000\000\001/\000\000\000\001/\000\000\000\000';",
        // HANDLE `h` for request 2 (OPEN)
        r"printf '\000\000\000\012\146\000\000\000\002\000\000\000\001h';",
        "exec sleep 60",
    );
    Command::new("/bin/sh")
        .arg("-c")
        .arg(script)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

#[test]
fn an_ssh_that_stops_reading_is_killed_and_kura_gets_control_back() {
    let mut child = deaf_ssh();
    let pid = child.id() as libc::pid_t;
    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let limits = Limits {
        reply: Duration::from_millis(200),
        ..Limits::default()
    };
    let (fs, home) = SftpFs::start_with(stdout, stdin, Some(child), limits).unwrap();
    assert_eq!(home, Path::new("/"));
    let started = Instant::now();
    let mut w = fs.open_write(Path::new("/big")).unwrap();
    let err = w.write_all(&vec![7; MORE_THAN_A_PIPE]).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
    drop(w);
    assert!(!fs.is_alive());
    drop(fs);
    assert!(started.elapsed() < Duration::from_secs(5));
    // ssh was killed and waited for: its process is gone.
    // SAFETY: signal 0 only checks that the process exists.
    assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
}

#[test]
fn the_stalled_messages_are_in_the_language_of_the_screen() {
    assert_eq!(localized(STALLED.en), Some(STALLED.en));
    assert_eq!(localized("No such file"), None);
    let _ja = crate::i18n::use_lang(crate::i18n::Lang::Ja);
    assert_eq!(localized(STALLED.en), Some(STALLED.ja));
    assert_eq!(localized(CANCELLED.en), Some(CANCELLED.ja));
    let msg = crate::app::fs_error_message(&stalled(), Path::new("/a/big.iso"));
    assert_eq!(msg, format!("{}: big.iso", STALLED.ja));
    let msg = crate::ssh::failure_message("web", &[], &stalled());
    assert_eq!(msg, format!("web に接続できない: {}", STALLED.ja));
}

#[test]
fn attributes_without_permissions_are_files() {
    let a = Attrs {
        size: Some(3),
        permissions: None,
        mtime: Some(10),
    };
    let m = a.metadata();
    assert_eq!((m.kind, m.len, m.mode), (FileKind::File, 3, None));
    assert_eq!(m.modified, Some(UNIX_EPOCH + Duration::from_secs(10)));
}

/// Keeps the progress texts; stops at the `stop_at`-th report.
struct Seen {
    texts: Vec<String>,
    stop_at: usize,
}

impl crate::progress::Progress for Seen {
    fn update(&mut self, s: &crate::progress::Status) -> bool {
        self.texts.push(crate::progress::text(s));
        self.texts.len() < self.stop_at
    }
}

#[test]
fn rmdir_removes_one_empty_folder() {
    let (fs, _) = fake(
        |s| {
            handshake(s);
            let (ty, id) = request(s).unwrap();
            assert_eq!(ty, fxp::RMDIR);
            s.write_all(&status_reply(id, status::OK, "")).unwrap();
            let (ty, id) = request(s).unwrap();
            assert_eq!(ty, fxp::RMDIR);
            s.write_all(&status_reply(
                id,
                4, /* FAILURE */
                "Directory not empty",
            ))
            .unwrap();
            let _ = request(s);
        },
        REPLY_TIMEOUT,
    )
    .unwrap();
    fs.remove_dir(Path::new("/home/u/empty")).unwrap();
    let err = fs.remove_dir(Path::new("/home/u/full")).unwrap_err();
    assert_eq!(err.to_string(), "Directory not empty");
}

#[test]
fn real_server_deletes_entry_by_entry_with_progress_and_keeps_link_targets() {
    use crate::fs_utils::{RemoveStop, Remover};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("keep/inner")).unwrap();
    std::fs::write(root.join("keep/inner/k"), "k").unwrap();
    std::fs::create_dir_all(root.join("d/e")).unwrap();
    std::fs::write(root.join("d/a"), "a").unwrap();
    std::fs::write(root.join("d/e/b"), "b").unwrap();
    std::os::unix::fs::symlink(root.join("keep"), root.join("d/link")).unwrap();
    let Some((fs, _)) = real_server(&root) else {
        return;
    };

    let mut seen = Seen {
        texts: Vec::new(),
        stop_at: usize::MAX,
    };
    let mut r = Remover::new(&fs, &mut seen);
    let d = r.count(&root.join("d")).unwrap();
    // d, a, e, e/b and the link (not what is in `keep`).
    assert_eq!(r.total, 5);
    r.remove(&d).unwrap();
    assert!(!root.join("d").exists());
    assert_eq!(
        std::fs::read_to_string(root.join("keep/inner/k")).unwrap(),
        "k"
    );
    assert_eq!(
        seen.texts.last().map(String::as_str),
        Some("Deleting 5/5 d  Esc: cancel")
    );

    // Cancelled after the first removal: that one is gone, the rest stays.
    std::fs::create_dir_all(root.join("x/y")).unwrap();
    std::fs::write(root.join("x/y/1"), "1").unwrap();
    std::fs::write(root.join("x/y/2"), "2").unwrap();
    // Four reports counting (x, y, 1, 2), the first removal, then stop.
    let mut seen = Seen {
        texts: Vec::new(),
        stop_at: 6,
    };
    let mut r = Remover::new(&fs, &mut seen);
    let x = r.count(&root.join("x")).unwrap();
    assert!(matches!(r.remove(&x), Err(RemoveStop::Cancelled)));
    assert_eq!(r.removed, 1);
    let left = std::fs::read_dir(root.join("x/y")).unwrap().count();
    assert_eq!(left, 1);
    assert!(root.join("x/y").exists());
}

#[test]
fn a_wait_gives_up_once_the_task_is_cancelled_and_not_before() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    let (_tx, rx) = mpsc::channel::<()>();
    // Two slices (WAIT_SLICE): the cancel is looked at in between.
    let never = Some(Duration::from_millis(150));
    // No task on this thread (e.g. the preview's): only the limit ends it.
    assert!(matches!(
        wait_cancelling_after(&rx, never, Duration::ZERO),
        Err(Waited::TimedOut)
    ));
    // A task on this thread that is not cancelled waits on.
    let cancel = Arc::new(AtomicBool::new(false));
    let watch = crate::progress::watch_flag(Arc::clone(&cancel));
    assert!(matches!(
        wait_cancelling_after(&rx, never, Duration::ZERO),
        Err(Waited::TimedOut)
    ));
    // Cancelled (`Esc` on the event loop): given up without the terminal.
    cancel.store(true, Ordering::SeqCst);
    let started = Instant::now();
    assert!(matches!(
        wait_cancelling_after(&rx, None, Duration::ZERO),
        Err(Waited::Cancelled)
    ));
    assert!(started.elapsed() < Duration::from_secs(1));
    drop(watch);
    assert!(matches!(
        wait_cancelling_after(&rx, never, Duration::ZERO),
        Err(Waited::TimedOut)
    ));
}

#[test]
fn real_server_takes_a_copy_on_the_task_thread_and_stays_usable_after_esc() {
    use crate::app::{App, Pane};
    use crate::command::Command;
    use crate::vfs::Location;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let (src, dst) = (root.join("src"), root.join("dst"));
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dst).unwrap();
    // Several chunks, so that the copy reports after its first one.
    std::fs::write(src.join("big"), vec![7u8; 3 << 20]).unwrap();
    std::fs::write(dst.join("there"), "t").unwrap();
    let Some((sftp, _)) = real_server(&root) else {
        return;
    };
    let gate = root.join("go");
    let picker = ratatui_image::picker::Picker::halfblocks();
    let mut app = App::with_panes(picker, src.clone(), src.clone(), root.clone()).unwrap();
    let gated: Arc<dyn Fs> = Arc::new(crate::task::gate::Gated {
        open: gate.clone(),
        busy: None,
    });
    app.left = Pane::with_fs(gated, Location::Local(src.clone())).unwrap();
    let web = Location::Remote {
        host: "web".into(),
        path: dst.clone(),
    };
    app.right = Pane::with_fs(Arc::new(sftp), web).unwrap();
    app.background.tasks.threaded = true;
    let _ = app.apply(Command::CopyToOther);
    // Held before reading `big`: the host is the copy's meanwhile.
    assert!(app.background.tasks.uses_host("web"));
    let (responder, answer) = crate::ipc::Responder::channel();
    app.handle_incoming(crate::ipc::Request::State, responder);
    let state = answer.try_recv().unwrap().unwrap();
    assert_eq!(state["state"]["tasks"][0]["state"], "running");
    let _ = app.apply(Command::CancelTask);
    std::fs::write(&gate, "").unwrap();
    let start = Instant::now();
    while app.background.tasks.active() {
        assert!(start.elapsed() < Duration::from_secs(10), "still copying");
        app.collect_tasks();
        std::thread::sleep(Duration::from_millis(5));
    }
    let text = app.message.as_ref().map(|m| m.text.clone()).unwrap();
    assert_eq!(text, "Copy cancelled (copied 0)");
    // The half-written file is gone; the session still lists the host.
    assert!(!dst.join("big").exists());
    let names: Vec<String> = app
        .right
        .items
        .iter()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["there"]);
    assert!(app.right.refresh().is_ok());
}

#[test]
fn off_a_task_thread_a_connection_in_use_is_busy_instead_of_waited_for() {
    let limits = short_busy();
    let (fs, _) = fake_with(
        |s| {
            handshake(s);
            // Never answer: the task's request holds the connection.
            while request(s).is_some() {}
        },
        limits,
    )
    .unwrap();
    let task_fs = fs.clone();
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let task = std::thread::spawn(move || {
        let _flag = crate::progress::watch_flag(flag);
        task_fs.metadata(Path::new("/x"))
    });
    let start = Instant::now();
    while fs.inner.session.try_lock().is_ok() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "the task never asked"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    // The event loop: refused after `busy_after`, not after the task's
    // time-out.
    let start = Instant::now();
    let err = fs.read_dir_all(Path::new("/y")).unwrap_err();
    assert!(start.elapsed() >= limits.busy_after);
    assert!(start.elapsed() < limits.busy_after + Duration::from_secs(5));
    assert_eq!(err.to_string(), BUSY.en);
    // Busy is not "no such entry".
    assert!(is_busy(
        &fs.try_exists_no_follow(Path::new("/y")).unwrap_err()
    ));
    assert!(is_busy(
        &fs.rename(Path::new("/a"), Path::new("/b")).unwrap_err()
    ));
    assert_eq!(localized(&err.to_string()), Some(BUSY.get()));
    assert!(fs.is_alive(), "in use is not gone");
    // The task waited all along, until it is cancelled (`Esc`).
    assert!(!task.is_finished());
    cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(task.join().unwrap().is_err());
}

#[test]
fn off_a_task_thread_a_connection_in_use_by_another_is_waited_for() {
    let (fs, _) = fake(handshake, REPLY_TIMEOUT).unwrap();
    // The preview's thread, say, in a slow request.
    let holder = fs.clone();
    let (held_tx, held) = mpsc::channel();
    let t = std::thread::spawn(move || {
        let _s = holder.inner.lock().unwrap();
        held_tx.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(400));
    });
    held.recv().unwrap();
    let start = Instant::now();
    assert!(fs.inner.lock().is_ok(), "not busy: no task holds it");
    assert!(start.elapsed() >= Duration::from_millis(300));
    t.join().unwrap();
}

/// A progress that never cancels.
struct Going;

impl crate::progress::Progress for Going {
    fn update(&mut self, _: &crate::progress::Status) -> bool {
        true
    }
}

#[test]
fn a_folder_is_copied_to_a_host_without_looking_up_each_file() {
    let (log_tx, log) = mpsc::channel();
    let (fs, _) = fake(
        move |s| {
            handshake(s);
            let seen = log_tx;
            while let Some(p) = read_packet(s).ok().flatten() {
                let mut c = Cursor { buf: &p };
                let (ty, id) = (c.u8().unwrap(), c.u32().unwrap());
                let reply = match ty {
                    fxp::LSTAT | fxp::STAT => status_reply(id, status::NO_SUCH_FILE, "no"),
                    fxp::OPEN => {
                        let path = c.string().unwrap().to_vec();
                        let flags = c.u32().unwrap();
                        let _ = seen.send((ty, String::from_utf8(path).unwrap(), flags));
                        s.write_all(&handle_reply(id, b"h")).unwrap();
                        continue;
                    }
                    _ => status_reply(id, status::OK, ""),
                };
                let path = match ty {
                    fxp::WRITE | fxp::CLOSE => String::new(),
                    _ => String::from_utf8(c.string().unwrap_or_default().to_vec()).unwrap(),
                };
                let _ = seen.send((ty, path, 0));
                s.write_all(&reply).unwrap();
            }
        },
        REPLY_TIMEOUT,
    )
    .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("d");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("f"), "hi").unwrap();
    let mut going = Going;
    let mut copier = crate::fs_utils::Copier {
        progress: Some(&mut going),
        ..crate::fs_utils::Copier::new(&crate::vfs::LocalFs, &fs, false, false)
    };
    let steps = vec![crate::paste::Step::Copy {
        src: src.clone(),
        dst: PathBuf::from("/r/d"),
    }];
    let report = crate::paste::execute(&mut copier, steps, Vec::new(), false);
    assert_eq!(report.pasted, 1, "{:?}", report.failures);
    let seen: Vec<_> = log.try_iter().collect();
    let types: Vec<u8> = seen.iter().map(|(t, _, _)| *t).collect();
    // Is `/r/d` free; make it; the file under a part name, made only if
    // new (EXCL); renamed into place without looking first.
    assert_eq!(
        types,
        [
            fxp::LSTAT,
            fxp::MKDIR,
            fxp::OPEN,
            fxp::WRITE,
            fxp::CLOSE,
            fxp::SETSTAT,
            fxp::RENAME
        ],
        "{seen:?}"
    );
    let (_, part, flags) = &seen[2];
    assert!(part.starts_with("/r/d/.f.kura-part-"), "{part}");
    assert_eq!(flags & open::EXCL, open::EXCL);
}

#[test]
fn a_copy_cut_off_by_the_connection_names_the_part_file_it_left() {
    let (fs, _) = fake(
        |s| {
            handshake(s);
            while let Some(p) = read_packet(s).ok().flatten() {
                let mut c = Cursor { buf: &p };
                let (ty, id) = (c.u8().unwrap(), c.u32().unwrap());
                match ty {
                    fxp::LSTAT => s.write_all(&status_reply(id, status::NO_SUCH_FILE, "no")),
                    fxp::OPEN => s.write_all(&handle_reply(id, b"h")),
                    // The connection goes in the middle of the file.
                    fxp::WRITE => return,
                    _ => s.write_all(&status_reply(id, status::OK, "")),
                }
                .unwrap();
            }
        },
        REPLY_TIMEOUT,
    )
    .unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("f");
    std::fs::write(&src, "hi").unwrap();
    let mut going = Going;
    let mut copier = crate::fs_utils::Copier {
        progress: Some(&mut going),
        ..crate::fs_utils::Copier::new(&crate::vfs::LocalFs, &fs, false, false)
    };
    let steps = vec![crate::paste::Step::Copy {
        src,
        dst: PathBuf::from("/r/f"),
    }];
    let mut report = crate::paste::execute(&mut copier, steps, Vec::new(), false);
    report.left_host = Some("web".into());
    assert_eq!(report.left.len(), 1);
    assert!(report.left[0]
        .to_string_lossy()
        .starts_with("/r/.f.kura-part-"));
    let transfer = crate::paste::Transfer::Copy {
        to: "web:/r".into(),
    };
    let (ok, text) = report.message_for(&transfer);
    assert!(!ok);
    assert!(
        text.contains("; left unfinished: web:/r/.f.kura-part-"),
        "{text}"
    );
}

#[test]
fn a_task_closing_a_file_on_a_stuck_host_does_not_hold_others_up() {
    let limits = short_busy();
    let (fs, _) = fake_with(
        |s| {
            handshake(s);
            while request(s).is_some() {}
        },
        limits,
    )
    .unwrap();
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (flag, task_fs) = (Arc::clone(&cancel), fs.clone());
    let task = std::thread::spawn(move || {
        let _flag = crate::progress::watch_flag(flag);
        // What dropping a writer does at the end of each file.
        task_fs.close_soon(b"h".to_vec());
    });
    let start = Instant::now();
    while !fs.inner.task_holds() {
        assert!(start.elapsed() < Duration::from_secs(5), "never closed");
        std::thread::sleep(Duration::from_millis(1));
    }
    let start = Instant::now();
    assert!(fs.is_alive());
    assert!(
        start.elapsed() < Duration::from_millis(100),
        "is_alive waits not"
    );
    assert!(is_busy(&fs.inner.lock().err().unwrap()));
    assert!(start.elapsed() < limits.busy_after + Duration::from_secs(5));
    // Off a task (the preview's reader dropped): not held up either.
    let start = Instant::now();
    fs.close_soon(b"g".to_vec());
    assert!(start.elapsed() < limits.busy_after + Duration::from_secs(5));
    cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    task.join().unwrap();
}

/// A fake server whose files are endless `a`s, counting the READs.
fn endless(reads: Arc<std::sync::atomic::AtomicUsize>) -> SftpFs {
    let (fs, _) = fake(
        move |s| {
            handshake(s);
            while let Some((ty, id)) = request(s) {
                let reply = match ty {
                    fxp::OPEN => handle_reply(id, b"h"),
                    fxp::READ => {
                        reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let mut b = Vec::new();
                        put_u32(&mut b, id);
                        put_bytes(&mut b, &vec![b'a'; CHUNK]);
                        packet(fxp::DATA, &b)
                    }
                    _ => status_reply(id, status::OK, ""),
                };
                if s.write_all(&reply).is_err() {
                    return;
                }
            }
        },
        REPLY_TIMEOUT,
    )
    .unwrap();
    fs
}

#[test]
fn a_reader_by_steps_asks_for_no_more_than_a_step_at_a_time() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let reads = Arc::new(AtomicUsize::new(0));
    let fs = endless(Arc::clone(&reads));
    let mut r = fs.open_read_by(Path::new("/f"), 2 * CHUNK).unwrap();
    let mut buf = vec![0; 2 * CHUNK];
    r.read_exact(&mut buf).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    r.read_exact(&mut buf[..1]).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 4);
    drop(r);

    // `open_read` keeps the whole pipeline.
    let reads = Arc::new(AtomicUsize::new(0));
    let fs = endless(Arc::clone(&reads));
    let mut r = fs.open_read(Path::new("/f")).unwrap();
    r.read_exact(&mut buf[..1]).unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), PIPELINE);
}

/// VERSION with `statvfs@openssh.com`, then `/home/u` for `.`.
fn handshake_with_statvfs(s: &mut UnixStream) {
    request(s).unwrap();
    let mut b = Vec::new();
    put_u32(&mut b, 3);
    put_bytes(&mut b, b"posix-rename@openssh.com");
    put_bytes(&mut b, b"1");
    put_bytes(&mut b, STATVFS.as_bytes());
    put_bytes(&mut b, b"2");
    s.write_all(&packet(fxp::VERSION, &b)).unwrap();
    let (ty, id) = request(s).unwrap();
    assert_eq!(ty, fxp::REALPATH);
    s.write_all(&name_reply(id, b"/home/u")).unwrap();
}

#[test]
fn a_server_without_statvfs_is_not_asked_for_the_free_space() {
    let (fs, _) = fake(
        |s| {
            handshake(s);
            // Anything asked now would get no answer and time out.
            let _ = request(s);
        },
        Duration::from_millis(500),
    )
    .unwrap();
    assert_eq!(fs.free_space(Path::new("/home/u")).unwrap(), None);
}

#[test]
fn the_free_space_is_the_available_blocks_of_statvfs() {
    let (fs, _) = fake(
        |s| {
            handshake_with_statvfs(s);
            let p = read_packet(s).unwrap().unwrap();
            let mut c = Cursor { buf: &p };
            assert_eq!(c.u8().unwrap(), fxp::EXTENDED);
            let id = c.u32().unwrap();
            assert_eq!(c.string().unwrap(), STATVFS.as_bytes());
            assert_eq!(c.string().unwrap(), b"/home/u");
            let mut b = Vec::new();
            put_u32(&mut b, id);
            // bsize, frsize, blocks, bfree, bavail, files, ffree, favail,
            // fsid, flag, namemax
            for v in [4096, 512, 1000, 900, 800, 10, 9, 8, 1, 0, 255] {
                put_u64(&mut b, v);
            }
            s.write_all(&packet(fxp::EXTENDED_REPLY, &b)).unwrap();
        },
        REPLY_TIMEOUT,
    )
    .unwrap();
    assert_eq!(
        fs.free_space(Path::new("/home/u")).unwrap(),
        Some(800 * 512)
    );
}

#[test]
fn real_server_tells_the_free_space_and_folders_add_up() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("d/e")).unwrap();
    std::fs::write(tmp.path().join("d/a"), [0; 10]).unwrap();
    std::fs::write(tmp.path().join("d/e/b"), [0; 20]).unwrap();
    std::os::unix::fs::symlink(tmp.path(), tmp.path().join("d/loop")).unwrap();
    let Some((fs, _)) = real_server(tmp.path()) else {
        return;
    };
    let free = fs.free_space(tmp.path()).unwrap();
    assert!(free.is_some_and(|b| b > 0), "{free:?}");
    let counter = crate::dir_size::Counter::default();
    let walked = crate::dir_size::walk(
        &crate::dir_size::OnFs(&fs),
        &tmp.path().join("d"),
        &|| false,
        &counter,
    );
    let crate::dir_size::Walked::Done(total) = walked else {
        panic!("{walked:?}");
    };
    // The link to the folder holding it is not followed.
    let link = std::fs::symlink_metadata(tmp.path().join("d/loop"))
        .unwrap()
        .len();
    assert_eq!(total.bytes, 30 + link);
    assert_eq!((total.files, total.dirs), (3, 1));
}

#[test]
fn statvfs_without_a_fragment_size_uses_the_block_size() {
    let mut b = Vec::new();
    for v in [4096, 0, 1000, 900, 800, 10, 9, 8, 1, 0, 255] {
        put_u64(&mut b, v);
    }
    assert_eq!(statvfs_free(&b).unwrap(), 800 * 4096);
}

/// A NAME reply with `n` files `f0`.. of 10 bytes each.
fn files_reply(id: u32, start: usize, n: usize) -> Vec<u8> {
    let mut b = Vec::new();
    put_u32(&mut b, id);
    put_u32(&mut b, n as u32);
    for k in start..start + n {
        let name = format!("f{k}");
        put_bytes(&mut b, name.as_bytes());
        put_bytes(&mut b, name.as_bytes());
        put_u32(&mut b, attr::SIZE | attr::PERMISSIONS);
        put_u64(&mut b, 10);
        put_u32(&mut b, 0o100_644);
    }
    packet(fxp::NAME, &b)
}

fn dir_attrs_reply(id: u32) -> Vec<u8> {
    let mut b = Vec::new();
    put_u32(&mut b, id);
    put_u32(&mut b, attr::PERMISSIONS);
    put_u32(&mut b, 0o040_755);
    packet(fxp::ATTRS, &b)
}

/// While a folder on a slow host is added up, the event loop's requests
/// get the connection between two batches of the listing, not after it.
#[test]
fn adding_up_a_folder_on_a_slow_host_lets_other_requests_in() {
    const BATCHES: usize = 40;
    const PER: usize = 50;
    let (fs, _) = fake(
        |s| {
            handshake(s);
            let mut sent = 0;
            while let Some(p) = read_packet(s).ok().flatten() {
                let mut c = Cursor { buf: &p };
                let (ty, id) = (c.u8().unwrap(), c.u32().unwrap());
                let reply = match ty {
                    fxp::OPENDIR => handle_reply(id, b"d"),
                    fxp::READDIR if sent < BATCHES => {
                        std::thread::sleep(Duration::from_millis(20));
                        sent += 1;
                        files_reply(id, (sent - 1) * PER, PER)
                    }
                    fxp::READDIR => status_reply(id, status::EOF, "eof"),
                    fxp::CLOSE => status_reply(id, status::OK, ""),
                    fxp::STAT | fxp::LSTAT => dir_attrs_reply(id),
                    _ => status_reply(id, status::OP_UNSUPPORTED, "no"),
                };
                if s.write_all(&reply).is_err() {
                    return;
                }
            }
        },
        REPLY_TIMEOUT,
    )
    .unwrap();
    let walker = fs.clone();
    let counter = Arc::new(crate::dir_size::Counter::default());
    let seen = Arc::clone(&counter);
    let walk = std::thread::spawn(move || {
        crate::dir_size::walk(
            &crate::dir_size::OnFs(&walker),
            Path::new("/d"),
            &|| false,
            &seen,
        )
    });
    // The listing is under way (a few batches in).
    std::thread::sleep(Duration::from_millis(60));
    let mut slowest = Duration::ZERO;
    for _ in 0..5 {
        let start = Instant::now();
        fs.metadata(Path::new("/x")).unwrap();
        slowest = slowest.max(start.elapsed());
        std::thread::sleep(Duration::from_millis(30));
    }
    // The whole listing takes 40 × 20 ms; a request waits for one batch.
    assert!(slowest < Duration::from_millis(300), "{slowest:?}");
    let crate::dir_size::Walked::Done(total) = walk.join().unwrap() else {
        panic!("not done");
    };
    assert_eq!(total.files, (BATCHES * PER) as u64);
    assert_eq!(total.bytes, (BATCHES * PER * 10) as u64);
}

/// A server listing `/d` as `batches` READDIR answers of 50 files, each
/// `delay` late; `None`: READDIR is never answered.
fn dir_server(delay: Option<Duration>, batches: usize) -> impl FnOnce(&mut UnixStream) + Send {
    move |s| {
        handshake(s);
        let mut sent = 0;
        while let Some(p) = read_packet(s).ok().flatten() {
            let mut c = Cursor { buf: &p };
            let (ty, id) = (c.u8().unwrap(), c.u32().unwrap());
            let reply = match ty {
                fxp::OPENDIR => handle_reply(id, b"d"),
                fxp::READDIR => match delay {
                    None => continue,
                    Some(_) if sent >= batches => status_reply(id, status::EOF, "eof"),
                    Some(delay) => {
                        std::thread::sleep(delay);
                        sent += 1;
                        files_reply(id, (sent - 1) * 50, 50)
                    }
                },
                fxp::CLOSE => status_reply(id, status::OK, ""),
                fxp::STAT | fxp::LSTAT => dir_attrs_reply(id),
                _ => status_reply(id, status::OP_UNSUPPORTED, "no"),
            };
            if s.write_all(&reply).is_err() {
                return;
            }
        }
    }
}

fn walk_in_background(fs: &SftpFs) -> std::thread::JoinHandle<crate::dir_size::Walked> {
    let fs = fs.clone();
    std::thread::spawn(move || {
        crate::dir_size::walk(
            &crate::dir_size::OnFs(&fs),
            Path::new("/d"),
            &|| false,
            &crate::dir_size::Counter::default(),
        )
    })
}

/// Longest a step of a test driven by hand waits before the test is
/// given up as hung. No property is judged by it.
const HUNG: Duration = Duration::from_secs(120);

/// [`dir_server`] answering a READDIR and a STAT only when told to: each
/// one is reported (its type, in the order they arrive) and its answer
/// held until a `()` comes; once the sender is dropped, answered at once.
fn stepped_dir_server(
    batches: usize,
    seen: std::sync::mpsc::Sender<u8>,
    go: std::sync::mpsc::Receiver<()>,
) -> impl FnOnce(&mut UnixStream) + Send {
    move |s| {
        handshake(s);
        let mut sent = 0;
        while let Some(p) = read_packet(s).ok().flatten() {
            let mut c = Cursor { buf: &p };
            let (ty, id) = (c.u8().unwrap(), c.u32().unwrap());
            if matches!(ty, fxp::READDIR | fxp::STAT | fxp::LSTAT) {
                let _ = seen.send(ty);
                let _ = go.recv();
            }
            let reply = match ty {
                fxp::OPENDIR => handle_reply(id, b"d"),
                fxp::READDIR if sent >= batches => status_reply(id, status::EOF, "eof"),
                fxp::READDIR => {
                    sent += 1;
                    files_reply(id, (sent - 1) * 50, 50)
                }
                fxp::CLOSE => status_reply(id, status::OK, ""),
                fxp::STAT | fxp::LSTAT => dir_attrs_reply(id),
                _ => status_reply(id, status::OP_UNSUPPORTED, "no"),
            };
            if s.write_all(&reply).is_err() {
                return;
            }
        }
    }
}

/// Wait for `cond`, which the code under test is bound to reach.
fn wait_until(what: &str, cond: impl Fn() -> bool) {
    let start = Instant::now();
    while !cond() {
        assert!(start.elapsed() < HUNG, "hung waiting for {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Requests one after another (the event loop drawing a preview, ...) do
/// not starve the walk, and the walk does not starve them: the two take
/// turns. Judged by the order the server gets their requests in, with
/// each answer held until the other side is waiting; no clock.
#[test]
fn a_walk_and_requests_one_after_another_take_turns() {
    const BATCHES: usize = 40;
    let (seen_tx, seen) = std::sync::mpsc::channel();
    let (go, go_rx) = std::sync::mpsc::channel();
    // Nothing gives up on a slow machine: every wait outlasts the test.
    let patient = Limits {
        reply: HUNG,
        busy_after: HUNG,
        walk_turn: HUNG,
        ..Limits::default()
    };
    let (fs, _) = fake_with(stepped_dir_server(BATCHES, seen_tx, go_rx), patient).unwrap();
    let next = || seen.recv_timeout(HUNG).expect("hung: no request came");

    let walk = walk_in_background(&fs);
    // Alone at first: what the walk asks about `/d` before listing it.
    while next() != fxp::READDIR {
        go.send(()).unwrap();
    }
    let done = Arc::new(AtomicBool::new(false));
    let requests = {
        let (fs, done) = (fs.clone(), Arc::clone(&done));
        std::thread::spawn(move || {
            let mut n = 0;
            while !done.load(Ordering::SeqCst) {
                fs.metadata(Path::new("/x")).unwrap();
                n += 1;
            }
            n
        })
    };
    for batch in 0..BATCHES {
        // The walk's READDIR is with the server; a request waits for the
        // connection. Once answered, the walk lets the request in first.
        wait_until("a request to wait", || {
            fs.inner.waiting.load(Ordering::SeqCst) > 0
        });
        go.send(()).unwrap();
        assert_eq!(
            next(),
            fxp::STAT,
            "batch {batch}: the walk went on past a waiting request"
        );
        // The request is with the server; the walk waits for its turn.
        // Once answered, the next request lets the walk go first.
        wait_until("the walk to wait", || {
            fs.inner.walk_turn.load(Ordering::SeqCst)
        });
        go.send(()).unwrap();
        assert_eq!(
            next(),
            fxp::READDIR,
            "batch {batch}: requests went on past the waiting walk"
        );
    }
    // The READDIR answered with EOF: from here everything is answered.
    drop(go);
    let crate::dir_size::Walked::Done(total) = walk.join().unwrap() else {
        panic!("not done");
    };
    assert_eq!(total.files, (BATCHES * 50) as u64);
    done.store(true, Ordering::SeqCst);
    assert!(requests.join().unwrap() >= BATCHES);
}

/// A walk waiting for a host that stopped answering does not hold up the
/// event loop for the whole reply timeout: its requests are refused soon.
#[test]
fn a_walk_stuck_on_a_silent_host_makes_requests_busy_soon() {
    let (fs, _) = fake_with(dir_server(None, 0), short_busy()).unwrap();
    let _walk = walk_in_background(&fs);
    std::thread::sleep(Duration::from_millis(100));
    let start = Instant::now();
    let err = fs.metadata(Path::new("/x")).unwrap_err();
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(err.to_string(), BUSY_COUNTING.en);
    assert!(!is_busy(&err), "not a copy");
    assert_eq!(localized(&err.to_string()), Some(BUSY_COUNTING.get()));
}
