//! Control a running kura from outside: `kura msg reveal <path>`,
//! `kura msg cd <dir>`, `kura msg do <action>`, `kura msg run <name>`,
//! `kura msg state` and `kura msg list`.
//!
//! Each kura listens on a Unix domain socket of its own,
//! `<dir>/kura-<pid>.sock`, where `<dir>` is `$XDG_RUNTIME_DIR/kura` or
//! `<temp dir>/kura-<uid>` (created private, mode 0700). Its path is put in
//! `KURA_SOCKET`, so programs kura starts (the editor, a shell in it)
//! reach their own kura. Otherwise `kura msg` picks one ([`pick`]): the
//! kura in the herdr pane (`--pane`) or hc terminal (`--terminal`) given;
//! else, from inside herdr, the one in the sender's workspace (none other);
//! from inside Herdr.app, none (it must be named); from outside both, the
//! most recently started kura that still answers.
//!
//! The protocol is one JSON object per line, answered by one line:
//! `{"cmd":"reveal","path":"/abs/file"}` → `{"ok":true}` or
//! `{"ok":false,"error":"...","reason":"..."}`; some answers carry more
//! (`state`, `info`). The answer comes after the event loop has carried
//! out the request, so an error (a directory that cannot be read, a
//! prompt that is open) reaches the sender. Requests are read on a
//! background thread and handed to the event loop through a channel, like
//! file changes; the result goes back through another channel. Only
//! `info` (who this kura is, for picking one) is answered by the
//! background thread itself. A `plan` is answered when the user has
//! approved or rejected it (the event loop keeps its [`Responder`]), so
//! its sender waits without a time limit; so is an `ask-edit` of
//! `kura mcp` ([`crate::mcp`], [`crate::ask_edit`]), which gives up by
//! itself. `show` and `annotations` are the other requests of `kura mcp`.

use std::{
    ffi::OsStr,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering},
        mpsc::{self, Sender},
        Arc,
    },
    time::{Duration, SystemTime},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::command::Command;

/// Environment variable with the socket of the kura to send to. kura sets
/// it for the programs it starts.
pub const SOCKET_ENV: &str = "KURA_SOCKET";

/// Longest request or answer line accepted; longer ones are refused (a
/// plan of [`crate::plan::MAX_STEPS`] steps and its answer fit).
const MAX_LINE: usize = 1024 * 1024;

/// How long either side waits for the other to send or receive.
const IO_TIMEOUT: Duration = Duration::from_secs(2);

/// How long a request may wait for the event loop (which is held up while
/// the editor runs). After that it is dropped and answered with an error.
const REPLY_TIMEOUT: Duration = Duration::from_secs(3);

/// Connections served at the same time.
const MAX_CONNECTIONS: usize = 16;

/// Pause after a failed `accept`, so a persistent error does not spin.
const ACCEPT_RETRY: Duration = Duration::from_millis(100);

/// A request sent to a running kura.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Request {
    /// Show `path` in the active pane with the cursor on it.
    Reveal { path: PathBuf },
    /// Move the active pane to the directory `path`.
    Cd { path: PathBuf },
    /// Carry out the action `action` of [`crate::keymap::AI_ACTIONS`],
    /// `count` times for those that take a count.
    Do {
        action: String,
        #[serde(default = "one")]
        count: usize,
    },
    /// Run the external command named `name` (only with `ai = true`).
    Run { name: String },
    /// What the panes show, as far as the AI guard lets an AI see it.
    State,
    /// A plan of file operations ([`crate::plan`]) for the user to
    /// approve. With `wait`, the answer comes once the user has decided.
    Plan {
        plan: Value,
        #[serde(default)]
        wait: bool,
        /// Who sends it, as the sender says (`herdr pane w1:p2`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender: Option<String>,
    },
    /// Who this kura is ([`Info`]); answered without the event loop.
    Info,
    /// `kura mcp` `show`: reveal `path` and preview it (page `page` of a
    /// document, counted from 1; over the whole screen with `fullscreen`).
    Show {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        page: Option<usize>,
        #[serde(default)]
        fullscreen: bool,
    },
    /// `kura mcp` `ask_edit`: ask the user to fill in `path` in the editor.
    /// Answered once the user has decided and closed the editor, with only
    /// `"result": "saved" | "cancelled" | "timeout"` ([`crate::ask_edit`]).
    AskEdit {
        path: PathBuf,
        #[serde(default)]
        message: String,
        /// Seconds the question waits for the user.
        timeout: u64,
    },
    /// `kura mcp` `get_annotations`: the red pen's requests saved since the
    /// last time they were asked for.
    Annotations,
}

fn one() -> usize {
    1
}

/// The largest count of `do`.
pub const MAX_COUNT: usize = 10_000;

/// The longest an `ask_edit` question waits for the user, in seconds.
pub const MAX_ASK_TIMEOUT: u64 = 24 * 60 * 60;

impl Request {
    /// The command that carries out a `reveal` or `cd`.
    pub fn into_command(self) -> Option<Command> {
        match self {
            Request::Reveal { path } => Some(Command::Reveal(path)),
            Request::Cd { path } => Some(Command::ChangeDir(path)),
            _ => None,
        }
    }

    fn path(&self) -> Option<&Path> {
        match self {
            Request::Reveal { path }
            | Request::Cd { path }
            | Request::Show { path, .. }
            | Request::AskEdit { path, .. } => Some(path),
            _ => None,
        }
    }
}

/// Why a request was not carried out: what the sender is told, and a
/// word for programs (`outside`, `denied`, `not_exposed`, ...).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub error: String,
    pub reason: &'static str,
}

impl Failure {
    pub fn new(error: impl Into<String>, reason: &'static str) -> Self {
        Failure {
            error: error.into(),
            reason,
        }
    }
}

/// How the event loop answers a request: what to add to `{"ok":true}`,
/// or why it failed.
pub type Outcome = Result<Map<String, Value>, Failure>;

/// A request waiting for the event loop, with the way back to its sender.
#[derive(Debug)]
pub struct Incoming {
    pub request: Request,
    state: Arc<AtomicU8>,
    reply: Sender<Outcome>,
}

/// [`Incoming::state`]: not yet taken by either side.
const PENDING: u8 = 0;
/// Taken by the event loop, which will answer.
const TAKEN: u8 = 1;
/// Given up by the connection after [`REPLY_TIMEOUT`]; must not be run.
const ABANDONED: u8 = 2;

impl Incoming {
    /// Carry out the request with `run` and send its result back, unless
    /// the sender has already been told that it timed out.
    #[cfg(test)]
    pub fn run(self, run: impl FnOnce(Request) -> Outcome) {
        if let Some((request, responder)) = self.take() {
            responder.send(run(request));
        }
    }

    /// Take the request to carry out, with the way to answer it (now or
    /// later), unless the sender has already been told that it timed out.
    pub fn take(self) -> Option<(Request, Responder)> {
        self.state
            .compare_exchange(PENDING, TAKEN, Ordering::SeqCst, Ordering::SeqCst)
            .ok()?;
        Some((
            self.request,
            Responder {
                reply: Some(self.reply),
            },
        ))
    }
}

/// The way back to the sender of a request taken by the event loop. Once
/// taken, the sender waits for it without a time limit; dropped without an
/// answer (kura quits), it tells the sender so.
#[derive(Debug)]
pub struct Responder {
    reply: Option<Sender<Outcome>>,
}

impl Responder {
    pub fn send(mut self, outcome: Outcome) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(outcome);
        }
    }

    /// A responder whose answer arrives at the receiver (tests).
    #[cfg(test)]
    pub fn channel() -> (Responder, mpsc::Receiver<Outcome>) {
        let (tx, rx) = mpsc::channel();
        (Responder { reply: Some(tx) }, rx)
    }
}

impl Drop for Responder {
    fn drop(&mut self) {
        if let Some(reply) = self.reply.take() {
            let _ = reply.send(Err(Failure::new("kura closed without an answer", "closed")));
        }
    }
}

/// Hand `request` to the event loop and wait for its result, for
/// `reply_timeout` ([`REPLY_TIMEOUT`]) while it is not taken. `None` when
/// the event loop has ended.
fn dispatch<E>(
    request: Request,
    tx: &Sender<E>,
    wrap: fn(Incoming) -> E,
    reply_timeout: Duration,
) -> Option<Outcome> {
    let (reply_tx, reply_rx) = mpsc::channel();
    let state = Arc::new(AtomicU8::new(PENDING));
    let incoming = Incoming {
        request,
        state: Arc::clone(&state),
        reply: reply_tx,
    };
    tx.send(wrap(incoming)).ok()?;
    match reply_rx.recv_timeout(reply_timeout) {
        Ok(result) => Some(result),
        Err(mpsc::RecvTimeoutError::Disconnected) => None,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            if state
                .compare_exchange(PENDING, ABANDONED, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
            {
                Some(Err(Failure::new(
                    "kura is busy (timed out); nothing was done",
                    "busy",
                )))
            } else {
                // The event loop took it just now: its answer is coming.
                reply_rx.recv().ok()
            }
        }
    }
}

/// The answer to one request line.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Why it failed, for programs: `outside`, `denied`, `not_exposed`, ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// What else the answer carries (`state`, `info`, `message`).
    #[serde(flatten)]
    pub data: Map<String, Value>,
}

impl Reply {
    fn from_outcome(outcome: Outcome) -> Self {
        match outcome {
            Ok(data) => Reply {
                ok: true,
                data,
                ..Reply::default()
            },
            Err(f) => Reply::failed(f),
        }
    }

    fn failed(f: Failure) -> Self {
        Reply {
            ok: false,
            error: Some(f.error),
            reason: Some(f.reason.to_string()),
            data: Map::new(),
        }
    }

    /// The error, if it failed.
    pub fn result(&self) -> Result<(), String> {
        if self.ok {
            Ok(())
        } else {
            Err(self
                .error
                .clone()
                .unwrap_or_else(|| "request refused".to_string()))
        }
    }
}

/// Parse one request line. Paths must be absolute (the sender resolves
/// relative ones against its own working directory).
pub fn parse_request(line: &str) -> Result<Request, String> {
    let request: Request =
        serde_json::from_str(line.trim()).map_err(|e| format!("invalid request: {e}"))?;
    if let Some(path) = request.path() {
        if !path.is_absolute() {
            return Err(format!("path must be absolute: {}", path.display()));
        }
    }
    if let Request::Do { count, .. } = &request {
        if !(1..=MAX_COUNT).contains(count) {
            return Err(format!("count must be 1 to {MAX_COUNT}"));
        }
    }
    if let Request::AskEdit { timeout, .. } = &request {
        if !(1..=MAX_ASK_TIMEOUT).contains(timeout) {
            return Err(format!("timeout must be 1 to {MAX_ASK_TIMEOUT} seconds"));
        }
    }
    Ok(request)
}

/// One line of JSON (with the newline) for `value`.
fn json_line<T: Serialize>(value: &T) -> String {
    // Serializing these plain structs cannot fail.
    let mut line = serde_json::to_string(value).unwrap_or_default();
    line.push('\n');
    line
}

/// Read the answer line sent back by kura.
pub fn parse_reply(line: &str) -> Result<Reply, String> {
    serde_json::from_str(line.trim()).map_err(|e| format!("invalid reply from kura: {e}"))
}

/// Directory that holds the sockets: `$XDG_RUNTIME_DIR/kura` when it is set
/// to an absolute path, else `<tmp>/kura-<uid>`.
pub fn socket_dir(xdg_runtime_dir: Option<&OsStr>, tmp: &Path, uid: u32) -> PathBuf {
    match xdg_runtime_dir.map(Path::new) {
        Some(dir) if dir.is_absolute() => dir.join("kura"),
        _ => tmp.join(format!("kura-{uid}")),
    }
}

/// File name of the socket of the kura with process id `pid`.
pub fn socket_name(pid: u32) -> String {
    format!("kura-{pid}.sock")
}

/// Process id from a socket file name made by [`socket_name`].
pub fn parse_socket_name(name: &str) -> Option<u32> {
    let digits = name.strip_prefix("kura-")?.strip_suffix(".sock")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// The socket directory for this user and environment.
fn default_socket_dir() -> PathBuf {
    let xdg = std::env::var_os("XDG_RUNTIME_DIR");
    // SAFETY: geteuid has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    socket_dir(xdg.as_deref(), &std::env::temp_dir(), uid)
}

/// Create the socket directory (mode 0700) if needed and check that it is
/// a real directory that only this user can use.
fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = dir.symlink_metadata()?;
    // SAFETY: geteuid has no preconditions and cannot fail.
    let uid = unsafe { libc::geteuid() };
    if !meta.is_dir() || meta.uid() != uid || meta.permissions().mode() & 0o077 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("not a private directory: {}", dir.display()),
        ));
    }
    Ok(())
}

/// Who a kura is, for `kura msg` to pick one ([`pick`]) and for
/// `kura msg list`: its process id, the herdr pane and workspace and the
/// hc terminal it runs in, and its start folder when the AI guard lets an
/// AI see it ([`Info::dir`], set by the event loop).
#[derive(Debug, Default)]
pub struct Info {
    pub pid: u32,
    pub herdr_pane: Option<String>,
    pub herdr_workspace: Option<String>,
    pub herdr_tab: Option<String>,
    pub hc_terminal: Option<String>,
    pub dir: std::sync::Mutex<Option<PathBuf>>,
    /// Private mode is on ([`crate::human_log`]): `kura mcp` sends nothing
    /// to it. Set by the event loop.
    pub private: AtomicBool,
    /// When the user last pressed a key or used the mouse (ms since the
    /// epoch), for `kura mcp` to pick the kura last used.
    pub last_input_ms: AtomicU64,
}

impl Info {
    /// The kura with process id `pid` in the terminal `vars` describe.
    /// The herdr ids count only inside herdr (`HERDR_ENV=1`), and neither
    /// they nor the Herdr.app terminal inside the terminal of Orca or T3
    /// Code ([`crate::ade::app_terminal`]): there they came down from
    /// where the app was started and name a pane kura is not in.
    pub fn new(pid: u32, vars: &crate::ade::AdeVars) -> Self {
        let set = |v: &Option<String>| {
            v.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        };
        let in_app = crate::ade::app_terminal(vars.term_program.as_deref()).is_some();
        let in_herdr = !in_app && set(&vars.herdr_env).as_deref() == Some("1");
        Info {
            pid,
            herdr_pane: set(&vars.herdr_pane_id).filter(|_| in_herdr),
            herdr_workspace: set(&vars.herdr_workspace_id).filter(|_| in_herdr),
            herdr_tab: set(&vars.herdr_tab_id).filter(|_| in_herdr),
            hc_terminal: set(&vars.hc_terminal_id).filter(|_| !in_app),
            dir: std::sync::Mutex::default(),
            private: AtomicBool::new(false),
            last_input_ms: AtomicU64::new(crate::human_log::now_ms()),
        }
    }

    /// Whether private mode is on.
    pub fn set_private(&self, on: bool) {
        self.private.store(on, Ordering::Relaxed);
    }

    /// The user pressed a key or used the mouse just now.
    pub fn touched(&self) {
        self.last_input_ms
            .store(crate::human_log::now_ms(), Ordering::Relaxed);
    }

    /// Show `dir` as the start folder, or nothing (`None`).
    pub fn set_dir(&self, dir: Option<PathBuf>) {
        if let Ok(mut d) = self.dir.lock() {
            *d = dir;
        }
    }

    /// The fields of the `info` answer.
    pub fn to_json(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("pid".into(), self.pid.into());
        let mut put = |k: &str, v: Option<String>| {
            m.insert(k.into(), v.map_or(Value::Null, Value::String));
        };
        put("herdr_pane", self.herdr_pane.clone());
        put("herdr_workspace", self.herdr_workspace.clone());
        put("herdr_tab", self.herdr_tab.clone());
        put("hc_terminal", self.hc_terminal.clone());
        let dir = self.dir.lock().ok().and_then(|d| d.clone());
        put("dir", dir.map(|d| d.to_string_lossy().into_owned()));
        m.insert(
            "private".into(),
            self.private.load(Ordering::Relaxed).into(),
        );
        m.insert(
            "last_input_ms".into(),
            self.last_input_ms.load(Ordering::Relaxed).into(),
        );
        m
    }
}

/// The socket a running kura listens on. The listening thread hands each
/// request to the event loop; dropping the server removes the socket file.
pub struct Server {
    path: PathBuf,
    /// Removed also when kura is killed (SIGHUP, SIGTERM).
    _removed_if_killed: crate::cleanup::Registered,
}

impl Server {
    /// Listen in the default socket directory (see the module docs) and
    /// put the socket in [`SOCKET_ENV`] for the programs kura starts. On
    /// failure the variable is removed, so that they do not reach the kura
    /// this one was started from. Call before any other thread exists.
    pub fn start<E: Send + 'static>(
        tx: Sender<E>,
        wrap: fn(Incoming) -> E,
        info: Arc<Info>,
    ) -> io::Result<Self> {
        let result = Self::bind_default().map(|(server, listener)| {
            std::env::set_var(SOCKET_ENV, &server.path);
            (server, listener)
        });
        let result = result
            .and_then(|(server, listener)| server.spawn(listener, tx, wrap, info, REPLY_TIMEOUT));
        if result.is_err() {
            std::env::remove_var(SOCKET_ENV);
        }
        result
    }

    fn bind_default() -> io::Result<(Self, UnixListener)> {
        let dir = default_socket_dir();
        ensure_private_dir(&dir)?;
        Self::bind(dir.join(socket_name(std::process::id())))
    }

    /// Listen on `path` (without touching the environment).
    #[cfg(test)]
    pub fn start_at<E: Send + 'static>(
        path: PathBuf,
        tx: Sender<E>,
        wrap: fn(Incoming) -> E,
        info: Arc<Info>,
    ) -> io::Result<Self> {
        Self::start_at_with(path, tx, wrap, info, REPLY_TIMEOUT)
    }

    /// [`Server::start_at`] with requests waiting `reply_timeout` for the
    /// event loop instead of [`REPLY_TIMEOUT`].
    #[cfg(test)]
    pub fn start_at_with<E: Send + 'static>(
        path: PathBuf,
        tx: Sender<E>,
        wrap: fn(Incoming) -> E,
        info: Arc<Info>,
        reply_timeout: Duration,
    ) -> io::Result<Self> {
        let (server, listener) = Self::bind(path)?;
        server.spawn(listener, tx, wrap, info, reply_timeout)
    }

    /// Bind `path`, replacing a socket left there by an earlier process
    /// with the same id.
    fn bind(path: PathBuf) -> io::Result<(Self, UnixListener)> {
        if path
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_socket())
        {
            fs::remove_file(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        let registered = crate::cleanup::remove_on_kill(&path);
        Ok((
            Self {
                path,
                _removed_if_killed: registered,
            },
            listener,
        ))
    }

    /// Answer requests on a background thread, each waiting
    /// `reply_timeout` for the event loop at most. (On failure `self` is
    /// dropped, which removes the socket.)
    fn spawn<E: Send + 'static>(
        self,
        listener: UnixListener,
        tx: Sender<E>,
        wrap: fn(Incoming) -> E,
        info: Arc<Info>,
        reply_timeout: Duration,
    ) -> io::Result<Self> {
        std::thread::Builder::new()
            .name("kura-ipc".into())
            .spawn(move || serve(listener, tx, wrap, info, reply_timeout))?;
        Ok(self)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Accept connections, each answered on a thread of its own so that a
/// client that stays silent does not hold up the others. At most
/// [`MAX_CONNECTIONS`] are served at once; more are closed right away.
fn serve<E: Send + 'static>(
    listener: UnixListener,
    tx: Sender<E>,
    wrap: fn(Incoming) -> E,
    info: Arc<Info>,
    reply_timeout: Duration,
) {
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            std::thread::sleep(ACCEPT_RETRY);
            continue;
        };
        if open.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            open.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let (tx, done, info) = (tx.clone(), Arc::clone(&open), Arc::clone(&info));
        let spawned = std::thread::Builder::new()
            .name("kura-ipc-conn".into())
            .spawn(move || {
                handle_connection(stream, &tx, wrap, &info, reply_timeout);
                done.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            open.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// Answer every request line of one connection.
fn handle_connection<E>(
    stream: UnixStream,
    tx: &Sender<E>,
    wrap: fn(Incoming) -> E,
    info: &Info,
    reply_timeout: Duration,
) {
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_half);
    let mut writer = stream;
    loop {
        // End of input, a timeout or a broken connection.
        let Ok(Some(line)) = read_line(&mut reader) else {
            return;
        };
        let line = match line {
            Line::Text(text) if text.trim().is_empty() => continue,
            Line::Text(text) => text,
            Line::TooLong => {
                let reply = Reply::failed(Failure::new("request too long", "invalid"));
                let _ = writer.write_all(json_line(&reply).as_bytes());
                return;
            }
        };
        let outcome = match parse_request(&line) {
            Ok(Request::Info) => {
                let mut data = Map::new();
                data.insert("info".into(), Value::Object(info.to_json()));
                Ok(data)
            }
            Ok(request) => match dispatch(request, tx, wrap, reply_timeout) {
                Some(outcome) => outcome,
                // The event loop has ended; kura is exiting.
                None => return,
            },
            Err(e) => Err(Failure::new(e, "invalid")),
        };
        let reply = Reply::from_outcome(outcome);
        if writer.write_all(json_line(&reply).as_bytes()).is_err() {
            return;
        }
    }
}

/// A line read by [`read_line`].
#[derive(Debug, PartialEq, Eq)]
enum Line {
    Text(String),
    /// Longer than [`MAX_LINE`] (the rest of the input is not read).
    TooLong,
}

/// Read one line of at most [`MAX_LINE`] bytes; `None` at the end of the
/// input. Invalid UTF-8 is replaced (and then fails to parse as JSON).
fn read_line(reader: &mut impl BufRead) -> io::Result<Option<Line>> {
    let mut buf = Vec::new();
    let n = reader
        .by_ref()
        .take(MAX_LINE as u64 + 1)
        .read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.last() == Some(&b'\n') {
        buf.pop();
    } else if buf.len() > MAX_LINE {
        return Ok(Some(Line::TooLong));
    }
    Ok(Some(Line::Text(String::from_utf8_lossy(&buf).into_owned())))
}

/// Resolve a path given to `kura msg` against the sender's working
/// directory. Only the parent is resolved, so a symbolic link is revealed
/// as itself rather than as its target. The path must exist.
pub fn resolve_path(arg: &Path, cwd: &Path) -> Result<PathBuf, String> {
    let joined = cwd.join(arg);
    let describe = |e: io::Error| format!("{}: {e}", arg.display());
    let resolved = match (joined.parent(), joined.file_name()) {
        (Some(parent), Some(name)) if !matches!(name.to_str(), Some("." | "..")) => {
            let parent = parent.canonicalize().map_err(describe)?;
            parent.join(name)
        }
        // `/`, `..`, `dir/..`: resolve the whole path.
        _ => joined.canonicalize().map_err(describe)?,
    };
    resolved.symlink_metadata().map_err(describe)?;
    if resolved.to_str().is_none() {
        return Err(format!("{}: path is not valid UTF-8", arg.display()));
    }
    Ok(resolved)
}

/// Which kura `kura msg` talks to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The kura at this socket (`--socket`, `KURA_SOCKET`).
    Socket(PathBuf),
    /// The kura in this herdr pane (`--pane`).
    Pane(String),
    /// The kura in this hc terminal (`--terminal`).
    Terminal(String),
    /// Nothing named: chosen by where the sender runs ([`SentFrom`]).
    Auto(SentFrom),
}

/// Where `kura msg` runs, when it does not name the kura.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SentFrom {
    /// Outside herdr and Herdr.app: the most recently started kura.
    Outside,
    /// In herdr (`HERDR_ENV=1`): the kura in this workspace
    /// (`HERDR_WORKSPACE_ID`); none other.
    Herdr { workspace: Option<String> },
    /// In Herdr.app (`HC_TERMINAL_ID`), which has no workspaces: the kura
    /// must be named.
    Hc,
}

/// The [`Target`] of `kura msg`: `--socket`, else `--pane` / `--terminal`,
/// else `KURA_SOCKET` (when not empty), else [`Target::Auto`] for where
/// the sender runs (herdr wins over Herdr.app, as in [`crate::ade`]).
pub fn target(
    socket: Option<&Path>,
    pane: Option<&str>,
    terminal: Option<&str>,
    env_socket: Option<&OsStr>,
    herdr_env: Option<&str>,
    herdr_workspace: Option<&str>,
    hc_terminal: Option<&str>,
) -> Target {
    let set = |v: Option<&str>| v.map(str::trim).filter(|s| !s.is_empty()).map(String::from);
    if let Some(s) = socket {
        return Target::Socket(s.to_path_buf());
    }
    if let Some(p) = set(pane) {
        return Target::Pane(p);
    }
    if let Some(t) = set(terminal) {
        return Target::Terminal(t);
    }
    if let Some(s) = env_socket.filter(|v| !v.is_empty()) {
        return Target::Socket(PathBuf::from(s));
    }
    if set(herdr_env).as_deref() == Some("1") {
        return Target::Auto(SentFrom::Herdr {
            workspace: set(herdr_workspace),
        });
    }
    if set(hc_terminal).is_some() {
        return Target::Auto(SentFrom::Hc);
    }
    Target::Auto(SentFrom::Outside)
}

/// [`target`] from the sender's environment (`var`). Inside the terminal
/// of Orca or T3 Code ([`crate::ade::app_terminal`]) the variables of
/// herdr and Herdr.app are not the sender's own, so it runs
/// [`SentFrom::Outside`].
pub fn target_from_env(
    socket: Option<&Path>,
    pane: Option<&str>,
    terminal: Option<&str>,
    env_socket: Option<&OsStr>,
    var: impl Fn(&str) -> Option<String>,
) -> Target {
    let program = var("TERM_PROGRAM");
    let own = |k: &str| crate::ade::own_var(program.as_deref(), var(k));
    target(
        socket,
        pane,
        terminal,
        env_socket,
        own("HERDR_ENV").as_deref(),
        own("HERDR_WORKSPACE_ID").as_deref(),
        own("HC_TERMINAL_ID").as_deref(),
    )
}

/// Who sends a plan (`kura msg plan`), as the sender's environment
/// (`var`) tells: its herdr pane, else its Herdr.app terminal. Neither
/// inside the terminal of Orca or T3 Code, as in [`target_from_env`].
pub fn plan_sender(var: impl Fn(&str) -> Option<String>) -> Option<String> {
    let program = var("TERM_PROGRAM");
    let own = |k: &str| crate::ade::own_var(program.as_deref(), var(k)).filter(|v| !v.is_empty());
    own("HERDR_PANE_ID")
        .map(|id| format!("herdr pane {id}"))
        .or_else(|| own("HC_TERMINAL_ID").map(|id| format!("hc terminal {id}")))
}

/// A running kura found in the socket directory, with what it said about
/// itself ([`Info`]; `None` for a kura too old to say).
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub socket: PathBuf,
    pub info: Option<Map<String, Value>>,
}

impl Candidate {
    fn field(&self, key: &str) -> Option<&str> {
        self.info.as_ref()?.get(key)?.as_str()
    }

    /// For `kura msg list` and the list of choices: its [`Info`] and
    /// socket.
    pub fn to_json(&self) -> Value {
        let mut m = self.info.clone().unwrap_or_else(|| {
            let mut m = Map::new();
            let pid = self
                .socket
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(parse_socket_name);
            m.insert("pid".into(), pid.map_or(Value::Null, Value::from));
            m
        });
        m.insert(
            "socket".into(),
            Value::String(self.socket.to_string_lossy().into_owned()),
        );
        Value::Object(m)
    }
}

/// Which of the candidates (newest first) a [`Target`] other than
/// [`Target::Socket`] means.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    One(usize),
    /// Several match: none is chosen.
    Ambiguous(Vec<usize>),
    NoMatch,
    /// Kura run, but none where the sender runs: none is chosen.
    NotHere,
}

/// Pick the kura `target` means among `candidates` (newest first).
pub fn pick(candidates: &[Candidate], target: &Target) -> Pick {
    let matching = |key: &str, id: &str| -> Pick {
        let found: Vec<usize> = candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| c.field(key) == Some(id))
            .map(|(i, _)| i)
            .collect();
        match found.len() {
            0 => Pick::NoMatch,
            1 => Pick::One(found[0]),
            _ => Pick::Ambiguous(found),
        }
    };
    let latest = || {
        if candidates.is_empty() {
            Pick::NoMatch
        } else {
            Pick::One(0)
        }
    };
    match target {
        Target::Socket(_) => Pick::NoMatch,
        Target::Pane(id) => matching("herdr_pane", id),
        Target::Terminal(id) => matching("hc_terminal", id),
        Target::Auto(SentFrom::Outside) => latest(),
        _ if candidates.is_empty() => Pick::NoMatch,
        Target::Auto(SentFrom::Herdr {
            workspace: Some(ws),
        }) => match matching("herdr_workspace", ws) {
            Pick::NoMatch => Pick::NotHere,
            other => other,
        },
        Target::Auto(_) => Pick::NotHere,
    }
}

/// Why `kura msg` could not reach a kura (it exits with 2).
#[derive(Clone, Debug, PartialEq)]
pub struct Unreachable {
    pub error: String,
    /// `no_kura`, `ambiguous`, `not_here` or `unreachable`.
    pub reason: &'static str,
    /// The kura to choose from, when it is not clear which is meant.
    pub candidates: Vec<Value>,
}

impl Unreachable {
    fn new(error: impl Into<String>, reason: &'static str) -> Self {
        Unreachable {
            error: error.into(),
            reason,
            candidates: Vec::new(),
        }
    }

    /// The answer `kura msg` prints for it.
    pub fn to_json(&self) -> Value {
        let mut v = serde_json::json!({
            "ok": false,
            "error": self.error,
            "reason": self.reason,
        });
        if !self.candidates.is_empty() {
            v["candidates"] = Value::Array(self.candidates.clone());
        }
        v
    }
}

const NO_KURA: &str = "no running kura found (set KURA_SOCKET or use --socket)";

/// Send `request` to the kura `target` means and wait for its answer.
pub fn send(target: &Target, request: &Request) -> Result<Reply, Unreachable> {
    send_in(&default_socket_dir(), target, request)
}

fn send_in(dir: &Path, target: &Target, request: &Request) -> Result<Reply, Unreachable> {
    let connect = |path: &Path| {
        UnixStream::connect(path).map_err(|e| {
            Unreachable::new(
                format!("cannot connect to {}: {e}", path.display()),
                "unreachable",
            )
        })
    };
    let mut stream = match target {
        Target::Socket(path) => connect(path)?,
        Target::Auto(SentFrom::Outside) => {
            connect_latest(dir).map_err(|e| Unreachable::new(e, "no_kura"))?
        }
        _ => {
            let found = candidates(dir);
            match pick(&found, target) {
                Pick::One(i) => connect(&found[i].socket)?,
                Pick::Ambiguous(all) => {
                    let what = match target {
                        Target::Pane(id) => format!("in herdr pane {id}"),
                        Target::Terminal(id) => format!("in hc terminal {id}"),
                        _ => "in this herdr workspace".into(),
                    };
                    return Err(Unreachable {
                        error: format!(
                            "several kura run {what}; choose one with --pane, --terminal or --socket (see kura msg list)"
                        ),
                        reason: "ambiguous",
                        candidates: all.iter().map(|&i| found[i].to_json()).collect(),
                    });
                }
                Pick::NoMatch => {
                    let error = match target {
                        Target::Pane(id) => format!("no kura found in herdr pane {id}"),
                        Target::Terminal(id) => format!("no kura found in hc terminal {id}"),
                        _ => NO_KURA.into(),
                    };
                    return Err(Unreachable::new(error, "no_kura"));
                }
                Pick::NotHere => {
                    let error = match target {
                        Target::Auto(SentFrom::Hc) => "kura msg runs in Herdr.app: name the kura with --terminal, --pane or --socket (see kura msg list)",
                        _ => "no kura runs in this herdr workspace: name one with --pane, --terminal or --socket (see kura msg list)",
                    };
                    return Err(Unreachable {
                        error: error.into(),
                        reason: "not_here",
                        candidates: found.iter().map(Candidate::to_json).collect(),
                    });
                }
            }
        }
    };
    exchange(&mut stream, request).map_err(|e| Unreachable::new(e, "unreachable"))
}

/// Send one request on `stream` and read the answer.
fn exchange(stream: &mut UnixStream, request: &Request) -> Result<Reply, String> {
    let io_err = |e: io::Error| format!("cannot talk to kura: {e}");
    // A plan and a question are answered once the user has decided (a
    // question gives up by itself: [`crate::ask_edit`]).
    let waits = matches!(
        request,
        Request::Plan { wait: true, .. } | Request::AskEdit { .. }
    );
    let timeout = (!waits).then_some(REPLY_TIMEOUT + IO_TIMEOUT);
    stream.set_read_timeout(timeout).map_err(io_err)?;
    stream.set_write_timeout(Some(IO_TIMEOUT)).map_err(io_err)?;
    stream
        .write_all(json_line(request).as_bytes())
        .map_err(io_err)?;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let mut reply = String::new();
    BufReader::new(stream.take(MAX_LINE as u64))
        .read_line(&mut reply)
        .map_err(io_err)?;
    if reply.is_empty() {
        return Err("kura closed the connection without answering".into());
    }
    parse_reply(&reply)
}

/// The kura sockets in `dir`, newest first.
fn sockets(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut sockets: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|e| e.file_name().to_str().and_then(parse_socket_name).is_some())
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some((meta.modified().ok()?, e.path()))
        })
        .collect();
    sockets.sort_by_key(|s| std::cmp::Reverse(s.0));
    sockets.into_iter().map(|(_, p)| p).collect()
}

/// Connect to `path`; a socket that refuses connections (left by a kura
/// that was killed) is removed.
fn connect_live(path: &Path) -> Option<UnixStream> {
    match UnixStream::connect(path) {
        Ok(stream) => Some(stream),
        Err(e) => {
            if e.kind() == io::ErrorKind::ConnectionRefused {
                let _ = fs::remove_file(path);
            }
            None
        }
    }
}

/// Every kura in `dir` that answers, newest first, with what it says
/// about itself.
fn candidates(dir: &Path) -> Vec<Candidate> {
    sockets(dir)
        .into_iter()
        .filter_map(|socket| {
            let mut stream = connect_live(&socket)?;
            let info = exchange(&mut stream, &Request::Info)
                .ok()
                .filter(|r| r.ok)
                .and_then(|mut r| match r.data.remove("info") {
                    Some(Value::Object(m)) => Some(m),
                    _ => None,
                });
            Some(Candidate { socket, info })
        })
        .collect()
}

/// `kura msg list`: every running kura of this user, newest first.
pub fn list() -> Vec<Candidate> {
    candidates(&default_socket_dir())
}

/// Every kura in `dir` that answers (`kura mcp`, whose tests use a
/// directory of their own); `None` for the default directory.
pub fn candidates_in(dir: Option<&Path>) -> Vec<Candidate> {
    match dir {
        Some(dir) => candidates(dir),
        None => list(),
    }
}

/// Send `request` to the kura listening on `socket` and wait for its
/// answer.
pub fn send_socket(socket: &Path, request: &Request) -> Result<Reply, String> {
    let mut stream = UnixStream::connect(socket)
        .map_err(|e| format!("cannot connect to {}: {e}", socket.display()))?;
    exchange(&mut stream, request)
}

/// Connect to the most recently started kura in `dir` that still answers.
/// Sockets that refuse connections (left by a kura that was killed) are
/// removed on the way.
fn connect_latest(dir: &Path) -> Result<UnixStream, String> {
    sockets(dir)
        .iter()
        .find_map(|p| connect_live(p))
        .ok_or_else(|| NO_KURA.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn requests_parse_from_one_json_object_per_line() {
        assert_eq!(
            parse_request(r#"{"cmd":"reveal","path":"/a/b.txt"}"#),
            Ok(Request::Reveal {
                path: PathBuf::from("/a/b.txt")
            })
        );
        assert_eq!(
            parse_request(" {\"cmd\":\"cd\",\"path\":\"/tmp\"}\r\n"),
            Ok(Request::Cd {
                path: PathBuf::from("/tmp")
            })
        );
        // Paths are any JSON string (spaces, newlines, non-ASCII).
        assert_eq!(
            parse_request(r#"{"cmd":"reveal","path":"/a b/\n/日本語"}"#),
            Ok(Request::Reveal {
                path: PathBuf::from("/a b/\n/日本語")
            })
        );
    }

    #[test]
    fn do_run_state_and_info_parse() {
        assert_eq!(
            parse_request(r#"{"cmd":"do","action":"move_down"}"#),
            Ok(Request::Do {
                action: "move_down".into(),
                count: 1
            })
        );
        assert_eq!(
            parse_request(r#"{"cmd":"do","action":"move_up","count":5}"#),
            Ok(Request::Do {
                action: "move_up".into(),
                count: 5
            })
        );
        assert_eq!(
            parse_request(r#"{"cmd":"run","name":"Zip"}"#),
            Ok(Request::Run { name: "Zip".into() })
        );
        assert_eq!(parse_request(r#"{"cmd":"state"}"#), Ok(Request::State));
        assert_eq!(parse_request(r#"{"cmd":"info"}"#), Ok(Request::Info));
        for line in [
            r#"{"cmd":"do"}"#,
            r#"{"cmd":"do","action":"move_down","count":0}"#,
            r#"{"cmd":"do","action":"move_down","count":10001}"#,
            r#"{"cmd":"do","action":"move_down","count":-1}"#,
            r#"{"cmd":"run"}"#,
            r#"{"cmd":"run","name":"Zip","path":"/"}"#,
        ] {
            assert!(parse_request(line).is_err(), "{line}");
        }
        let line = json_line(&Request::Do {
            action: "go_top".into(),
            count: 2,
        });
        assert_eq!(line, "{\"cmd\":\"do\",\"action\":\"go_top\",\"count\":2}\n");
    }

    #[test]
    fn bad_requests_are_errors() {
        for line in [
            "",
            "reveal /a",
            "{}",
            r#"{"cmd":"rm","path":"/a"}"#,
            r#"{"cmd":"reveal"}"#,
            r#"{"cmd":"reveal","path":1}"#,
            r#"{"cmd":"reveal","path":"/a","extra":true}"#,
            r#"{"cmd":"reveal","path":"/a"} trailing"#,
            r#"[{"cmd":"reveal","path":"/a"}]"#,
        ] {
            assert!(parse_request(line).is_err(), "{line:?}");
        }
        assert_eq!(
            parse_request(r#"{"cmd":"cd","path":"rel/dir"}"#),
            Err("path must be absolute: rel/dir".to_string())
        );
    }

    #[test]
    fn requests_round_trip_and_map_to_commands() {
        let reveal = Request::Reveal {
            path: PathBuf::from("/x/y"),
        };
        let line = json_line(&reveal);
        assert_eq!(line, "{\"cmd\":\"reveal\",\"path\":\"/x/y\"}\n");
        assert_eq!(parse_request(&line), Ok(reveal.clone()));
        assert_eq!(
            reveal.into_command(),
            Some(Command::Reveal(PathBuf::from("/x/y")))
        );
        let cd = Request::Cd {
            path: PathBuf::from("/x"),
        };
        assert_eq!(
            cd.into_command(),
            Some(Command::ChangeDir(PathBuf::from("/x")))
        );
        assert_eq!(Request::State.into_command(), None);
    }

    #[test]
    fn replies() {
        let ok = Reply::from_outcome(Ok(Map::new()));
        assert_eq!(json_line(&ok), "{\"ok\":true}\n");
        assert_eq!(parse_reply("{\"ok\":true}\n").unwrap().result(), Ok(()));
        let err = Reply::from_outcome(Err(Failure::new("nope", "denied")));
        assert_eq!(
            json_line(&err),
            "{\"ok\":false,\"error\":\"nope\",\"reason\":\"denied\"}\n"
        );
        let back = parse_reply(&json_line(&err)).unwrap();
        assert_eq!(back.result(), Err("nope".into()));
        assert_eq!(back.reason.as_deref(), Some("denied"));
        assert_eq!(
            parse_reply("{\"ok\":false}").unwrap().result(),
            Err("request refused".into())
        );
        assert!(parse_reply("garbage").is_err());
        // More fields go next to `ok`.
        let mut data = Map::new();
        data.insert("state".into(), serde_json::json!({"mode": "filer"}));
        let line = json_line(&Reply::from_outcome(Ok(data)));
        assert_eq!(line, "{\"ok\":true,\"state\":{\"mode\":\"filer\"}}\n");
        assert_eq!(
            parse_reply(&line).unwrap().data["state"]["mode"],
            Value::from("filer")
        );
    }

    #[test]
    fn socket_dir_prefers_xdg_runtime_dir() {
        let tmp = Path::new("/tmp");
        assert_eq!(
            socket_dir(Some(OsStr::new("/run/user/501")), tmp, 501),
            PathBuf::from("/run/user/501/kura")
        );
        assert_eq!(socket_dir(None, tmp, 501), PathBuf::from("/tmp/kura-501"));
        // Empty or relative values are ignored, as the XDG spec says.
        assert_eq!(
            socket_dir(Some(OsStr::new("")), tmp, 7),
            PathBuf::from("/tmp/kura-7")
        );
        assert_eq!(
            socket_dir(Some(OsStr::new("run")), tmp, 7),
            PathBuf::from("/tmp/kura-7")
        );
    }

    #[test]
    fn socket_names_carry_the_pid() {
        assert_eq!(socket_name(4242), "kura-4242.sock");
        assert_eq!(parse_socket_name("kura-4242.sock"), Some(4242));
        for name in [
            "kura-.sock",
            "kura-12",
            "kura-+1.sock",
            "kura-1a.sock",
            "other-1.sock",
            "kura-99999999999.sock",
        ] {
            assert_eq!(parse_socket_name(name), None, "{name}");
        }
    }

    #[test]
    fn target_order_socket_pane_env_workspace() {
        let flag = Path::new("/f.sock");
        let env = OsStr::new("/e.sock");
        let t = |socket, pane, terminal, env, herdr, ws, hc| {
            target(socket, pane, terminal, env, herdr, ws, hc)
        };
        assert_eq!(
            t(Some(flag), Some("p1"), None, Some(env), None, None, None),
            Target::Socket(flag.to_path_buf())
        );
        assert_eq!(
            t(None, Some("p1"), None, Some(env), None, None, None),
            Target::Pane("p1".into())
        );
        assert_eq!(
            t(None, None, Some("t1"), Some(env), None, None, None),
            Target::Terminal("t1".into())
        );
        assert_eq!(
            t(None, None, None, Some(env), Some("1"), Some("w"), Some("t")),
            Target::Socket(PathBuf::from(env))
        );
        let herdr = |ws: Option<&str>| {
            Target::Auto(SentFrom::Herdr {
                workspace: ws.map(String::from),
            })
        };
        assert_eq!(
            t(
                None,
                None,
                None,
                Some(OsStr::new("")),
                Some("1"),
                Some("w"),
                None
            ),
            herdr(Some("w"))
        );
        // herdr wins over Herdr.app (herdr running inside an hc terminal).
        assert_eq!(
            t(None, None, None, None, Some("1"), None, Some("t")),
            herdr(None)
        );
        assert_eq!(
            t(None, None, None, None, None, Some("w"), Some("t")),
            Target::Auto(SentFrom::Hc)
        );
        assert_eq!(
            t(None, Some(" "), None, None, None, Some("w"), Some(" ")),
            Target::Auto(SentFrom::Outside)
        );
    }

    #[test]
    fn kura_msg_in_orca_or_t3_code_does_not_go_by_inherited_herdr() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(name, _)| *name == k)
                    .map(|(_, v)| v.to_string())
            }
        };
        let auto = |pairs| target_from_env(None, None, None, None, env(pairs));
        let herdr = &[
            ("HERDR_ENV", "1"),
            ("HERDR_WORKSPACE_ID", "w1"),
            ("HERDR_PANE_ID", "p1"),
        ];
        assert_eq!(
            auto(herdr),
            Target::Auto(SentFrom::Herdr {
                workspace: Some("w1".into())
            })
        );
        assert_eq!(plan_sender(env(herdr)).as_deref(), Some("herdr pane p1"));
        let hc = &[("HC_TERMINAL_ID", "t7")];
        assert_eq!(auto(hc), Target::Auto(SentFrom::Hc));
        assert_eq!(plan_sender(env(hc)).as_deref(), Some("hc terminal t7"));
        // Handed down by the app from where it was started.
        for inside in [
            &[
                ("TERM_PROGRAM", "Orca"),
                ("HERDR_ENV", "1"),
                ("HERDR_WORKSPACE_ID", "w1"),
                ("HERDR_PANE_ID", "p1"),
                ("HC_TERMINAL_ID", "t7"),
            ],
            &[
                ("TERM_PROGRAM", "t3code"),
                ("HERDR_ENV", "1"),
                ("HERDR_WORKSPACE_ID", "w1"),
                ("HERDR_PANE_ID", "p1"),
                ("HC_TERMINAL_ID", "t7"),
            ],
        ] {
            assert_eq!(auto(inside), Target::Auto(SentFrom::Outside));
            assert_eq!(plan_sender(env(inside)), None);
            // Naming the kura still works there.
            assert_eq!(
                target_from_env(None, Some("p9"), None, None, env(inside)),
                Target::Pane("p9".into())
            );
        }
    }

    fn cand(n: u32, pane: Option<&str>, ws: Option<&str>, term: Option<&str>) -> Candidate {
        let info = Info {
            pid: n,
            herdr_pane: pane.map(String::from),
            herdr_workspace: ws.map(String::from),
            hc_terminal: term.map(String::from),
            ..Info::default()
        };
        Candidate {
            socket: PathBuf::from(format!("/s/kura-{n}.sock")),
            info: Some(info.to_json()),
        }
    }

    #[test]
    fn pick_by_pane_terminal_and_workspace() {
        let all = vec![
            cand(3, Some("p3"), Some("w1"), None),
            cand(2, Some("p2"), Some("w2"), Some("t2")),
            cand(1, Some("p1"), Some("w1"), None),
            // A kura too old to say who it is.
            Candidate {
                socket: PathBuf::from("/s/kura-9.sock"),
                info: None,
            },
        ];
        assert_eq!(pick(&all, &Target::Pane("p2".into())), Pick::One(1));
        assert_eq!(pick(&all, &Target::Pane("p9".into())), Pick::NoMatch);
        assert_eq!(pick(&all, &Target::Terminal("t2".into())), Pick::One(1));
        assert_eq!(pick(&all, &Target::Terminal("t1".into())), Pick::NoMatch);
        let herdr = |ws: Option<&str>| {
            Target::Auto(SentFrom::Herdr {
                workspace: ws.map(String::from),
            })
        };
        // Several in the sender's workspace: none is chosen.
        assert_eq!(pick(&all, &herdr(Some("w1"))), Pick::Ambiguous(vec![0, 2]));
        assert_eq!(pick(&all, &herdr(Some("w2"))), Pick::One(1));
        // None there: none is chosen either (not the most recent one).
        assert_eq!(pick(&all, &herdr(Some("w9"))), Pick::NotHere);
        assert_eq!(pick(&all, &herdr(None)), Pick::NotHere);
        // Herdr.app has no workspaces: the kura must be named.
        assert_eq!(pick(&all, &Target::Auto(SentFrom::Hc)), Pick::NotHere);
        // Outside both: the most recent one.
        assert_eq!(pick(&all, &Target::Auto(SentFrom::Outside)), Pick::One(0));
        for sender in [
            SentFrom::Outside,
            SentFrom::Hc,
            SentFrom::Herdr { workspace: None },
        ] {
            assert_eq!(pick(&[], &Target::Auto(sender)), Pick::NoMatch);
        }
        // The same pane twice (should not happen): not chosen either.
        let twice = vec![
            cand(1, Some("p"), None, None),
            cand(2, Some("p"), None, None),
        ];
        assert_eq!(
            pick(&twice, &Target::Pane("p".into())),
            Pick::Ambiguous(vec![0, 1])
        );
        assert_eq!(all[3].to_json()["pid"], Value::from(9));
        assert_eq!(all[0].to_json()["socket"], Value::from("/s/kura-3.sock"));
    }

    #[test]
    fn info_counts_herdr_ids_only_inside_herdr() {
        let vars = crate::ade::AdeVars {
            herdr_env: Some("1".into()),
            herdr_pane_id: Some("p1".into()),
            herdr_workspace_id: Some("w1".into()),
            hc_terminal_id: Some(" t1 ".into()),
            ..Default::default()
        };
        let info = Info::new(7, &vars);
        assert_eq!(info.herdr_pane.as_deref(), Some("p1"));
        assert_eq!(info.hc_terminal.as_deref(), Some("t1"));
        let info = Info::new(
            7,
            &crate::ade::AdeVars {
                herdr_env: None,
                ..vars
            },
        );
        assert_eq!(info.herdr_pane, None);
        assert_eq!(info.herdr_workspace, None);
        // Orca and T3 Code hand these down from where they were started:
        // the kura in their terminal is in none of those panes.
        for program in ["Orca", "t3code"] {
            let info = Info::new(
                7,
                &crate::ade::AdeVars {
                    term_program: Some(program.into()),
                    herdr_env: Some("1".into()),
                    herdr_pane_id: Some("p1".into()),
                    herdr_workspace_id: Some("w1".into()),
                    herdr_tab_id: Some("t1".into()),
                    hc_terminal_id: Some("t1".into()),
                    ..Default::default()
                },
            );
            assert_eq!(info.herdr_pane, None, "{program}");
            assert_eq!(info.herdr_workspace, None, "{program}");
            assert_eq!(info.herdr_tab, None, "{program}");
            assert_eq!(info.hc_terminal, None, "{program}");
        }
        assert_eq!(info.to_json()["dir"], Value::Null);
        info.set_dir(Some("/p".into()));
        assert_eq!(info.to_json()["dir"], Value::from("/p"));
        assert_eq!(info.to_json()["pid"], Value::from(7));
    }

    #[test]
    fn read_line_limits_the_length() {
        let mut input = Cursor::new(b"one\ntwo".to_vec());
        assert_eq!(
            read_line(&mut input).unwrap(),
            Some(Line::Text("one".into()))
        );
        assert_eq!(
            read_line(&mut input).unwrap(),
            Some(Line::Text("two".into()))
        );
        assert_eq!(read_line(&mut input).unwrap(), None);

        let exact = "x".repeat(MAX_LINE);
        let mut input = Cursor::new(format!("{exact}\n").into_bytes());
        assert_eq!(read_line(&mut input).unwrap(), Some(Line::Text(exact)));

        let mut input = Cursor::new(vec![b'x'; MAX_LINE + 10]);
        assert_eq!(read_line(&mut input).unwrap(), Some(Line::TooLong));

        let mut input = Cursor::new(vec![0xff, b'\n']);
        assert_eq!(
            read_line(&mut input).unwrap(),
            Some(Line::Text("\u{fffd}".into()))
        );
    }

    #[test]
    fn resolve_path_is_absolute_and_keeps_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub/f.txt"), "x").unwrap();
        std::os::unix::fs::symlink(root.join("sub/f.txt"), root.join("link")).unwrap();
        let sub = root.join("sub");

        assert_eq!(
            resolve_path(Path::new("f.txt"), &sub).unwrap(),
            sub.join("f.txt")
        );
        assert_eq!(
            resolve_path(Path::new("./f.txt"), &sub).unwrap(),
            sub.join("f.txt")
        );
        assert_eq!(
            resolve_path(Path::new("../link"), &sub).unwrap(),
            root.join("link")
        );
        assert_eq!(resolve_path(Path::new(".."), &sub).unwrap(), root);
        assert_eq!(resolve_path(Path::new("."), &sub).unwrap(), sub);
        assert_eq!(
            resolve_path(&sub.join("f.txt"), Path::new("/")).unwrap(),
            sub.join("f.txt")
        );
        assert_eq!(
            resolve_path(Path::new("/"), &sub).unwrap(),
            PathBuf::from("/")
        );
        assert!(resolve_path(Path::new("missing"), &sub).is_err());
        assert!(resolve_path(Path::new("nodir/f"), &sub).is_err());
    }

    /// A socket path in a new short directory (see
    /// [`crate::test_socket::short_dir`]); `None` where that is not allowed.
    fn short_socket(tag: &str) -> Option<(tempfile::TempDir, PathBuf)> {
        let dir = crate::test_socket::short_dir("kura-t-")?;
        let path = dir.path().join(format!("{tag}.sock"));
        Some((dir, path))
    }

    /// Send to the socket at `path`; kura's error as text.
    fn send_to(path: &Path, req: &Request) -> Result<(), String> {
        send(&Target::Socket(path.to_path_buf()), req)
            .map_err(|e| e.error)?
            .result()
    }

    /// Stand-in for the event loop: records each request and refuses
    /// `cd /refuse`.
    fn answer_requests(rx: mpsc::Receiver<Incoming>) -> mpsc::Receiver<Request> {
        let (seen_tx, seen) = mpsc::channel();
        std::thread::spawn(move || {
            for incoming in rx {
                let seen_tx = seen_tx.clone();
                incoming.run(|request| {
                    let refuse = request
                        == Request::Cd {
                            path: "/refuse".into(),
                        };
                    let _ = seen_tx.send(request);
                    if refuse {
                        Err(Failure::new("refused", "denied"))
                    } else {
                        Ok(Map::new())
                    }
                });
            }
        });
        seen
    }

    #[test]
    fn server_answers_with_the_result_and_removes_its_socket() {
        let Some((_dir, path)) = short_socket("srv") else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        let Some(server) =
            crate::test_socket::bound(Server::start_at(path.clone(), tx, |r| r, Arc::default()))
        else {
            return;
        };
        let seen = answer_requests(rx);
        assert!(path.exists());

        let req = Request::Reveal {
            path: PathBuf::from("/a/b"),
        };
        assert_eq!(send_to(&path, &req), Ok(()));
        assert_eq!(seen.recv_timeout(IO_TIMEOUT), Ok(req));

        // The event loop's error reaches the sender.
        let refused = Request::Cd {
            path: "/refuse".into(),
        };
        assert_eq!(send_to(&path, &refused), Err("refused".into()));
        assert_eq!(seen.recv_timeout(IO_TIMEOUT), Ok(refused));

        // Bad input is answered with an error and does not stop the server.
        let mut raw = UnixStream::connect(&path).unwrap();
        raw.write_all(b"\nnot json\n{\"cmd\":\"cd\",\"path\":\"/\"}\n")
            .unwrap();
        raw.shutdown(std::net::Shutdown::Write).unwrap();
        let mut answers = String::new();
        raw.read_to_string(&mut answers).unwrap();
        let lines: Vec<&str> = answers.lines().collect();
        assert_eq!(lines.len(), 2, "{answers}");
        let bad = parse_reply(lines[0]).unwrap();
        assert!(bad.result().is_err());
        assert_eq!(bad.reason.as_deref(), Some("invalid"));
        assert_eq!(parse_reply(lines[1]).unwrap().result(), Ok(()));
        assert_eq!(
            seen.recv_timeout(IO_TIMEOUT),
            Ok(Request::Cd { path: "/".into() })
        );

        // A line that never ends is cut off.
        let mut raw = UnixStream::connect(&path).unwrap();
        raw.write_all(&vec![b'x'; MAX_LINE + 1]).unwrap();
        let mut answer = String::new();
        BufReader::new(&raw).read_line(&mut answer).unwrap();
        assert_eq!(
            parse_reply(&answer).unwrap().result(),
            Err("request too long".into())
        );

        // A client that connects and says nothing does not hold up others.
        let _idle = UnixStream::connect(&path).unwrap();
        let req = Request::Cd { path: "/x".into() };
        assert_eq!(send_to(&path, &req), Ok(()));
        assert_eq!(seen.recv_timeout(IO_TIMEOUT), Ok(req));

        // `info` is answered without the event loop.
        let mut stream = UnixStream::connect(&path).unwrap();
        let reply = exchange(&mut stream, &Request::Info).unwrap();
        assert!(reply.ok);
        assert_eq!(reply.data["info"]["pid"], Value::from(0));
        // So is it by the way `kura msg` looks for a kura.
        let found = candidates(path.parent().unwrap());
        assert!(found.is_empty(), "not named kura-<pid>.sock");

        assert!(seen.try_recv().is_err());
        drop(server);
        assert!(!path.exists());
    }

    #[test]
    fn a_request_the_loop_does_not_take_in_time_is_dropped() {
        let Some((_dir, path)) = short_socket("busy") else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        // Far shorter than the sender's own wait (REPLY_TIMEOUT +
        // IO_TIMEOUT): the answer is kura's, not a cut connection.
        let reply_timeout = Duration::from_millis(300);
        let Some(_server) = crate::test_socket::bound(Server::start_at_with(
            path.clone(),
            tx,
            |r| r,
            Arc::default(),
            reply_timeout,
        )) else {
            return;
        };
        let req = Request::Cd { path: "/".into() };
        let err = send_to(&path, &req).unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        // When the loop gets to it, it is not carried out any more.
        let incoming = rx.recv_timeout(IO_TIMEOUT).unwrap();
        let mut ran = false;
        incoming.run(|_| {
            ran = true;
            Ok(Map::new())
        });
        assert!(!ran);
    }

    #[test]
    fn sending_to_a_missing_socket_fails() {
        let path = PathBuf::from("/nonexistent/kura-test.sock");
        let req = Request::Cd { path: "/".into() };
        let err = send(&Target::Socket(path), &req).unwrap_err();
        assert_eq!(err.reason, "unreachable");
    }

    /// Wait until `path` refuses connections. A listener that was just
    /// dropped can still accept for a moment: a process that another test
    /// spawns at the same time may inherit its descriptor (on macOS the
    /// close-on-exec flag is set only after `socket()`, and a fork in
    /// between keeps it open until the child exits). Once refused, it stays
    /// dead.
    fn wait_until_refused(path: &Path) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            match UnixStream::connect(path) {
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => return,
                // Accepted by an inherited copy; the probe is closed here.
                Ok(_) => {}
                Err(e) => panic!("cannot probe {}: {e}", path.display()),
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{} still accepts connections",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn latest_skips_and_removes_dead_sockets() {
        let Some(tmp) = crate::test_socket::short_dir("kura-t-") else {
            return;
        };
        let dir = tmp.path().join("d");
        ensure_private_dir(&dir).unwrap();
        assert!(connect_latest(&dir).is_err());

        let (tx, rx) = mpsc::channel();
        let live = Server::start_at(dir.join(socket_name(1)), tx, |r| r, Arc::default());
        let Some(live) = crate::test_socket::bound(live) else {
            return;
        };
        // A socket whose listener is gone (as after `kill -9`), newer.
        std::thread::sleep(Duration::from_millis(20));
        let dead_path = dir.join(socket_name(2));
        drop(UnixListener::bind(&dead_path).unwrap());
        wait_until_refused(&dead_path);
        // Files with other names are left alone.
        fs::write(dir.join("notes.txt"), "").unwrap();

        let mut stream = connect_latest(&dir).unwrap();
        stream
            .write_all(b"{\"cmd\":\"cd\",\"path\":\"/\"}\n")
            .unwrap();
        assert_eq!(
            rx.recv_timeout(IO_TIMEOUT).map(|i: Incoming| i.request),
            Ok(Request::Cd { path: "/".into() })
        );
        assert!(!dead_path.exists());
        assert!(dir.join("notes.txt").exists());

        drop(live);
    }

    #[test]
    fn requests_go_to_the_kura_in_the_pane_or_workspace() {
        let Some(tmp) = crate::test_socket::short_dir("kura-t-") else {
            return;
        };
        let dir = tmp.path().join("d");
        ensure_private_dir(&dir).unwrap();
        let start = |pid: u32, pane: &str| {
            let info = Info {
                pid,
                herdr_pane: Some(pane.into()),
                herdr_workspace: Some("w1".into()),
                ..Info::default()
            };
            let (tx, rx) = mpsc::channel();
            let server = Server::start_at(dir.join(socket_name(pid)), tx, |r| r, Arc::new(info));
            crate::test_socket::bound(server).map(|s| (s, answer_requests(rx)))
        };
        let Some((_one, seen_one)) = start(1, "p1") else {
            return;
        };
        std::thread::sleep(Duration::from_millis(20));
        let Some((_two, seen_two)) = start(2, "p2") else {
            return;
        };
        let req = Request::State;

        let reply = send_in(&dir, &Target::Pane("p1".into()), &req).unwrap();
        assert!(reply.ok);
        assert_eq!(seen_one.recv_timeout(IO_TIMEOUT), Ok(Request::State));
        assert!(seen_two.try_recv().is_err());

        // Both run in the sender's workspace: neither is chosen.
        let auto = Target::Auto(SentFrom::Herdr {
            workspace: Some("w1".into()),
        });
        let err = send_in(&dir, &auto, &req).unwrap_err();
        assert_eq!(err.reason, "ambiguous");
        assert_eq!(err.candidates.len(), 2);
        assert_eq!(err.to_json()["candidates"][0]["herdr_pane"], "p2");
        // From another workspace or Herdr.app: none is chosen.
        for sender in [
            SentFrom::Herdr {
                workspace: Some("w9".into()),
            },
            SentFrom::Hc,
        ] {
            let err = send_in(&dir, &Target::Auto(sender), &req).unwrap_err();
            assert_eq!(err.reason, "not_here");
            assert_eq!(err.candidates.len(), 2);
        }
        // Outside both: the most recent one.
        let outside = Target::Auto(SentFrom::Outside);
        assert!(send_in(&dir, &outside, &req).unwrap().ok);
        assert_eq!(seen_two.recv_timeout(IO_TIMEOUT), Ok(Request::State));

        let err = send_in(&dir, &Target::Pane("p9".into()), &req).unwrap_err();
        assert_eq!(err.reason, "no_kura");
        assert!(err.error.contains("p9"), "{}", err.error);
        assert_eq!(candidates(&dir).len(), 2);
    }

    #[test]
    fn socket_dir_must_be_private() {
        let Some(tmp) = crate::test_socket::short_dir("kura-t-") else {
            return;
        };
        let dir = tmp.path().join("d");
        ensure_private_dir(&dir).unwrap();
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(ensure_private_dir(&dir).is_err());
    }
}
