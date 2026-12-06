//! Claude Code's IDE connection (#25, experimental): with
//! `[agent] claude_ide = true`, kura is an "IDE" that Claude Code can
//! connect to with `/ide`, and `Y` sends the marked entries (or the cursor
//! entry) to it as `@` mentions.
//!
//! The protocol is not documented by Anthropic. What is done here follows
//! the implementations that measured it against Claude Code:
//! claudecode.nvim (`PROTOCOL.md`, `lua/claudecode/lockfile.lua`,
//! `server/handshake.lua`) and yazi-claude-ide (`dev/docs/contract.md`,
//! `dev/docs/baseline.md`):
//!
//! - A WebSocket server on 127.0.0.1 (a port the OS picks) and the lock
//!   file `<config>/ide/<port>.lock`, `<config>` being `CLAUDE_CONFIG_DIR`
//!   or `~/.claude`: `{pid, workspaceFolders, ideName, transport: "ws",
//!   authToken}`, the token 128 random bits in hex. The folder is made
//!   0700 when missing, the file is 0600.
//! - The upgrade must carry the token in `x-claude-code-ide-authorization`
//!   (else 401), and the `Sec-WebSocket-Protocol` asked for (`mcp`) is
//!   echoed: Claude Code drops a connection whose answer lacks it.
//! - JSON-RPC (MCP) over the socket: `initialize`, `tools/list` (no tools),
//!   and the answers Claude Code expects from tools it calls without their
//!   being listed (`closeAllDiffTabs`, `close_tab`, `getDiagnostics`).
//!   Anything else, `openDiff` first, is "method not found": an answer to
//!   `openDiff` would be read as the user accepting or rejecting an edit.
//! - `at_mentioned` with only `filePath`: `lineStart` / `lineEnd` (even 0)
//!   would make it a line anchor (`@a.rs#L1`).
//! - No `selection_changed`: moving the cursor puts nothing in Claude's
//!   context; only `Y` does, after the AI guard.
//!
//! Nothing here can stop kura: the server runs on threads of its own,
//! each in `catch_unwind`; a failure is said once in the status line and
//! the feature stops. Connections, the messages kept for one and their
//! size are limited. The lock file goes when kura ends (also on SIGHUP,
//! SIGTERM and a panic, through [`crate::cleanup`]); lock files of kuras
//! that are gone are removed at startup, those of other IDEs never.

use std::ffi::OsString;
use std::io::{self, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::Message;

use crate::app::App;
use crate::i18n::{tf, tt, Tr};
use crate::mode::Mode;

/// `ideName` of the lock file: what `/ide` lists, and how kura tells its
/// own lock files from those of other IDEs.
pub const IDE_NAME: &str = "kura";
/// The header carrying the token.
const AUTH_HEADER: &str = "x-claude-code-ide-authorization";
/// Claude Codes connected at once (and upgrades waiting).
const MAX_CONNECTIONS: usize = 4;
/// The largest message or frame read from a connection.
const MAX_MESSAGE: usize = 1 << 20;
/// The most entries one `Y` sends; more are refused, not sent in part.
pub const MAX_MENTIONS: usize = 100;
/// Messages waiting to be written to one connection; more are dropped.
/// Room for one `Y` of [`MAX_MENTIONS`] and the next.
const QUEUE: usize = 2 * MAX_MENTIONS + 16;
/// How long an upgrade may take.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a connection's thread waits for a message before it writes
/// what the UI queued.
const POLL: Duration = Duration::from_millis(50);
/// How long writing to a connection may take before it is dropped.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
/// Lock files looked at for leftovers, and the largest one read.
const MAX_LOCK_FILES: usize = 256;
const MAX_LOCK_SIZE: u64 = 64 * 1024;

/// Status line text: `Y` was pressed in an ssh or archive pane.
pub const LOCAL_ONLY: Tr = Tr::new(
    "Only local files can be sent to Claude Code",
    "Claude Code に送れるのは手元のファイルだけ",
);

/// The folder of the lock files: `CLAUDE_CONFIG_DIR/ide` when set (not
/// empty), else `$HOME/.claude/ide`.
pub fn lock_dir(config_dir: Option<OsString>, home: Option<OsString>) -> Option<PathBuf> {
    if let Some(dir) = config_dir.filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir).join("ide"));
    }
    home.filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".claude").join("ide"))
}

/// 128 bits from the OS, as 32 lowercase hex digits.
fn new_token() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    Ok(bytes
        .iter()
        .flat_map(|b| [HEX[usize::from(b >> 4)], HEX[usize::from(b & 15)]])
        .map(char::from)
        .collect())
}

/// Whether `a` and `b` are the same, in a time that does not tell where
/// they differ.
fn same_secret(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// What the lock file says.
pub fn lock_json(pid: u32, folders: &[PathBuf], token: &str) -> Value {
    let folders: Vec<String> = folders
        .iter()
        .filter_map(|f| f.to_str().map(str::to_string))
        .collect();
    json!({
        "pid": pid,
        "workspaceFolders": folders,
        "ideName": IDE_NAME,
        "transport": "ws",
        "authToken": token,
    })
}

/// The `at_mentioned` notification for `path`: the whole file or folder,
/// so no line range.
pub fn mention_json(path: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "at_mentioned",
        "params": { "filePath": path },
    })
}

/// The start folder and the local folders of both panes, once each.
fn local_folders(app: &App) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = Vec::new();
    let panes = [&app.left, &app.right].map(|p| p.location.local_path().map(Path::to_path_buf));
    for dir in std::iter::once(Some(app.launch_dir.clone()))
        .chain(panes)
        .flatten()
    {
        if !folders.contains(&dir) {
            folders.push(dir);
        }
    }
    folders
}

/// The folders put in the lock file, which `/ide` matches against the
/// folder Claude Code runs in: [`local_folders`] without those denied to
/// AI.
pub fn workspace_folders(app: &App) -> Vec<PathBuf> {
    let mut folders = local_folders(app);
    folders.retain(|d| app.guard.denied(d).is_none());
    folders
}

/// Write the lock file `path` (0600), through a new file renamed over it.
fn write_lock(path: &Path, content: &Value) -> io::Result<()> {
    let tmp = path.with_extension(format!("lock.tmp.{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(&tmp).and_then(|mut f| {
        f.write_all(content.to_string().as_bytes())?;
        f.sync_all()
    });
    let renamed = written.and_then(|()| std::fs::rename(&tmp, path));
    if renamed.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    renamed
}

/// Make the lock folder (0700) when it is missing.
fn make_lock_dir(dir: &Path) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

/// Whether the process `pid` runs.
#[cfg(unix)]
fn alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 only checks that the process exists.
    let r = unsafe { libc::kill(pid, 0) };
    r == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
fn alive(_pid: u32) -> bool {
    true
}

/// Whether a lock file reading `text` was left by a kura that is gone
/// (`alive` tells whether a process runs). Lock files of other IDEs, and
/// of kuras still running, are not.
pub fn stale_kura_lock(text: &str, alive: impl Fn(u32) -> bool) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return false;
    };
    if v.get("ideName").and_then(Value::as_str) != Some(IDE_NAME) {
        return false;
    }
    match v.get("pid").and_then(Value::as_u64).map(u32::try_from) {
        Some(Ok(pid)) => pid != std::process::id() && !alive(pid),
        _ => false,
    }
}

/// Remove the lock files in `dir` that kuras that are gone left behind.
fn remove_stale_locks(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten().take(MAX_LOCK_FILES) {
        let path = entry.path();
        let is_lock = path.extension().is_some_and(|e| e == "lock");
        let small_file = entry
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= MAX_LOCK_SIZE);
        if !is_lock || !small_file {
            continue;
        }
        if std::fs::read_to_string(&path).is_ok_and(|text| stale_kura_lock(&text, alive)) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// What the server tells the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// It could not start or stopped: the feature is off from now on.
    Failed(String),
    /// A Claude Code connected (finished `initialize`).
    Connected,
    /// A connected Claude Code went away.
    Disconnected,
}

/// A connection, as the UI sees it.
struct Client {
    id: u64,
    /// Messages to write to it.
    tx: SyncSender<String>,
    /// It finished `initialize`.
    ready: bool,
}

/// What the UI and the server's threads share.
struct Shared {
    clients: Mutex<Vec<Client>>,
    /// Upgrades not finished yet.
    handshakes: Mutex<usize>,
    /// The lock file written, removed when kura ends.
    lock_path: Mutex<Option<PathBuf>>,
    /// kura is ending: write no lock file, drop the connections.
    stop: AtomicBool,
    next_id: AtomicU64,
    /// The folders in the lock file, for `getWorkspaceFolders`.
    folders: Mutex<Vec<PathBuf>>,
}

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The server, owned by [`App::claude_ide`].
pub struct Ide {
    shared: Arc<Shared>,
    events: Receiver<Event>,
    /// New workspace folders for the lock file.
    folders_tx: Sender<Vec<PathBuf>>,
    /// The folders last sent there.
    folders: Vec<PathBuf>,
    /// The [`local_folders`] they were made from: the AI guard (which
    /// looks at the disk) is asked again only when these change.
    seen: Option<Vec<PathBuf>>,
    /// It failed: off from now on.
    failed: bool,
    /// Removes the lock file on SIGHUP, SIGTERM or a panic.
    cleanup: Option<crate::cleanup::Registered>,
}

/// Why `Y` could not reach Claude Code.
#[derive(Debug, PartialEq, Eq)]
pub enum SendError {
    /// No Claude Code is connected (any more).
    NotConnected,
    /// The connections' queues are full.
    Busy,
    /// More than [`MAX_MENTIONS`] at once.
    TooMany,
}

impl Ide {
    /// Start the server in the background: listen on 127.0.0.1, write the
    /// lock file in `dir` with `folders`. What goes wrong comes as
    /// [`Event::Failed`].
    pub fn start(dir: PathBuf, folders: Vec<PathBuf>) -> Ide {
        let (event_tx, events) = mpsc::channel();
        let (folders_tx, folders_rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            clients: Mutex::new(Vec::new()),
            handshakes: Mutex::new(0),
            lock_path: Mutex::new(None),
            stop: AtomicBool::new(false),
            next_id: AtomicU64::new(0),
            folders: Mutex::new(folders.clone()),
        });
        let ide = Ide {
            shared: Arc::clone(&shared),
            events,
            folders_tx,
            folders: folders.clone(),
            seen: None,
            failed: false,
            cleanup: None,
        };
        let fail_tx = event_tx.clone();
        let spawn_fail_tx = event_tx.clone();
        let spawned = std::thread::Builder::new()
            .name("claude-ide".into())
            .spawn(move || {
                let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    serve(&dir, folders, &folders_rx, &shared, &event_tx)
                }));
                let error = match ran {
                    Ok(Ok(())) => return,
                    Ok(Err(e)) => e.to_string(),
                    Err(_) => "internal error".to_string(),
                };
                remove_lock(&shared);
                let _ = fail_tx.send(Event::Failed(error));
            });
        if let Err(e) = spawned {
            let _ = spawn_fail_tx.send(Event::Failed(e.to_string()));
        }
        ide
    }

    /// Whether a Claude Code is connected.
    pub fn connected(&self) -> bool {
        !self.failed && locked(&self.shared.clients).iter().any(|c| c.ready)
    }

    /// What happened since the last call. The lock file registered for
    /// removal is taken care of here too.
    pub fn poll(&mut self) -> Vec<Event> {
        let mut out = Vec::new();
        while let Ok(e) = self.events.try_recv() {
            if matches!(e, Event::Failed(_)) {
                if self.failed {
                    continue;
                }
                self.failed = true;
            }
            out.push(e);
        }
        if self.cleanup.is_none() {
            if let Some(path) = locked(&self.shared.lock_path).as_deref() {
                self.cleanup = Some(crate::cleanup::remove_on_kill(path));
            }
        }
        out
    }

    /// Put `folders` in the lock file when they changed.
    pub fn set_folders(&mut self, folders: Vec<PathBuf>) {
        if self.failed || folders == self.folders {
            return;
        }
        self.folders.clone_from(&folders);
        let _ = self.folders_tx.send(folders);
    }

    /// Send `paths` (absolute, UTF-8) as `@` mentions to every connected
    /// Claude Code. The number of them reached.
    pub fn mention(&self, paths: &[String]) -> Result<usize, SendError> {
        if self.failed {
            return Err(SendError::NotConnected);
        }
        if paths.len() > MAX_MENTIONS {
            return Err(SendError::TooMany);
        }
        let clients = locked(&self.shared.clients);
        let mut reached = 0;
        let mut any = false;
        for client in clients.iter().filter(|c| c.ready) {
            any = true;
            let mut sent = true;
            for p in paths {
                match client.tx.try_send(mention_json(p).to_string()) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => sent = false,
                }
            }
            if sent {
                reached += 1;
            }
        }
        match (any, reached) {
            (false, _) => Err(SendError::NotConnected),
            (true, 0) => Err(SendError::Busy),
            (true, n) => Ok(n),
        }
    }

    /// The lock file, once written.
    #[cfg(test)]
    pub fn lock_path(&self) -> Option<PathBuf> {
        locked(&self.shared.lock_path).clone()
    }
}

impl Drop for Ide {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        remove_lock(&self.shared);
    }
}

/// Remove the lock file, and write none after.
fn remove_lock(shared: &Shared) {
    shared.stop.store(true, Ordering::SeqCst);
    if let Some(path) = locked(&shared.lock_path).take() {
        let _ = std::fs::remove_file(path);
    }
}

/// The server's main thread: listen, write the lock file, accept on a
/// thread of its own, and rewrite the lock file when the folders change.
fn serve(
    dir: &Path,
    folders: Vec<PathBuf>,
    folders_rx: &Receiver<Vec<PathBuf>>,
    shared: &Arc<Shared>,
    events: &Sender<Event>,
) -> io::Result<()> {
    // std makes its sockets close-on-exec.
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    let token = new_token()?;
    make_lock_dir(dir)?;
    remove_stale_locks(dir);
    let path = dir.join(format!("{port}.lock"));
    let pid = std::process::id();
    let mut lock_path = locked(&shared.lock_path);
    if shared.stop.load(Ordering::SeqCst) {
        return Ok(());
    }
    write_lock(&path, &lock_json(pid, &folders, &token))?;
    *lock_path = Some(path.clone());
    drop(lock_path);
    let accept_shared = Arc::clone(shared);
    let accept_events = events.clone();
    let accept_token = token.clone();
    std::thread::Builder::new()
        .name("claude-ide-accept".into())
        .spawn(move || {
            let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                accept_loop(&listener, &accept_token, &accept_shared, &accept_events);
            }));
            if ran.is_err() {
                remove_lock(&accept_shared);
                let _ = accept_events.send(Event::Failed("internal error".into()));
            }
        })?;
    while let Ok(mut folders) = folders_rx.recv() {
        // Only the latest matters.
        while let Ok(newer) = folders_rx.try_recv() {
            folders = newer;
        }
        let lock_path = locked(&shared.lock_path);
        if shared.stop.load(Ordering::SeqCst) || lock_path.is_none() {
            return Ok(());
        }
        write_lock(&path, &lock_json(pid, &folders, &token))?;
        drop(lock_path);
        *locked(&shared.folders) = folders;
    }
    Ok(())
}

/// Count a new connection among the upgrades, unless
/// [`MAX_CONNECTIONS`] are there already.
fn take_slot(shared: &Shared) -> bool {
    let mut handshakes = locked(&shared.handshakes);
    if locked(&shared.clients).len().saturating_add(*handshakes) >= MAX_CONNECTIONS {
        return false;
    }
    *handshakes += 1;
    true
}

fn accept_loop(listener: &TcpListener, token: &str, shared: &Arc<Shared>, events: &Sender<Event>) {
    for stream in listener.incoming() {
        if shared.stop.load(Ordering::SeqCst) {
            return;
        }
        let Ok(stream) = stream else {
            continue;
        };
        if !take_slot(shared) {
            continue;
        }
        let conn_shared = Arc::clone(shared);
        let events = events.clone();
        let token = token.to_string();
        let spawned = std::thread::Builder::new()
            .name("claude-ide-conn".into())
            .spawn(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    connection(stream, &token, &conn_shared, &events);
                }));
            });
        if spawned.is_err() {
            let mut handshakes = locked(&shared.handshakes);
            *handshakes = handshakes.saturating_sub(1);
        }
    }
}

/// The answer to an upgrade request: 401 without the right token; the
/// subprotocol asked for echoed.
fn check_upgrade(
    token: &str,
    req: &Request,
    mut resp: Response,
) -> Result<Response, ErrorResponse> {
    let given = req
        .headers()
        .get(AUTH_HEADER)
        .map_or(&[][..], tungstenite::http::HeaderValue::as_bytes);
    if !same_secret(given, token.as_bytes()) {
        let mut refused = ErrorResponse::new(Some("unauthorized".into()));
        *refused.status_mut() = tungstenite::http::StatusCode::UNAUTHORIZED;
        return Err(refused);
    }
    if let Some(proto) = req.headers().get("sec-websocket-protocol") {
        let first = proto
            .to_str()
            .ok()
            .and_then(|p| p.split(',').next())
            .map(str::trim)
            .filter(|p| !p.is_empty());
        if let Some(value) = first.and_then(|p| tungstenite::http::HeaderValue::from_str(p).ok()) {
            resp.headers_mut().insert("sec-websocket-protocol", value);
        }
    }
    Ok(resp)
}

/// A connection's place among the [`MAX_CONNECTIONS`], given back when
/// its thread ends, also by a panic.
struct Slot<'a> {
    shared: &'a Shared,
    id: u64,
    /// Still counted among the upgrades.
    upgrading: bool,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        if self.upgrading {
            let mut handshakes = locked(&self.shared.handshakes);
            *handshakes = handshakes.saturating_sub(1);
        }
        locked(&self.shared.clients).retain(|c| c.id != self.id);
    }
}

/// One connection, from the upgrade to its end.
fn connection(stream: TcpStream, token: &str, shared: &Arc<Shared>, events: &Sender<Event>) {
    let id = shared.next_id.fetch_add(1, Ordering::SeqCst);
    let mut slot = Slot {
        shared,
        id,
        upgrading: true,
    };
    let upgraded = (|| {
        stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT)).ok()?;
        stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT)).ok()?;
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        let ws = tungstenite::accept_hdr_with_config(
            stream,
            |req: &Request, resp: Response| check_upgrade(token, req, resp),
            Some(config),
        )
        .ok()?;
        ws.get_ref().set_read_timeout(Some(POLL)).ok()?;
        ws.get_ref().set_write_timeout(Some(WRITE_TIMEOUT)).ok()?;
        Some(ws)
    })();
    let (tx, rx) = mpsc::sync_channel::<String>(QUEUE);
    {
        let mut handshakes = locked(&shared.handshakes);
        *handshakes = handshakes.saturating_sub(1);
        slot.upgrading = false;
        if upgraded.is_some() {
            locked(&shared.clients).push(Client {
                id,
                tx,
                ready: false,
            });
        }
    }
    let Some(mut ws) = upgraded else {
        return;
    };
    let mut ready = false;
    let ended = loop {
        if shared.stop.load(Ordering::SeqCst) {
            let _ = ws.close(None);
            let _ = ws.flush();
            break false;
        }
        let mut failed = false;
        while let Ok(text) = rx.try_recv() {
            if ws.send(Message::text(text)).is_err() {
                failed = true;
                break;
            }
        }
        if failed {
            break true;
        }
        match ws.read() {
            Ok(Message::Text(text)) => {
                let Ok(msg) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                let folders = locked(&shared.folders).clone();
                let reply = answer(&msg, &folders);
                if let Some(reply) = reply {
                    if ws.send(Message::text(reply.to_string())).is_err() {
                        break true;
                    }
                }
                if !ready && msg.get("method").and_then(Value::as_str) == Some("initialize") {
                    ready = true;
                    if let Some(c) = locked(&shared.clients).iter_mut().find(|c| c.id == id) {
                        c.ready = true;
                    }
                    let _ = events.send(Event::Connected);
                }
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(e))
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                // Pongs and replies queued by tungstenite go out.
                match ws.flush() {
                    Ok(()) => {}
                    Err(tungstenite::Error::Io(e))
                        if matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) => {}
                    Err(_) => break true,
                }
            }
            Err(_) => break true,
        }
    };
    drop(slot);
    if ready && ended {
        let _ = events.send(Event::Disconnected);
    }
}

/// The JSON-RPC error "method not found".
fn not_found(id: &Value, method: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": -32601, "message": format!("Method not found: {method}") },
    })
}

/// A tool's result: `text` as MCP content.
fn tool_text(id: &Value, text: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": { "content": [{ "type": "text", "text": text }] },
    })
}

/// The answer to a message from Claude Code; None for a notification (no
/// `id`) or something that is not a request.
pub fn answer(msg: &Value, folders: &[PathBuf]) -> Option<Value> {
    let id = msg.get("id")?;
    if id.is_null() {
        return None;
    }
    let method = msg.get("method").and_then(Value::as_str)?;
    let result = match method {
        "initialize" => {
            let version = msg
                .pointer("/params/protocolVersion")
                .and_then(Value::as_str)
                .filter(|v| v.len() <= 32)
                .unwrap_or("2025-03-26");
            json!({
                "protocolVersion": version,
                "capabilities": {
                    "logging": {},
                    "prompts": { "listChanged": true },
                    "tools": { "listChanged": true },
                },
                "serverInfo": { "name": IDE_NAME, "version": env!("CARGO_PKG_VERSION") },
            })
        }
        "tools/list" => json!({ "tools": [] }),
        "prompts/list" => json!({ "prompts": [] }),
        "resources/list" => json!({ "resources": [] }),
        "ping" => json!({}),
        "tools/call" => {
            let name = msg
                .pointer("/params/name")
                .and_then(Value::as_str)
                .unwrap_or("");
            return Some(match name {
                "closeAllDiffTabs" => tool_text(id, "CLOSED_0_DIFF_TABS"),
                "close_tab" => tool_text(id, "TAB_CLOSED"),
                "getDiagnostics" => tool_text(id, "[]"),
                "getWorkspaceFolders" => tool_text(id, &workspace_folders_text(folders)),
                // `openDiff` first: any answer would be taken for the user
                // accepting or rejecting the edit.
                _ => not_found(id, name),
            });
        }
        _ => return Some(not_found(id, method)),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// `getWorkspaceFolders`' answer.
fn workspace_folders_text(folders: &[PathBuf]) -> String {
    let list: Vec<Value> = folders
        .iter()
        .filter_map(|f| {
            let path = f.to_str()?;
            let name = f.file_name().map_or(path.into(), |n| n.to_string_lossy());
            Some(json!({ "name": name, "uri": format!("file://{path}"), "path": path }))
        })
        .collect();
    let root = folders.first().and_then(|f| f.to_str());
    json!({ "success": true, "folders": list, "rootPath": root }).to_string()
}

/// Where `Y` goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// To the connected Claude Code, as `@` mentions.
    Ide,
    /// As before `claude_ide` (herdr's pane, the clipboard); `waiting`:
    /// the feature is on, but no Claude Code is connected, which is said.
    Usual { waiting: bool },
}

/// Where `Y` goes: `enabled` is `[agent] claude_ide` (and the server
/// running), `connected` whether a Claude Code is connected.
pub fn route(enabled: bool, connected: bool) -> Route {
    match (enabled, connected) {
        (true, true) => Route::Ide,
        (true, false) => Route::Usual { waiting: true },
        (false, _) => Route::Usual { waiting: false },
    }
}

/// Status line text added when `Y` went the usual way while waiting.
pub const NOT_CONNECTED: Tr = Tr::new("Claude Code not connected", "Claude Code は未接続");

/// `Y` while Claude Code is connected: mention `paths`, if all are local,
/// exist and are not denied to AI.
pub fn send_paths(app: &mut App, paths: &[PathBuf]) {
    if paths.is_empty() {
        return;
    }
    // The agent changes list holds local files; a pane may be on ssh or in
    // an archive.
    if matches!(app.mode, Mode::Filer) && app.current_pane().location.local_path().is_none() {
        app.notify_error(LOCAL_ONLY);
        return;
    }
    if paths.iter().any(|p| app.guard.denied(p).is_some()) {
        let (w_en, w_ja) = (crate::ade::DENIED_WARNING.en, crate::ade::DENIED_WARNING.ja);
        app.notify_error(tt!(
            "Not sent to Claude Code: {w_en}",
            "Claude Code に送らなかった: {w_ja}"
        ));
        return;
    }
    let mut skipped = 0usize;
    let mut sendable = Vec::new();
    for p in paths {
        match p.to_str() {
            Some(s) if p.is_absolute() && p.symlink_metadata().is_ok() => {
                sendable.push(s.to_string());
            }
            _ => skipped = skipped.saturating_add(1),
        }
    }
    let Some(ide) = app.claude_ide.as_ref() else {
        return;
    };
    if sendable.is_empty() {
        app.notify_error(tf!(
            "Nothing sent to Claude Code: {} path(s) missing or not UTF-8",
            "Claude Code に何も送らなかった: {} 件はないか UTF-8 でない",
            skipped
        ));
        return;
    }
    match ide.mention(&sendable) {
        Ok(_) => {
            crate::actions::clear_sent_marks(app);
            let n = sendable.len();
            if skipped == 0 {
                app.notify_info(tt!(
                    "Sent {n} path(s) to Claude Code",
                    "Claude Code に {n} 件送った"
                ));
            } else {
                app.notify_error(tt!(
                    "Sent {n} path(s) to Claude Code; {skipped} missing or not UTF-8",
                    "Claude Code に {n} 件送った; {skipped} 件はないか UTF-8 でない"
                ));
            }
        }
        Err(SendError::NotConnected) => app.notify_error(tt!(
            "Not sent: Claude Code not connected",
            "送らなかった: Claude Code は未接続"
        )),
        Err(SendError::Busy) => app.notify_error(tt!(
            "Not sent: Claude Code is not reading",
            "送らなかった: Claude Code が受け取らない"
        )),
        Err(SendError::TooMany) => {
            let (n, max) = (sendable.len(), MAX_MENTIONS);
            app.notify_error(tt!(
                "Not sent: {n} paths; Claude Code takes {max} at a time",
                "送らなかった: {n} 件。Claude Code に一度に送れるのは {max} 件まで"
            ));
        }
    }
}

impl App {
    /// Whether `Y` should go to Claude Code: [`route`] with the state of
    /// [`App::claude_ide`].
    pub fn claude_ide_route(&self) -> Route {
        match &self.claude_ide {
            Some(ide) if !ide.failed => route(true, ide.connected()),
            _ => route(false, false),
        }
    }

    /// The event loop's turn: say what the server did, keep the lock
    /// file's folders up to date. Whether something was said.
    pub fn poll_claude_ide(&mut self) -> bool {
        let changed = match &self.claude_ide {
            Some(ide) if !ide.failed => {
                let seen = local_folders(self);
                (ide.seen.as_ref() != Some(&seen)).then_some(seen)
            }
            _ => return false,
        };
        let folders = changed.as_ref().map(|_| workspace_folders(self));
        let Some(ide) = self.claude_ide.as_mut() else {
            return false;
        };
        if let (Some(seen), Some(folders)) = (changed, folders) {
            ide.seen = Some(seen);
            ide.set_folders(folders);
        }
        let events = ide.poll();
        let mut said = false;
        for e in events {
            said = true;
            match e {
                Event::Failed(error) => self.notify_error(tt!(
                    "Claude Code connection (claude_ide) stopped: {error}",
                    "Claude Code との接続（claude_ide）を止めた: {error}"
                )),
                Event::Connected => self.notify_info(Tr::new(
                    "Claude Code connected: Y sends @paths to it",
                    "Claude Code が接続した: Y で @path を送る",
                )),
                Event::Disconnected => self.notify_info(Tr::new(
                    "Claude Code disconnected",
                    "Claude Code の接続が切れた",
                )),
            }
        }
        said
    }
}

#[cfg(test)]
#[cfg(unix)]
pub mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Instant;
    use tungstenite::client::IntoClientRequest;

    /// A test client of the server on `port`, sending `token` (if any) and
    /// asking for the subprotocol `mcp`.
    pub fn connect(
        port: u16,
        token: Option<&str>,
    ) -> Result<tungstenite::WebSocket<TcpStream>, String> {
        let stream = TcpStream::connect(("127.0.0.1", port)).map_err(|e| e.to_string())?;
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        let mut req = format!("ws://127.0.0.1:{port}")
            .into_client_request()
            .map_err(|e| e.to_string())?;
        req.headers_mut().insert(
            "sec-websocket-protocol",
            "mcp".parse().map_err(|_e| "header")?,
        );
        if let Some(t) = token {
            req.headers_mut()
                .insert(AUTH_HEADER, t.parse().map_err(|_e| "header")?);
        }
        let (ws, resp) = tungstenite::client(req, stream).map_err(|e| match e {
            tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r)) => {
                format!("http {}", r.status().as_u16())
            }
            e => e.to_string(),
        })?;
        if resp
            .headers()
            .get("sec-websocket-protocol")
            .map(tungstenite::http::HeaderValue::as_bytes)
            != Some(b"mcp")
        {
            return Err("subprotocol not echoed".into());
        }
        Ok(ws)
    }

    /// Wait until `f` holds (5 s at most).
    pub fn wait_for(mut f: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// Start a server in `dir` and wait for its lock file.
    pub fn start(dir: &Path, folders: Vec<PathBuf>) -> (Ide, PathBuf, Value) {
        let mut ide = Ide::start(dir.to_path_buf(), folders);
        assert!(wait_for(|| {
            let _ = ide.poll();
            ide.lock_path().is_some()
        }));
        let path = ide.lock_path().unwrap();
        let lock: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        (ide, path, lock)
    }

    pub fn port_of(path: &Path) -> u16 {
        path.file_stem().unwrap().to_str().unwrap().parse().unwrap()
    }

    /// Read the next text message (skipping nothing else).
    pub fn read_json(ws: &mut tungstenite::WebSocket<TcpStream>) -> Value {
        loop {
            if let Message::Text(t) = ws.read().unwrap() {
                return serde_json::from_str(t.as_str()).unwrap();
            }
        }
    }

    /// Connect with the right token and finish `initialize`, as Claude
    /// Code does.
    pub fn connect_ready(
        ide: &Ide,
        lock: &Value,
        path: &Path,
    ) -> tungstenite::WebSocket<TcpStream> {
        let token = lock["authToken"].as_str().unwrap();
        let mut ws = connect(port_of(path), Some(token)).unwrap();
        let init = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"protocolVersion": "2025-11-25", "capabilities": {},
                       "clientInfo": {"name": "claude-code"}}});
        ws.send(Message::text(init.to_string())).unwrap();
        let reply = read_json(&mut ws);
        assert_eq!(reply["id"], 1);
        assert_eq!(reply["result"]["serverInfo"]["name"], "kura");
        assert!(wait_for(|| ide.connected()));
        ws
    }

    #[test]
    fn the_lock_folder_follows_claude_config_dir() {
        let os = |s: &str| Some(OsString::from(s));
        assert_eq!(
            lock_dir(os("/c"), os("/home/u")),
            Some(PathBuf::from("/c/ide"))
        );
        assert_eq!(
            lock_dir(os(""), os("/home/u")),
            Some(PathBuf::from("/home/u/.claude/ide"))
        );
        assert_eq!(lock_dir(None, None), None);
    }

    #[test]
    fn the_lock_file_says_where_and_how_to_connect() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("claude").join("ide");
        let folders = vec![tmp.path().join("proj"), tmp.path().join("proj/sub")];
        let (ide, path, lock) = start(&dir, folders.clone());
        // The folder made private, the file too.
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&path), 0o600);
        let keys: Vec<&String> = lock.as_object().unwrap().keys().collect();
        assert_eq!(
            keys.len(),
            5,
            "exactly pid, workspaceFolders, ideName, transport, authToken: {lock}"
        );
        assert_eq!(lock["pid"], std::process::id());
        assert_eq!(lock["ideName"], "kura");
        assert_eq!(lock["transport"], "ws");
        assert_eq!(
            lock["workspaceFolders"],
            json!(folders
                .iter()
                .map(|f| f.to_str().unwrap())
                .collect::<Vec<_>>())
        );
        let token = lock["authToken"].as_str().unwrap();
        assert_eq!(token.len(), 32);
        assert!(token
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        // Another server has another token.
        let tmp2 = tempfile::tempdir().unwrap();
        let (_other, _, lock2) = start(tmp2.path(), vec![]);
        assert_ne!(lock2["authToken"], lock["authToken"]);
        // Gone when kura ends.
        drop(ide);
        assert!(!path.exists());
    }

    #[test]
    fn the_listening_socket_is_closed_on_exec() {
        let tmp = tempfile::tempdir().unwrap();
        let (_ide, path, _) = start(tmp.path(), vec![]);
        let port = port_of(&path);
        // Every open descriptor kura has that is a socket bound to the port
        // carries FD_CLOEXEC.
        let mut found = 0;
        for fd in 0..1024 {
            // SAFETY: fcntl(2) and getsockname(2) on a number that may or may
            // not be a descriptor; they only fail for those that are not.
            unsafe {
                let mut addr: libc::sockaddr_in = std::mem::zeroed();
                let mut len =
                    libc::socklen_t::try_from(std::mem::size_of::<libc::sockaddr_in>()).unwrap();
                if libc::getsockname(fd, (&raw mut addr).cast(), &raw mut len) != 0 {
                    continue;
                }
                if i32::from(addr.sin_family) != libc::AF_INET
                    || u16::from_be(addr.sin_port) != port
                {
                    continue;
                }
                found += 1;
                let flags = libc::fcntl(fd, libc::F_GETFD);
                assert!(flags & libc::FD_CLOEXEC != 0, "fd {fd} is inherited");
            }
        }
        assert!(found >= 1);
    }

    #[test]
    fn a_wrong_or_missing_token_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let (ide, path, lock) = start(tmp.path(), vec![]);
        let port = port_of(&path);
        assert_eq!(connect(port, None).err().as_deref(), Some("http 401"));
        let token = lock["authToken"].as_str().unwrap();
        let wrong: String = token.chars().rev().collect();
        assert_eq!(
            connect(port, Some(&wrong)).err().as_deref(),
            Some("http 401")
        );
        assert_eq!(
            connect(port, Some(&token[..31])).err().as_deref(),
            Some("http 401")
        );
        assert!(!ide.connected());
        // The right one is let in, the subprotocol echoed.
        let _ws = connect_ready(&ide, &lock, &path);
    }

    #[test]
    fn y_mentions_arrive_without_a_line_range() {
        let tmp = tempfile::tempdir().unwrap();
        let (ide, path, lock) = start(tmp.path(), vec![]);
        let mut ws = connect_ready(&ide, &lock, &path);
        assert_eq!(ide.mention(&["/p/a.rs".into(), "/p/dir".into()]), Ok(1));
        for want in ["/p/a.rs", "/p/dir"] {
            let m = read_json(&mut ws);
            assert_eq!(m["method"], "at_mentioned");
            assert!(m.get("id").is_none());
            // Only filePath: a line range, even 0, anchors to a line.
            assert_eq!(m["params"], json!({ "filePath": want }));
        }
    }

    #[test]
    fn too_many_mentions_are_refused_whole() {
        let tmp = tempfile::tempdir().unwrap();
        let (ide, path, lock) = start(tmp.path(), vec![]);
        let mut ws = connect_ready(&ide, &lock, &path);
        let paths = |n: usize| (0..n).map(|i| format!("/p/{i}")).collect::<Vec<_>>();
        assert_eq!(
            ide.mention(&paths(MAX_MENTIONS + 1)),
            Err(SendError::TooMany)
        );
        // As many as allowed all arrive, and nothing of the refused ones.
        assert_eq!(ide.mention(&paths(MAX_MENTIONS)), Ok(1));
        let got: Vec<String> = (0..MAX_MENTIONS)
            .map(|_| {
                read_json(&mut ws)["params"]["filePath"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(got, paths(MAX_MENTIONS));
        // Nothing follows them.
        ws.send(Message::text(
            json!({"jsonrpc": "2.0", "id": 9, "method": "ping"}).to_string(),
        ))
        .unwrap();
        assert_eq!(read_json(&mut ws)["id"], 9);
    }

    #[test]
    fn mentions_need_a_connection() {
        let tmp = tempfile::tempdir().unwrap();
        let (ide, path, lock) = start(tmp.path(), vec![]);
        assert_eq!(ide.mention(&["/a".into()]), Err(SendError::NotConnected));
        // Upgraded but not initialized yet: not connected.
        let token = lock["authToken"].as_str().unwrap();
        let _ws = connect(port_of(&path), Some(token)).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(!ide.connected());
        assert_eq!(ide.mention(&["/a".into()]), Err(SendError::NotConnected));
    }

    #[test]
    fn a_closed_connection_is_said_and_forgotten() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut ide, path, lock) = start(tmp.path(), vec![]);
        let mut ws = connect_ready(&ide, &lock, &path);
        assert!(wait_for(|| ide.poll().contains(&Event::Connected)));
        ws.close(None).unwrap();
        let _ = ws.flush();
        assert!(wait_for(|| ide.poll().contains(&Event::Disconnected)));
        assert!(!ide.connected());
    }

    #[test]
    fn connections_are_limited() {
        let tmp = tempfile::tempdir().unwrap();
        let (ide, path, lock) = start(tmp.path(), vec![]);
        let token = lock["authToken"].as_str().unwrap();
        let port = port_of(&path);
        let open: Vec<_> = (0..MAX_CONNECTIONS)
            .map(|_| connect(port, Some(token)).unwrap())
            .collect();
        assert!(wait_for(
            || locked(&ide.shared.clients).len() == MAX_CONNECTIONS
        ));
        assert!(connect(port, Some(token)).is_err());
        drop(open);
    }

    #[test]
    fn a_message_too_large_drops_the_connection_only() {
        let tmp = tempfile::tempdir().unwrap();
        let (ide, path, lock) = start(tmp.path(), vec![]);
        let mut ws = connect_ready(&ide, &lock, &path);
        let huge = "x".repeat(MAX_MESSAGE + 1);
        let _ = ws.send(Message::text(huge));
        assert!(wait_for(|| !ide.connected()));
        // The server still takes new ones.
        let _ws = connect_ready(&ide, &lock, &path);
    }

    #[test]
    fn the_folders_in_the_lock_file_follow_the_panes() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut ide, path, _) = start(tmp.path(), vec!["/a".into()]);
        ide.set_folders(vec!["/a".into(), "/b".into()]);
        let read =
            || -> Value { serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap() };
        assert!(wait_for(
            || read()["workspaceFolders"] == json!(["/a", "/b"])
        ));
        // Same port and token.
        assert!(path.exists());
    }

    #[test]
    fn only_the_lock_files_of_kuras_that_are_gone_are_stale() {
        let dead = |_: u32| false;
        let live = |_: u32| true;
        let kura = r#"{"pid": 4000000, "ideName": "kura", "transport": "ws"}"#;
        assert!(stale_kura_lock(kura, dead));
        assert!(!stale_kura_lock(kura, live));
        // Other IDEs' files are never touched, even with their IDE gone.
        let nvim = r#"{"pid": 4000000, "ideName": "Neovim", "transport": "ws"}"#;
        assert!(!stale_kura_lock(nvim, dead));
        assert!(!stale_kura_lock("not json", dead));
        assert!(!stale_kura_lock(r#"{"ideName": "kura"}"#, dead));
        // Its own file is not stale.
        let own = format!(r#"{{"pid": {}, "ideName": "kura"}}"#, std::process::id());
        assert!(!stale_kura_lock(&own, dead));
    }

    #[test]
    fn startup_removes_only_stale_kura_lock_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        // A pid that cannot run (above the largest pid of any system).
        let gone = 99_999_999u32;
        let me = std::process::id();
        let write = |name: &str, ide: &str, pid: u32| {
            std::fs::write(
                dir.join(name),
                json!({"pid": pid, "ideName": ide, "transport": "ws"}).to_string(),
            )
            .unwrap();
        };
        write("1.lock", "kura", gone);
        write("2.lock", "Neovim", gone);
        write("3.lock", "kura", me);
        write("4.json", "kura", gone);
        let (_ide, _, _) = start(dir, vec![]);
        assert!(!dir.join("1.lock").exists());
        assert!(dir.join("2.lock").exists());
        assert!(dir.join("3.lock").exists());
        assert!(dir.join("4.json").exists());
    }

    #[test]
    fn requests_are_answered_and_notifications_not() {
        let ask = |m: &str, params: Value| {
            answer(
                &json!({"jsonrpc": "2.0", "id": 7, "method": m, "params": params}),
                &[PathBuf::from("/p")],
            )
            .unwrap()
        };
        let init = ask("initialize", json!({"protocolVersion": "2025-11-25"}));
        assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(init["id"], 7);
        assert_eq!(ask("tools/list", json!({}))["result"]["tools"], json!([]));
        let call = |name: &str| ask("tools/call", json!({"name": name, "arguments": {}}));
        let text = |v: Value| {
            v["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert_eq!(text(call("closeAllDiffTabs")), "CLOSED_0_DIFF_TABS");
        assert_eq!(text(call("close_tab")), "TAB_CLOSED");
        assert_eq!(text(call("getDiagnostics")), "[]");
        let folders: Value = serde_json::from_str(&text(call("getWorkspaceFolders"))).unwrap();
        assert_eq!(folders["rootPath"], "/p");
        // No diff view: neither accepted nor rejected.
        assert_eq!(call("openDiff")["error"]["code"], -32601);
        assert!(call("openDiff").get("result").is_none());
        assert_eq!(ask("whatever", json!({}))["error"]["code"], -32601);
        for notification in [
            json!({"jsonrpc": "2.0", "method": "ide_connected", "params": {"pid": 1}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": null, "method": "initialize"}),
            json!([1, 2]),
        ] {
            assert_eq!(answer(&notification, &[]), None);
        }
    }

    #[test]
    fn garbage_does_not_stop_the_connection() {
        let tmp = tempfile::tempdir().unwrap();
        let (ide, path, lock) = start(tmp.path(), vec![]);
        let mut ws = connect_ready(&ide, &lock, &path);
        ws.send(Message::text("{not json")).unwrap();
        ws.send(Message::binary(vec![0u8, 1, 2])).unwrap();
        ws.send(Message::text(
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}).to_string(),
        ))
        .unwrap();
        assert_eq!(read_json(&mut ws)["id"], 2);
        assert!(ide.connected());
    }

    #[test]
    fn y_goes_to_claude_code_only_when_on_and_connected() {
        assert_eq!(route(true, true), Route::Ide);
        assert_eq!(route(true, false), Route::Usual { waiting: true });
        assert_eq!(route(false, true), Route::Usual { waiting: false });
        assert_eq!(route(false, false), Route::Usual { waiting: false });
    }

    #[test]
    fn secrets_are_compared_whole() {
        assert!(same_secret(b"abc", b"abc"));
        assert!(!same_secret(b"abc", b"abd"));
        assert!(!same_secret(b"ab", b"abc"));
        assert!(!same_secret(b"", b"abc"));
    }
}
