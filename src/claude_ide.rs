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
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
/// Claude Codes connected at once.
const MAX_CONNECTIONS: usize = 4;
/// Upgrades not finished yet, counted apart from the connections: a new
/// one past this closes the oldest, so that slow ones cannot keep Claude
/// Code out.
const MAX_HANDSHAKES: usize = 4;
/// The largest message or frame read from a connection.
const MAX_MESSAGE: usize = 1 << 20;
/// The most entries one `Y` sends; more are refused, not sent in part.
pub const MAX_MENTIONS: usize = 100;
/// `Y`s waiting to be written to one connection (each up to
/// [`MAX_MENTIONS`] mentions); a connection with this many is skipped.
const QUEUE: usize = 16;
/// Events waiting for the UI; a connection's thread waits when they are
/// this many.
const EVENTS: usize = 16;
/// How long an upgrade may take in all, however its bytes trickle in.
const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(3);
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

/// The folders put in the lock file, which `/ide` matches against the
/// folder Claude Code runs in: the start folder and the local folders of
/// both panes at startup, once each. Fixed while kura runs, and never `/`
/// or the home folder (`home`) or a folder denied to AI: a Claude Code
/// started anywhere below one would take kura for its IDE.
pub fn workspace_folders(app: &App, home: Option<&Path>) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = Vec::new();
    let panes = [&app.left, &app.right].map(|p| p.location.local_path().map(Path::to_path_buf));
    for dir in std::iter::once(Some(app.launch_dir.clone()))
        .chain(panes)
        .flatten()
    {
        let too_wide = dir.parent().is_none() || Some(dir.as_path()) == home;
        if !too_wide && !folders.contains(&dir) && app.guard.policy.denied(&dir).is_none() {
            folders.push(dir);
        }
    }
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

/// The pid in the name of a file [`write_lock`] writes first,
/// `<port>.lock.tmp.<pid>`; None for any other name.
pub fn tmp_lock_pid(name: &str) -> Option<u32> {
    let (port, pid) = name.split_once(".lock.tmp.")?;
    let digits = |t: &str| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit());
    if !digits(port) || !digits(pid) {
        return None;
    }
    pid.parse().ok()
}

/// Remove the lock files in `dir` that kuras that are gone left behind,
/// and the files they were writing them through.
fn remove_stale_locks(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten().take(MAX_LOCK_FILES) {
        let path = entry.path();
        let small_file = entry
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= MAX_LOCK_SIZE);
        if !small_file {
            continue;
        }
        let name = entry.file_name();
        let tmp_of_gone = name
            .to_str()
            .and_then(tmp_lock_pid)
            .is_some_and(|pid| pid != std::process::id() && !alive(pid));
        let stale = if tmp_of_gone {
            // Cut short or whole; never one another IDE wrote.
            std::fs::read_to_string(&path).is_ok_and(|text| {
                serde_json::from_str::<Value>(&text).map_or(true, |v| {
                    v.get("ideName").and_then(Value::as_str) == Some(IDE_NAME)
                })
            })
        } else {
            path.extension().is_some_and(|e| e == "lock")
                && std::fs::read_to_string(&path).is_ok_and(|text| stale_kura_lock(&text, alive))
        };
        if stale {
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
    /// The connected Claude Code `conn` went away.
    Disconnected { conn: u64 },
    /// Claude Code `conn` shows an edit it asks the user about
    /// (`openDiff`); left unanswered, see [`crate::claude_diff`].
    OpenDiff(Box<crate::claude_diff::Request>),
    /// The user answered in Claude Code `conn`: the diff `tab` goes
    /// (`close_tab`).
    CloseDiff { conn: u64, tab: String },
    /// Every diff of Claude Code `conn` goes (`closeAllDiffTabs`).
    CloseAllDiffs { conn: u64 },
}

/// A connection, as the UI sees it.
struct Client {
    id: u64,
    /// The mentions of each `Y`, to write to it.
    tx: SyncSender<Vec<String>>,
    /// It finished `initialize`.
    ready: bool,
}

/// What the UI and the server's threads share.
struct Shared {
    clients: Mutex<Vec<Client>>,
    /// Upgrades not finished yet, oldest first, with a handle on their
    /// socket to close them early.
    pending: Mutex<Vec<(u64, TcpStream)>>,
    /// The lock file written, removed when kura ends.
    lock_path: Mutex<Option<PathBuf>>,
    /// kura is ending: write no lock file, drop the connections.
    stop: AtomicBool,
    next_id: AtomicU64,
    /// The folders in the lock file, for `getWorkspaceFolders`.
    folders: Vec<PathBuf>,
    /// How long an upgrade may take ([`HANDSHAKE_DEADLINE`]).
    handshake_deadline: Duration,
}

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The server, owned by [`crate::app::AgentLinks::claude_ide`].
pub struct Ide {
    shared: Arc<Shared>,
    events: Receiver<Event>,
    /// It failed: off from now on.
    failed: bool,
    /// The edits Claude Code asks about, shown as diffs.
    pub diffs: crate::claude_diff::Diffs,
    /// `send_confirm = "always"`: `Y` asks before sending.
    pub confirm: bool,
    /// Removes the lock file on SIGHUP, SIGTERM or a panic.
    cleanup: Option<crate::cleanup::Registered>,
}

/// Where one `Y` went.
#[derive(Debug, PartialEq, Eq)]
pub struct Sent {
    /// The connected Claude Codes that took the mentions...
    pub reached: usize,
    /// ... of those connected.
    pub connected: usize,
}

/// Why `Y` could not reach Claude Code.
#[derive(Debug, PartialEq, Eq)]
pub enum SendError {
    /// No Claude Code is connected (any more).
    NotConnected,
    /// The queues of all connections are full.
    Busy,
    /// More than [`MAX_MENTIONS`] at once.
    TooMany,
}

impl Ide {
    /// Start the server in the background: listen on 127.0.0.1, write the
    /// lock file in `dir` with `folders`. What goes wrong comes as
    /// [`Event::Failed`].
    pub fn start(dir: PathBuf, folders: Vec<PathBuf>) -> Ide {
        Self::start_with(dir, folders, HANDSHAKE_DEADLINE)
    }

    /// [`Ide::start`] with upgrades given `handshake_deadline` in all
    /// (the tests pass a shorter one).
    fn start_with(dir: PathBuf, folders: Vec<PathBuf>, handshake_deadline: Duration) -> Ide {
        // Bounded: a connection flooding `openDiff` (each up to
        // [`MAX_MESSAGE`]) waits for the UI instead of filling memory.
        let (event_tx, events) = mpsc::sync_channel(EVENTS);
        let shared = Arc::new(Shared {
            clients: Mutex::new(Vec::new()),
            pending: Mutex::new(Vec::new()),
            lock_path: Mutex::new(None),
            stop: AtomicBool::new(false),
            next_id: AtomicU64::new(0),
            folders,
            handshake_deadline,
        });
        let ide = Ide {
            shared: Arc::clone(&shared),
            events,
            failed: false,
            diffs: crate::claude_diff::Diffs::default(),
            confirm: false,
            cleanup: None,
        };
        let fail_tx = event_tx.clone();
        let spawn_fail_tx = event_tx.clone();
        let spawned = std::thread::Builder::new()
            .name("claude-ide".into())
            .spawn(move || {
                let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    serve(&dir, &shared, &event_tx)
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

    /// Send `paths` (absolute, UTF-8) as `@` mentions to every connected
    /// Claude Code: all of them to a connection, or none.
    pub fn mention(&self, paths: &[String]) -> Result<Sent, SendError> {
        if self.failed {
            return Err(SendError::NotConnected);
        }
        if paths.len() > MAX_MENTIONS {
            return Err(SendError::TooMany);
        }
        let batch: Vec<String> = paths.iter().map(|p| mention_json(p).to_string()).collect();
        let clients = locked(&self.shared.clients);
        let mut sent = Sent {
            reached: 0,
            connected: 0,
        };
        for client in clients.iter().filter(|c| c.ready) {
            sent.connected += 1;
            match client.tx.try_send(batch.clone()) {
                Ok(()) => sent.reached += 1,
                Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => {}
            }
        }
        match sent {
            Sent { connected: 0, .. } => Err(SendError::NotConnected),
            Sent { reached: 0, .. } => Err(SendError::Busy),
            sent => Ok(sent),
        }
    }

    /// Write `msg` to the connection `conn` (an answer kura held back).
    /// Whether it was queued.
    pub fn reply(&self, conn: u64, msg: &Value) -> bool {
        locked(&self.shared.clients)
            .iter()
            .find(|c| c.id == conn)
            .is_some_and(|c| c.tx.try_send(vec![msg.to_string()]).is_ok())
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

/// The server's first thread: listen, write the lock file, then accept on
/// a thread of its own.
fn serve(dir: &Path, shared: &Arc<Shared>, events: &SyncSender<Event>) -> io::Result<()> {
    // std makes its sockets close-on-exec.
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let port = listener.local_addr()?.port();
    let token = new_token()?;
    make_lock_dir(dir)?;
    remove_stale_locks(dir);
    let path = dir.join(format!("{port}.lock"));
    let pid = std::process::id();
    if shared.stop.load(Ordering::SeqCst) {
        return Ok(());
    }
    // Written without holding the lock the UI takes (the disk may be
    // slow); kura ending meanwhile is seen after, and the file removed.
    write_lock(&path, &lock_json(pid, &shared.folders, &token))?;
    let mut lock_path = locked(&shared.lock_path);
    if shared.stop.load(Ordering::SeqCst) {
        drop(lock_path);
        let _ = std::fs::remove_file(&path);
        return Ok(());
    }
    *lock_path = Some(path);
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
    Ok(())
}

/// Count a new connection `id` among the upgrades (`watch` is its
/// socket); past [`MAX_HANDSHAKES`], the oldest is closed.
fn add_pending(shared: &Shared, id: u64, watch: TcpStream) {
    let mut pending = locked(&shared.pending);
    while pending.len() >= MAX_HANDSHAKES {
        let (_, oldest) = pending.remove(0);
        let _ = oldest.shutdown(std::net::Shutdown::Both);
    }
    pending.push((id, watch));
}

/// A socket whose reads and writes all end by `deadline` (None: each
/// waits as long as the socket's own timeouts say).
struct Timed {
    stream: TcpStream,
    deadline: Option<Instant>,
}

impl Timed {
    /// The time left, or an error once it is over.
    fn left(&self) -> io::Result<Option<Duration>> {
        let Some(deadline) = self.deadline else {
            return Ok(None);
        };
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(Some(left))
    }
}

impl Read for Timed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(left) = self.left()? {
            self.stream.set_read_timeout(Some(left))?;
        }
        self.stream.read(buf)
    }
}

impl Write for Timed {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(left) = self.left()? {
            self.stream.set_write_timeout(Some(left))?;
        }
        self.stream.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

fn accept_loop(
    listener: &TcpListener,
    token: &str,
    shared: &Arc<Shared>,
    events: &SyncSender<Event>,
) {
    for stream in listener.incoming() {
        if shared.stop.load(Ordering::SeqCst) {
            return;
        }
        let Ok(stream) = stream else {
            continue;
        };
        let Ok(watch) = stream.try_clone() else {
            continue;
        };
        let id = shared.next_id.fetch_add(1, Ordering::SeqCst);
        add_pending(shared, id, watch);
        let conn_shared = Arc::clone(shared);
        let events = events.clone();
        let token = token.to_string();
        let spawned = std::thread::Builder::new()
            .name("claude-ide-conn".into())
            .spawn(move || {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    connection(stream, id, &token, &conn_shared, &events);
                }));
            });
        if spawned.is_err() {
            locked(&shared.pending).retain(|(p, _)| *p != id);
        }
    }
}

/// The answer to an upgrade request: 401 without the right token, 503
/// when `full`; the subprotocol asked for echoed.
fn check_upgrade(
    token: &str,
    full: bool,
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
    if full {
        let mut refused = ErrorResponse::new(Some("too many connections".into()));
        *refused.status_mut() = tungstenite::http::StatusCode::SERVICE_UNAVAILABLE;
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

/// A connection's place among the upgrades and the connections, given
/// back when its thread ends, also by a panic.
struct Slot<'a> {
    shared: &'a Shared,
    id: u64,
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        locked(&self.shared.pending).retain(|(p, _)| *p != self.id);
        locked(&self.shared.clients).retain(|c| c.id != self.id);
    }
}

/// One connection, from the upgrade to its end.
fn connection(
    stream: TcpStream,
    id: u64,
    token: &str,
    shared: &Arc<Shared>,
    events: &SyncSender<Event>,
) {
    let slot = Slot { shared, id };
    let upgraded = (|| {
        let stream = Timed {
            stream,
            deadline: Some(Instant::now() + shared.handshake_deadline),
        };
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        let mut ws = tungstenite::accept_hdr_with_config(
            stream,
            |req: &Request, resp: Response| {
                let full = locked(&shared.clients).len() >= MAX_CONNECTIONS;
                check_upgrade(token, full, req, resp)
            },
            Some(config),
        )
        .ok()?;
        ws.get_mut().deadline = None;
        ws.get_ref().stream.set_read_timeout(Some(POLL)).ok()?;
        ws.get_ref()
            .stream
            .set_write_timeout(Some(WRITE_TIMEOUT))
            .ok()?;
        Some(ws)
    })();
    let (tx, rx) = mpsc::sync_channel::<Vec<String>>(QUEUE);
    locked(&shared.pending).retain(|(p, _)| *p != id);
    let Some(mut ws) = upgraded else {
        return;
    };
    let mut clients = locked(&shared.clients);
    if clients.len() >= MAX_CONNECTIONS {
        return;
    }
    clients.push(Client {
        id,
        tx,
        ready: false,
    });
    drop(clients);
    let mut ready = false;
    let ended = loop {
        if shared.stop.load(Ordering::SeqCst) {
            let _ = ws.close(None);
            let _ = ws.flush();
            break false;
        }
        let mut failed = false;
        while let Ok(batch) = rx.try_recv() {
            for text in batch {
                if ws.send(Message::text(text)).is_err() {
                    failed = true;
                    break;
                }
            }
            if failed {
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
                if ready {
                    // An edit to show: not answered (the user answers in
                    // Claude Code), unless kura cannot show it.
                    if let Some(req) = crate::claude_diff::Request::parse(id, &msg) {
                        let _ = events.send(Event::OpenDiff(Box::new(req)));
                        continue;
                    }
                    if let Some(e) = diff_closing(id, &msg) {
                        let _ = events.send(e);
                    }
                }
                let reply = answer(&msg, &shared.folders);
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
        let _ = events.send(Event::Disconnected { conn: id });
    }
}

/// What a `close_tab` or `closeAllDiffTabs` call from `conn` closes.
fn diff_closing(conn: u64, msg: &Value) -> Option<Event> {
    if msg.get("method").and_then(Value::as_str) != Some("tools/call") {
        return None;
    }
    match msg.pointer("/params/name").and_then(Value::as_str)? {
        "closeAllDiffTabs" => Some(Event::CloseAllDiffs { conn }),
        "close_tab" => {
            let tab = msg.pointer("/params/arguments/tab_name")?.as_str()?;
            Some(Event::CloseDiff {
                conn,
                tab: tab.to_string(),
            })
        }
        _ => None,
    }
}

/// The JSON-RPC error "method not found".
pub fn not_found(id: &Value, method: &str) -> Value {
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

/// The `file://` URI of the absolute `path`, its bytes other than letters,
/// digits, `-._~` and `/` percent-encoded.
pub fn file_uri(path: &str) -> String {
    let mut uri = String::from("file://");
    for b in path.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            uri.push(char::from(b));
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// `getWorkspaceFolders`' answer.
fn workspace_folders_text(folders: &[PathBuf]) -> String {
    let list: Vec<Value> = folders
        .iter()
        .filter_map(|f| {
            let path = f.to_str()?;
            let name = f.file_name().map_or(path.into(), |n| n.to_string_lossy());
            Some(json!({ "name": name, "uri": file_uri(path), "path": path }))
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
    // Before anything looks at the disk.
    if paths.len() > MAX_MENTIONS {
        let (n, max) = (paths.len(), MAX_MENTIONS);
        app.notify_error(tt!(
            "Not sent: {n} paths; Claude Code takes {max} at a time",
            "送らなかった: {n} 件。Claude Code に一度に送れるのは {max} 件まで"
        ));
        return;
    }
    if paths.iter().any(|p| app.guard.policy.denied(p).is_some()) {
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
    let Some(ide) = app.agent.claude_ide.as_ref() else {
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
        Ok(Sent { reached, connected }) => {
            crate::actions::clear_sent_marks(app);
            let n = sendable.len();
            if reached < connected {
                app.notify_error(tt!(
                    "Sent {n} path(s) to {reached} of {connected} Claude Code connections; the others are not reading",
                    "{connected} 本中 {reached} 本の Claude Code に {n} 件送った。残りは受け取らない"
                ));
            } else if skipped == 0 {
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

impl crate::app::AgentLinks {
    /// Whether `Y` should go to Claude Code: [`route`] with the state of
    /// [`crate::app::AgentLinks::claude_ide`].
    pub fn claude_ide_route(&self) -> Route {
        match &self.claude_ide {
            Some(ide) if !ide.failed => route(true, ide.connected()),
            _ => route(false, false),
        }
    }
}

impl App {
    /// The event loop's turn: say what the server did. Whether something
    /// was said.
    pub fn poll_claude_ide(&mut self) -> bool {
        let Some(ide) = self.agent.claude_ide.as_mut() else {
            return false;
        };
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
                    "Claude Code connected: Y sends @paths to it; its edits show here as diffs",
                    "Claude Code が接続した: Y で @path を送る。編集の差分はここに出る",
                )),
                Event::Disconnected { conn } => {
                    self.close_claude_diffs(conn, None);
                    self.notify_info(Tr::new(
                        "Claude Code disconnected",
                        "Claude Code の接続が切れた",
                    ));
                }
                Event::OpenDiff(req) => self.claude_diff_requested(*req),
                Event::CloseDiff { conn, tab } => self.close_claude_diffs(conn, Some(&tab)),
                Event::CloseAllDiffs { conn } => self.close_claude_diffs(conn, None),
            }
        }
        if self.poll_claude_diffs() {
            said = true;
        }
        said
    }
}

#[cfg(test)]
#[cfg(unix)]
pub mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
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
        start_with(dir, folders, HANDSHAKE_DEADLINE)
    }

    /// [`start`] with upgrades given `handshake` in all.
    pub fn start_with(
        dir: &Path,
        folders: Vec<PathBuf>,
        handshake: Duration,
    ) -> (Ide, PathBuf, Value) {
        let mut ide = Ide::start_with(dir.to_path_buf(), folders, handshake);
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
        assert_eq!(
            ide.mention(&["/p/a.rs".into(), "/p/dir".into()]),
            Ok(Sent {
                reached: 1,
                connected: 1
            })
        );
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
        assert!(ide.mention(&paths(MAX_MENTIONS)).is_ok());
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

    /// The `openDiff` call Claude Code makes before an edit.
    pub fn open_diff(id: u64, old: &str, contents: &str, tab: &str) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
               "params": {"name": "openDiff", "arguments": {
                   "old_file_path": old, "new_file_path": old,
                   "new_file_contents": contents, "tab_name": tab}}})
    }

    /// A `tools/call` of `name` with `arguments`.
    pub fn call(id: u64, name: &str, arguments: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "method": "tools/call",
               "params": {"name": name, "arguments": arguments}})
    }

    /// The next message, after asking for a `ping` answer: what kura sent
    /// before it, or the answer itself (`id` 999) when it sent nothing.
    pub fn next_or_ping(ws: &mut tungstenite::WebSocket<TcpStream>) -> Value {
        let ping = json!({"jsonrpc": "2.0", "id": 999, "method": "ping"});
        ws.send(Message::text(ping.to_string())).unwrap();
        read_json(ws)
    }

    #[test]
    fn open_diff_is_left_for_the_user_to_answer_in_claude_code() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut ide, path, lock) = start(tmp.path(), vec![]);
        let mut ws = connect_ready(&ide, &lock, &path);
        let msg = open_diff(5, "/p/a", "x\n", "tab-1");
        ws.send(Message::text(msg.to_string())).unwrap();
        // Neither DIFF_ACCEPTED nor DIFF_REJECTED, nor anything: the
        // user's Yes / No in Claude Code decides.
        assert_eq!(next_or_ping(&mut ws)["id"], 999);
        let mut events = Vec::new();
        assert!(wait_for(|| {
            events.extend(ide.poll());
            events.iter().any(|e| matches!(e, Event::OpenDiff(_)))
        }));
        let Some(Event::OpenDiff(req)) = events.iter().find(|e| matches!(e, Event::OpenDiff(_)))
        else {
            panic!("{events:?}");
        };
        assert_eq!((req.tab.as_str(), req.id.clone()), ("tab-1", json!(5)));
        // `close_tab` is answered, and closes it.
        let close = call(6, "close_tab", json!({"tab_name": "tab-1"}));
        ws.send(Message::text(close.to_string())).unwrap();
        let reply = read_json(&mut ws);
        assert_eq!(reply["result"]["content"][0]["text"], "TAB_CLOSED");
        let conn = req.conn;
        assert!(wait_for(|| ide.poll().contains(&Event::CloseDiff {
            conn,
            tab: "tab-1".into()
        })));
        ws.send(Message::text(
            call(7, "closeAllDiffTabs", json!({})).to_string(),
        ))
        .unwrap();
        assert_eq!(read_json(&mut ws)["id"], 7);
        assert!(wait_for(|| ide
            .poll()
            .contains(&Event::CloseAllDiffs { conn })));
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
        assert!(wait_for(|| ide
            .poll()
            .iter()
            .any(|e| matches!(e, Event::Disconnected { .. }))));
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
        assert_eq!(
            connect(port, Some(token)).err().as_deref(),
            Some("http 503")
        );
        drop(open);
    }

    /// A socket sending the start of an upgrade request and no more.
    fn half_upgrade(port: u16) -> TcpStream {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(b"GET / HTTP/1.1\r\n").unwrap();
        s
    }

    #[test]
    fn slow_upgrades_do_not_keep_claude_code_out() {
        let tmp = tempfile::tempdir().unwrap();
        let (ide, path, lock) = start(tmp.path(), vec![]);
        let port = port_of(&path);
        let mut slow: Vec<_> = (0..MAX_HANDSHAKES).map(|_| half_upgrade(port)).collect();
        assert!(wait_for(
            || locked(&ide.shared.pending).len() == MAX_HANDSHAKES
        ));
        // One more pushes out the oldest: never more than the limit.
        slow.push(half_upgrade(port));
        slow[0]
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let mut buf = [0u8; 16];
        let closed = match slow[0].read(&mut buf) {
            Ok(n) => n == 0,
            Err(e) => !matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ),
        };
        assert!(closed, "the oldest slow upgrade is still open");
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(locked(&ide.shared.pending).len(), MAX_HANDSHAKES);
        // Let in at once, well before the slow ones run out of time.
        let started = Instant::now();
        let _ws = connect_ready(&ide, &lock, &path);
        assert!(started.elapsed() < HANDSHAKE_DEADLINE / 2);
        drop(slow);
    }

    #[test]
    fn an_upgrade_has_a_deadline_as_a_whole() {
        let tmp = tempfile::tempdir().unwrap();
        let deadline = Duration::from_millis(600);
        let (_ide, path, _) = start_with(tmp.path(), vec![], deadline);
        let mut s = half_upgrade(port_of(&path));
        s.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let started = Instant::now();
        // A header line now and then, each well within any one wait.
        let closed = loop {
            if started.elapsed() > deadline + Duration::from_secs(5) {
                break false;
            }
            if s.write_all(b"X-Slow: 1\r\n").is_err() {
                break true;
            }
            let mut buf = [0u8; 64];
            match s.read(&mut buf) {
                Ok(0) => break true,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                _ => break true,
            }
        };
        assert!(closed, "still open after {:?}", started.elapsed());
        let took = started.elapsed();
        assert!(
            took >= deadline.saturating_sub(Duration::from_millis(200)),
            "{took:?}"
        );
        assert!(took < deadline + Duration::from_secs(3), "{took:?}");
    }

    #[test]
    fn a_connection_that_does_not_read_is_said_to_have_missed_a_mention() {
        let tmp = tempfile::tempdir().unwrap();
        let (ide, path, lock) = start(tmp.path(), vec![]);
        let _ws = connect_ready(&ide, &lock, &path);
        // A second one whose queue is full.
        let (tx, _rx) = mpsc::sync_channel(1);
        tx.try_send(vec![String::new()]).unwrap();
        locked(&ide.shared.clients).push(Client {
            id: u64::MAX,
            tx,
            ready: true,
        });
        assert_eq!(
            ide.mention(&["/a".into()]),
            Ok(Sent {
                reached: 1,
                connected: 2
            })
        );
    }

    #[test]
    fn workspace_folders_uri_is_percent_encoded() {
        assert_eq!(file_uri("/a b/日#%?"), "file:///a%20b/%E6%97%A5%23%25%3F");
        assert_eq!(file_uri("/p/x-y_z.~1"), "file:///p/x-y_z.~1");
    }

    #[test]
    fn only_kuras_own_temporary_lock_files_are_named_so() {
        assert_eq!(tmp_lock_pid("123.lock.tmp.456"), Some(456));
        // claudecode.nvim's: `<port>.lock.tmp.<pid>.<hrtime>`.
        assert_eq!(tmp_lock_pid("123.lock.tmp.456.789"), None);
        assert_eq!(tmp_lock_pid("123.lock"), None);
        assert_eq!(tmp_lock_pid("x.lock.tmp.4"), None);
        assert_eq!(tmp_lock_pid(".lock.tmp."), None);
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
        write("5.lock.tmp.99999999", "kura", gone);
        std::fs::write(dir.join("6.lock.tmp.99999999"), "{\"pi").unwrap();
        write("7.lock.tmp.99999999", "Neovim", gone);
        write(&format!("8.lock.tmp.{me}"), "kura", me);
        write("9.lock.tmp.99999999.1", "kura", gone);
        let (_ide, _, _) = start(dir, vec![]);
        assert!(!dir.join("1.lock").exists());
        assert!(dir.join("2.lock").exists());
        assert!(dir.join("3.lock").exists());
        assert!(dir.join("4.json").exists());
        assert!(!dir.join("5.lock.tmp.99999999").exists());
        assert!(!dir.join("6.lock.tmp.99999999").exists());
        assert!(dir.join("7.lock.tmp.99999999").exists());
        assert!(dir.join(format!("8.lock.tmp.{me}")).exists());
        assert!(dir.join("9.lock.tmp.99999999.1").exists());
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
