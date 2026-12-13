//! ADE integration: talk to the agent terminal kura runs in.
//!
//! - **herdr** (TUI): `HERDR_ENV=1` and `HERDR_SOCKET_PATH`. Requests go to
//!   the socket as NDJSON (one JSON object per line, answered by one line
//!   with the same `id`); see [`HerdrClient`].
//! - **herdr-core** (Herdr.app, `hc`): `HC_TERMINAL_ID`. Detected, but `Y`
//!   still uses the clipboard: `hc send` always presses Enter and `hc keys`
//!   only takes named keys (no `@`, no non-ASCII), so text cannot be put in
//!   an agent's input without submitting it.
//! - **tmux**: `TMUX` and `TMUX_PANE`; see [`tmux`].
//! - **Rex**: `REX_BLOCK`; see [`rex`].
//! - None of them: the clipboard ([`crate::clipboard`]).
//! - **Orca** and **T3 Code** (`TERM_PROGRAM`, see [`app_terminal`]): the
//!   clipboard too, and they are looked at first. Their terminals are not
//!   panes of herdr, Herdr.app or tmux, but hand down the variables of the
//!   one they were started from; going by those, `Y` would type into a
//!   pane outside the app.
//!
//! Each ADE that kura can type into is a [`Sink`]: it lists the agents,
//! says where kura sits ([`Location`]) and types text into an agent's
//! input. What only some ADEs can do (follow the agents' status, zoom
//! kura's pane, ...) is asked with [`Sink::supports`] / [`Ade::supports`].
//! A new ADE adds a variant to [`Ade`], a branch to [`detect`] and a
//! [`Sink`]; `Y`, the red pen and `W` then work with it.
//!
//! The environment is read once at start ([`Ade::from_env`]) and kept in
//! [`crate::app::AgentLinks::ade`]; tests build apps with [`Ade::None`],
//! so they never reach a real terminal.

pub mod rex;
mod sends;
pub mod tmux;
pub use rex::RexEnv;
pub use sends::Sends;
pub use tmux::TmuxEnv;

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

use crate::i18n::{tt, Tr};

use crate::actions::target_paths;
use crate::app::App;
use crate::clipboard::{self, format_at_paths};
use crate::mode::Mode;

/// How long one socket request may take (each of connect / write / read),
/// so a stuck herdr cannot freeze kura.
pub const HERDR_TIMEOUT: Duration = Duration::from_secs(1);

/// The agent terminal kura runs in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Ade {
    /// Not inside a known agent terminal.
    #[default]
    None,
    /// TUI herdr, reached over its socket.
    Herdr(HerdrEnv),
    /// Herdr.app / herdr-core (`hc`).
    HerdrCore { terminal_id: String },
    /// A tmux pane, reached with the `tmux` command.
    Tmux(TmuxEnv),
    /// A Rex block, reached with the `rex` command.
    Rex(RexEnv),
}

/// Where kura sits in an ADE; `None` where it is not known.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Location {
    /// kura's own pane id: never a send target.
    pub pane: Option<String>,
    /// Targets are limited to this workspace (herdr) or session (tmux);
    /// Rex only lists kura's session.
    pub workspace: Option<String>,
    /// Agents in this tab (herdr) or window (tmux, Rex) are listed first.
    pub tab: Option<String>,
}

/// What some ADEs can do and others cannot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    /// Type text into an agent's input without pressing Enter (`Y`, the
    /// red pen). Without it they copy to the clipboard.
    SendText,
    /// Tell when an agent finishes its work (`[agent] on_done`,
    /// [`crate::agent_events`]).
    DoneEvents,
    /// Zoom kura's pane for the full-screen preview (`[preview]
    /// pane_zoom`, [`crate::fullscreen`]).
    PaneZoom,
    /// Show the agents working in each worktree (`W`,
    /// [`crate::worktrees`]).
    WorktreeAgents,
}

/// Why `Y` does not type into agent panes it found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// tmux `synchronize-panes` is on: the keys would also reach the other
    /// panes of the window (kura's own among them, where they would be
    /// read as kura's keys).
    Synchronized,
    /// The pane is in a mode (tmux copy mode, ...) that would take the
    /// text as keys of its own.
    InMode,
}

impl Refusal {
    /// The reason for the status line.
    pub fn text(self) -> Tr {
        match self {
            Refusal::Synchronized => Tr::new(
                "the panes are synchronized (synchronize-panes)",
                "ペインが同期している (synchronize-panes)",
            ),
            Refusal::InMode => Tr::new(
                "the agent pane is in a mode (copy mode, …)",
                "エージェントのペインがモードの中 (コピーモードなど)",
            ),
        }
    }
}

/// What [`Sink::targets`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Targets {
    /// The agents `Y` may send to, in the order to offer them.
    pub agents: Vec<Agent>,
    /// Why agent panes were left out, if any were.
    pub refused: Option<Refusal>,
}

/// What [`Sink::survey`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Survey {
    /// Every agent found.
    pub agents: Vec<Agent>,
    /// Panes that could not be asked in time: there may be agents among
    /// them.
    pub unasked: usize,
}

/// Tells a search on a background thread that its answer is no longer
/// waited for (the worktree list was closed or read again): it may end
/// early, with any result.
pub type Stopped<'a> = &'a (dyn Fn() -> bool + Sync);

/// An ADE that kura can list agents in and type into.
///
/// Each call talks to the ADE and waits for it, bounded by a short time
/// limit. Unless [`Sink::background`] says otherwise, `Y` makes these calls
/// on a background thread ([`Sends`]), so a slow ADE never holds up the
/// screen. `W` always asks on a background thread
/// ([`crate::worktrees::AgentsLoad`]).
pub trait Sink: Send {
    /// Where kura sits, as far as the environment tells.
    fn location(&self) -> Location;
    /// Whether this ADE can do `feature`.
    fn supports(&self, feature: Feature) -> bool;
    /// Every agent the ADE knows, unfiltered.
    fn agents(&self) -> Result<Vec<Agent>, String>;
    /// [`Sink::agents`] for `W`, with how many panes ran out of time
    /// before they were asked (none where one call lists them all). An
    /// ADE that asks many times ends early once `stopped` says so.
    fn survey(&self, _stopped: Stopped<'_>) -> Result<Survey, String> {
        Ok(Survey {
            agents: self.agents()?,
            unasked: 0,
        })
    }
    /// The agents `Y` may send to: by default [`targets_at`] over
    /// [`Sink::agents`] and [`Sink::location`].
    fn targets(&self) -> Result<Targets, String> {
        Ok(Targets {
            agents: targets_at(self.agents()?, &self.location()),
            refused: None,
        })
    }
    /// Type `text` into `agent`'s input without pressing Enter.
    fn send_text(&self, agent: &Agent, text: &str) -> Result<(), String>;
    /// `KURA_SEND_CONFIRM=always`: ask for the target even when there is
    /// only one.
    fn send_confirm_always(&self) -> bool;
    /// Whether `Y` calls this ADE on a background thread (the default:
    /// commands such as `tmux` may be slow to start).
    fn background(&self) -> bool {
        true
    }
}

impl Sink for HerdrEnv {
    fn location(&self) -> Location {
        Location {
            pane: self.pane_id.clone(),
            workspace: self.workspace_id.clone(),
            tab: self.tab_id.clone(),
        }
    }

    fn supports(&self, feature: Feature) -> bool {
        match feature {
            Feature::SendText | Feature::DoneEvents | Feature::WorktreeAgents => true,
            // kura never zooms a pane it is not sure is its own.
            Feature::PaneZoom => self.pane_id.is_some(),
        }
    }

    fn agents(&self) -> Result<Vec<Agent>, String> {
        HerdrClient::new(&self.socket).agent_list()
    }

    fn send_text(&self, agent: &Agent, text: &str) -> Result<(), String> {
        HerdrClient::new(&self.socket).send_text(&agent.pane_id, text)
    }

    fn send_confirm_always(&self) -> bool {
        self.send_confirm_always
    }

    /// herdr answers on its socket at once (each request is bounded by
    /// [`HERDR_TIMEOUT`]); kept on the event loop as before.
    fn background(&self) -> bool {
        false
    }
}

/// Where kura sits in herdr.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HerdrEnv {
    /// `HERDR_SOCKET_PATH`.
    pub socket: PathBuf,
    /// `HERDR_PANE_ID`: kura's own pane, never a send target.
    pub pane_id: Option<String>,
    /// `HERDR_WORKSPACE_ID`: targets are limited to this workspace.
    pub workspace_id: Option<String>,
    /// `HERDR_TAB_ID`: agents in this tab are listed first.
    pub tab_id: Option<String>,
    /// `KURA_SEND_CONFIRM=always`: ask for the target even when there is
    /// only one.
    pub send_confirm_always: bool,
}

/// An app with terminals of its own that kura has no way to type into
/// an agent of (`Y` copies to the clipboard there; the agents reach kura
/// with `kura mcp`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppTerminal {
    /// Orca (`TERM_PROGRAM=Orca`).
    Orca,
    /// T3 Code (`TERM_PROGRAM=t3code`).
    T3Code,
}

/// The app whose terminal `TERM_PROGRAM` names, if it is one kura knows.
///
/// Inside one, the variables of herdr, Herdr.app and tmux say nothing
/// about where kura (or an agent) sits: the app's terminal is not a pane
/// of theirs, and the variables only came down from where the app was
/// started. A multiplexer started inside the app's terminal sets
/// `TERM_PROGRAM` itself (tmux: `tmux`), so it is still found. That also
/// means a tmux inside the app's terminal, with the app started from a
/// herdr pane, is taken for herdr: nothing tells it apart from tmux
/// inside herdr.
///
/// The name is compared without its surrounding blanks and without
/// regard to case.
pub fn app_terminal(term_program: Option<&str>) -> Option<AppTerminal> {
    let name = term_program?.trim();
    if name.eq_ignore_ascii_case("Orca") {
        Some(AppTerminal::Orca)
    } else if name.eq_ignore_ascii_case("t3code") {
        Some(AppTerminal::T3Code)
    } else {
        None
    }
}

/// `value` of a variable of herdr or Herdr.app, as far as it says where
/// this process sits: nothing inside the terminal of Orca or T3 Code
/// ([`app_terminal`]).
pub fn own_var(term_program: Option<&str>, value: Option<String>) -> Option<String> {
    value.filter(|_| app_terminal(term_program).is_none())
}

/// The environment variables that decide [`Ade`].
#[derive(Debug, Default, Clone)]
pub struct AdeVars {
    pub herdr_env: Option<String>,
    pub herdr_socket: Option<String>,
    pub herdr_pane_id: Option<String>,
    pub herdr_workspace_id: Option<String>,
    pub herdr_tab_id: Option<String>,
    pub hc_terminal_id: Option<String>,
    pub tmux: Option<String>,
    pub tmux_pane: Option<String>,
    pub rex_block: Option<String>,
    pub rex_server: Option<String>,
    pub rex_bin_dir: Option<String>,
    /// `TERM_PROGRAM`: the terminal kura runs in, where it says so. Orca
    /// and T3 Code are known by it ([`app_terminal`]), and it tells a Rex
    /// block from a terminal started in one ([`inherited_rex`]).
    pub term_program: Option<String>,
    pub send_confirm: Option<String>,
    /// Whether `TMUX_PANE` is the terminal kura runs in (its tty), when
    /// that was asked ([`Ade::from_env`]); `None`: not asked or unknown.
    pub tmux_pane_is_kuras: Option<bool>,
}

impl AdeVars {
    pub fn current() -> Self {
        let var = |k: &str| std::env::var(k).ok();
        AdeVars {
            herdr_env: var("HERDR_ENV"),
            herdr_socket: var("HERDR_SOCKET_PATH"),
            herdr_pane_id: var("HERDR_PANE_ID"),
            herdr_workspace_id: var("HERDR_WORKSPACE_ID"),
            herdr_tab_id: var("HERDR_TAB_ID"),
            hc_terminal_id: var("HC_TERMINAL_ID"),
            tmux: var("TMUX"),
            tmux_pane: var("TMUX_PANE"),
            rex_block: var("REX_BLOCK"),
            rex_server: var("REX_SERVER"),
            rex_bin_dir: var("REX_BIN_DIR"),
            term_program: var("TERM_PROGRAM"),
            send_confirm: crate::config::env_or("KURA_SEND_CONFIRM"),
            tmux_pane_is_kuras: None,
        }
    }
}

/// Decide the agent terminal from the environment variables.
///
/// Inside the terminal of Orca or T3 Code ([`app_terminal`]) it is
/// [`Ade::None`], whatever else is set: `Y` goes to the clipboard, not to
/// a pane outside the app.
///
/// Otherwise the first that applies wins: TUI herdr, then herdr-core, then
/// tmux, then Rex.
/// TUI herdr wins over herdr-core: when both are set, herdr runs inside an
/// `hc` terminal and kura sits in one of herdr's panes. tmux comes after
/// them, so a `TMUX` inherited from where herdr or Herdr.app was started
/// changes nothing for them; tmux needs both `TMUX` and `TMUX_PANE`. One
/// exception: in Herdr.app, tmux wins when `TMUX_PANE` is known to be the
/// terminal kura runs in (`tmux_pane_is_kuras`: tmux runs inside the `hc`
/// terminal, and kura in one of its panes). Rex comes last: it is the
/// outermost terminal, so herdr, Herdr.app or tmux started in one of its
/// blocks keep `REX_BLOCK` and still win. Other terminals started from a
/// Rex block (an editor's built-in terminal, another ADE) hand `REX_BLOCK`
/// down as well, so Rex is not used where `TERM_PROGRAM` names another
/// terminal ([`inherited_rex`]). Empty values count as unset.
pub fn detect(vars: &AdeVars) -> Ade {
    fn set(v: &Option<String>) -> Option<String> {
        v.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
    }
    if app_terminal(vars.term_program.as_deref()).is_some() {
        return Ade::None;
    }
    if cfg!(unix) && set(&vars.herdr_env).as_deref() == Some("1") {
        if let Some(socket) = set(&vars.herdr_socket) {
            return Ade::Herdr(HerdrEnv {
                socket: PathBuf::from(socket),
                pane_id: set(&vars.herdr_pane_id),
                workspace_id: set(&vars.herdr_workspace_id),
                tab_id: set(&vars.herdr_tab_id),
                send_confirm_always: send_confirm_always(vars.send_confirm.as_deref()),
            });
        }
    }
    let tmux = cfg!(unix)
        .then(|| {
            tmux::detect(
                set(&vars.tmux).as_deref(),
                set(&vars.tmux_pane).as_deref(),
                send_confirm_always(vars.send_confirm.as_deref()),
            )
        })
        .flatten();
    if let Some(terminal_id) = set(&vars.hc_terminal_id) {
        return match tmux {
            Some(env) if vars.tmux_pane_is_kuras == Some(true) => Ade::Tmux(env),
            _ => Ade::HerdrCore { terminal_id },
        };
    }
    if let Some(env) = tmux {
        return Ade::Tmux(env);
    }
    if inherited_rex(set(&vars.term_program).as_deref()) {
        return Ade::None;
    }
    cfg!(unix)
        .then(|| {
            rex::detect(
                set(&vars.rex_block).as_deref(),
                set(&vars.rex_server).as_deref(),
                set(&vars.rex_bin_dir).as_deref(),
                send_confirm_always(vars.send_confirm.as_deref()),
            )
        })
        .flatten()
        .map_or(Ade::None, Ade::Rex)
}

/// Whether `REX_BLOCK` was only handed down to another terminal: Rex sets
/// `TERM_PROGRAM=rex` in its blocks, and a terminal started from one (Orca,
/// T3 Code, VS Code, ...) sets its own name. There kura is not in the Rex
/// block, and `Y` must not type into the agents of the Rex session around
/// it. Without `TERM_PROGRAM` nothing says so, and `REX_BLOCK` is believed.
pub fn inherited_rex(term_program: Option<&str>) -> bool {
    term_program.is_some_and(|t| !t.trim().eq_ignore_ascii_case("rex"))
}

/// `KURA_SEND_CONFIRM`: only `always` (surrounding blanks aside) turns the
/// confirmation on; unset or any other value keeps the default.
pub fn send_confirm_always(value: Option<&str>) -> bool {
    value.map(str::trim) == Some("always")
}

/// Whether `Y` asks for the target in a dialog: always with several
/// targets, and with one only when `KURA_SEND_CONFIRM=always`. Without a
/// target there is nothing to ask (`Y` falls back to the clipboard).
pub fn opens_target_dialog(targets: usize, confirm_always: bool) -> bool {
    targets > 1 || (targets == 1 && confirm_always)
}

impl Ade {
    /// Detect from the process environment.
    pub fn from_env() -> Self {
        let mut vars = AdeVars::current();
        // Only where it decides something: tmux inside Herdr.app.
        if vars.hc_terminal_id.is_some() && vars.tmux.is_some() {
            vars.tmux_pane_is_kuras = tmux::pane_is_kuras(&vars);
        }
        detect(&vars)
    }

    /// The ADE as a [`Sink`]; `None` where kura cannot type into agents
    /// (outside an ADE, and in Herdr.app: see the module doc).
    pub fn sink(&self) -> Option<Box<dyn Sink>> {
        match self {
            Ade::None | Ade::HerdrCore { .. } => None,
            Ade::Herdr(env) => Some(Box::new(env.clone())),
            Ade::Tmux(env) => Some(Box::new(env.clone())),
            Ade::Rex(env) => Some(Box::new(env.clone())),
        }
    }

    /// Whether the ADE kura runs in can do `feature`. Herdr.app has no
    /// [`Sink`] but follows its agents and lists them for `W` with `hc`.
    pub fn supports(&self, feature: Feature) -> bool {
        match self {
            Ade::HerdrCore { .. } => {
                matches!(feature, Feature::DoneEvents | Feature::WorktreeAgents)
            }
            _ => self.sink().is_some_and(|s| s.supports(feature)),
        }
    }
}

/// An agent pane that `@path` references can be sent to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    pub pane_id: String,
    pub workspace_id: String,
    pub tab_id: String,
    /// Agent kind for display (`claude`, `codex`, ...).
    #[expect(
        clippy::struct_field_names,
        reason = "the agent kind, as herdr names it"
    )]
    pub agent: Option<String>,
    /// Name given to the agent, if any.
    pub name: Option<String>,
    /// The agent's working directory: `@path` is made relative to it.
    pub cwd: Option<PathBuf>,
}

impl Agent {
    /// Parse one entry of `agent.list`. `None` without a pane id.
    fn from_json(v: &Value) -> Option<Self> {
        let s = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
        Some(Agent {
            pane_id: s("pane_id")?,
            workspace_id: s("workspace_id").unwrap_or_default(),
            tab_id: s("tab_id").unwrap_or_default(),
            agent: s("display_agent").or_else(|| s("agent")),
            name: s("name"),
            cwd: s("cwd").map(PathBuf::from),
        })
    }

    /// One line for the target dialog and the status line.
    pub fn label(&self) -> String {
        if self.is_claude_ide() {
            return "Claude Code (/ide)".to_string();
        }
        let kind = self.agent.as_deref().unwrap_or("agent");
        // Rex's block ids are long: their end is shown.
        let id = rex::short_id(&self.pane_id);
        // The names come from the ADE, where anyone may set them.
        let label = match &self.name {
            Some(name) if name != kind => format!("{kind} \"{name}\" ({id})"),
            _ => format!("{kind} ({id})"),
        };
        crate::archive::shown(&label)
    }

    /// The target that stands for Claude Code connected with `/ide`
    /// ([`crate::claude_ide`]), asked about with `send_confirm`.
    pub fn claude_ide() -> Agent {
        Agent {
            pane_id: CLAUDE_IDE_TARGET.to_string(),
            workspace_id: String::new(),
            tab_id: String::new(),
            agent: Some("Claude Code".to_string()),
            name: None,
            cwd: None,
        }
    }

    /// Whether this is [`Agent::claude_ide`] (no herdr pane id looks so).
    pub fn is_claude_ide(&self) -> bool {
        self.pane_id == CLAUDE_IDE_TARGET
    }

    /// Short name for result messages.
    fn short_name(&self) -> &str {
        self.name
            .as_deref()
            .or(self.agent.as_deref())
            .unwrap_or(&self.pane_id)
    }
}

/// Send targets among the listed agents in herdr ([`targets_at`]).
#[cfg(test)]
pub fn send_targets(agents: Vec<Agent>, env: &HerdrEnv) -> Vec<Agent> {
    targets_at(agents, &env.location())
}

/// Send targets among the listed agents: not kura's own pane, only in
/// kura's workspace (when known), agents in kura's tab first.
pub fn targets_at(agents: Vec<Agent>, here: &Location) -> Vec<Agent> {
    let mut targets: Vec<Agent> = agents
        .into_iter()
        .filter(|a| here.pane.as_deref() != Some(a.pane_id.as_str()))
        .filter(|a| {
            here.workspace
                .as_deref()
                .is_none_or(|w| w == a.workspace_id)
        })
        .collect();
    // Stable: keeps the ADE's order within each group.
    targets.sort_by_key(|a| here.tab.as_deref() != Some(a.tab_id.as_str()));
    targets
}

/// The text typed into the agent's input: `@path` references relative to
/// `base`, then a space so the next word does not stick to the last path.
pub fn send_text(paths: &[PathBuf], base: &Path) -> String {
    format!("{} ", format_at_paths(paths, base, clipboard::path_style()))
}

/// A connection-per-request client for the herdr socket API.
///
/// [`HerdrClient::request`] is generic, so other features (worktrees, ...)
/// can send their own methods.
pub struct HerdrClient {
    socket: PathBuf,
    timeout: Duration,
}

impl HerdrClient {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self::with_timeout(socket, HERDR_TIMEOUT)
    }

    pub fn with_timeout(socket: impl Into<PathBuf>, timeout: Duration) -> Self {
        Self {
            socket: socket.into(),
            timeout,
        }
    }

    /// Send one request and return its `result`. An error response becomes
    /// its message; a stuck server fails after the timeout.
    #[cfg(unix)]
    pub fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::Instant;

        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let id = format!("kura-{}", NEXT_ID.fetch_add(1, Ordering::Relaxed));
        let io_err = |e: std::io::Error| match e.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => {
                "herdr did not respond".to_string()
            }
            _ => format!("herdr: {e}"),
        };

        let stream = UnixStream::connect(&self.socket).map_err(io_err)?;
        // Both timeouts before the request: herdr may answer and close at
        // once, and macOS then refuses socket options with EINVAL although
        // the reply is already buffered.
        stream
            .set_write_timeout(Some(self.timeout))
            .map_err(io_err)?;
        stream
            .set_read_timeout(Some(self.timeout))
            .map_err(io_err)?;
        let mut line = json!({ "id": id, "method": method, "params": params }).to_string();
        line.push('\n');
        (&stream).write_all(line.as_bytes()).map_err(io_err)?;

        // Lines for other ids are skipped until the deadline.
        let deadline = Instant::now() + self.timeout;
        let mut reader = BufReader::new(&stream);
        loop {
            if Instant::now() >= deadline {
                return Err("herdr did not respond".into());
            }
            let mut buf = String::new();
            if reader.read_line(&mut buf).map_err(io_err)? == 0 {
                return Err("herdr closed the connection".into());
            }
            let Ok(resp) = serde_json::from_str::<Value>(&buf) else {
                continue;
            };
            if resp.get("id").and_then(Value::as_str) != Some(id.as_str()) {
                continue;
            }
            if let Some(err) = resp.get("error") {
                let msg = err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                return Err(format!("herdr: {msg}"));
            }
            return resp
                .get("result")
                .cloned()
                .ok_or_else(|| "herdr: response without result".to_string());
        }
    }

    #[cfg(not(unix))]
    pub fn request(&self, _method: &str, _params: Value) -> Result<Value, String> {
        Err("herdr sockets need a Unix system".into())
    }

    /// `agent.list`: every agent pane herdr knows.
    pub fn agent_list(&self) -> Result<Vec<Agent>, String> {
        let result = self.request("agent.list", json!({}))?;
        let agents = result
            .get("agents")
            .and_then(Value::as_array)
            .ok_or("herdr: unexpected agent.list result")?;
        Ok(agents.iter().filter_map(Agent::from_json).collect())
    }

    /// `pane.send_text`: type `text` into the pane without pressing Enter.
    pub fn send_text(&self, pane_id: &str, text: &str) -> Result<(), String> {
        self.request(
            "pane.send_text",
            json!({ "pane_id": pane_id, "text": text }),
        )
        .map(|_| ())
    }
}

/// Said when `Y` hands over a path that `[ai] deny` or Claude Code's
/// `Read` rules deny.
pub const DENIED_WARNING: Tr = Tr::new(
    "includes a path denied to AI ([ai] deny / Claude Code)",
    "AI に禁じられた path を含む ([ai] deny / Claude Code)",
);

/// The pane id of [`Agent::claude_ide`]: herdr's ids are `w1:p2` and alike.
const CLAUDE_IDE_TARGET: &str = "(claude-ide)";

/// `Y`: send the marked entries (or the cursor entry) as `@path`
/// references to an agent pane in herdr, tmux or Rex ([`Sink`]); elsewhere copy
/// them to the clipboard. With several agents a dialog asks which one.
/// With `[agent] claude_ide` and Claude Code connected, they go to it as
/// `@` mentions instead ([`crate::claude_ide`]).
pub fn send_at_paths(app: &mut App) {
    let paths = target_paths(app);
    match app.agent.claude_ide_route() {
        // `send_confirm = "always"`: asked first, like an agent pane.
        crate::claude_ide::Route::Ide
            if !paths.is_empty() && app.agent.claude_ide.as_ref().is_some_and(|i| i.confirm) =>
        {
            let back = Box::new(std::mem::replace(&mut app.mode, Mode::Filer));
            app.mode = Mode::SendTarget {
                targets: vec![Agent::claude_ide()],
                selected: 0,
                paths,
                request: None,
                back,
            };
        }
        crate::claude_ide::Route::Ide => crate::claude_ide::send_paths(app, &paths),
        crate::claude_ide::Route::Usual { waiting } => {
            // The note below goes on what this `Y` said, not on an
            // older message.
            app.message = None;
            send_or_copy(app, paths, None, false);
            if waiting && matches!(app.mode, Mode::Filer | Mode::Changes { .. }) {
                if let Some(m) = app.message.as_mut() {
                    let note = crate::claude_ide::NOT_CONNECTED;
                    m.text = format!("{} ({})", m.text, note.get());
                    m.en = format!("{} ({})", m.en, note.en);
                }
            }
        }
    }
}

/// The red pen saved `image`: ask an agent to fix what is marked on it,
/// with the numbered `notes`, like `Y` sends a path (the same dialog,
/// `KURA_SEND_CONFIRM` and AI guard checks); outside herdr the request is
/// copied. `denied`: the marked-up file is denied to AI, so the image is
/// treated as such even where it was saved.
pub fn send_request(app: &mut App, image: PathBuf, notes: Vec<String>, denied: bool) {
    send_or_copy(app, vec![image], Some(notes), denied);
}

/// The text typed into an agent whose working directory is `base`:
/// `@path` references, or the red pen's request for the one path.
fn payload_text(paths: &[PathBuf], request: Option<&[String]>, base: &Path) -> String {
    match (request, paths) {
        (Some(notes), [image]) => {
            let at = clipboard::format_at_path(image, base, clipboard::path_style());
            crate::annotate::request_text(&at, notes, crate::i18n::is_ja())
        }
        _ => send_text(paths, base),
    }
}

/// Copy what would be sent, and say so.
fn copy_payload(app: &mut App, paths: &[PathBuf], request: Option<&[String]>) -> bool {
    match request {
        None => clipboard::copy_paths(app, paths),
        Some(_) => {
            let text = payload_text(paths, request, &app.launch_dir);
            let done = clipboard::copy_text_for(app, text.trim_end());
            if done {
                app.notify_info(Tr::new(
                    "Copied the request with the marked-up image",
                    "書き込んだ画像と指示をコピー",
                ));
            }
            done
        }
    }
}

fn send_or_copy(app: &mut App, paths: Vec<PathBuf>, request: Option<Vec<String>>, denied: bool) {
    let denied = denied || paths.iter().any(|p| app.guard.policy.denied(p).is_some());
    let (w_en, w_ja) = (DENIED_WARNING.en, DENIED_WARNING.ja);
    let Some(sink) = app
        .agent
        .ade
        .sink()
        .filter(|s| s.supports(Feature::SendText))
    else {
        if !paths.is_empty() && copy_payload(app, &paths, request.as_deref()) && denied {
            let n = paths.len();
            app.notify_error(tt!(
                "Copied {n} path(s); {w_en}",
                "{n} 件の @path をコピー; {w_ja}"
            ));
        }
        return;
    };
    if paths.is_empty() {
        return;
    }
    // One at a time: a second `Y` while the first is still typing would
    // type the paths twice (the first one's reply is not waited for).
    if sink.background() && app.agent.ade_sends.busy() {
        app.notify_info(Tr::new(
            "Still sending to the agent: try again when it is done",
            "エージェントへ送っている: 終わってからもう一度",
        ));
        return;
    }
    let ask = Ask {
        paths,
        request,
        denied,
        pane: app.active,
    };
    if sink.background() {
        sends::spawn(app, move || sends::Reply::Targets {
            found: sink.targets(),
            confirm_always: sink.send_confirm_always(),
            ask,
        });
    } else {
        let found = sink.targets();
        let confirm_always = sink.send_confirm_always();
        on_targets(app, found, confirm_always, ask, false);
    }
}

/// What `Y` (or the red pen) asked to send, while the targets are looked
/// for.
#[derive(Debug)]
struct Ask {
    paths: Vec<PathBuf>,
    request: Option<Vec<String>>,
    denied: bool,
    /// The pane `Y` was pressed in.
    pane: crate::mode::PaneType,
}

/// The targets were found: send, ask which one, or copy.
/// `late`: they came from a background thread, after other keys may have
/// opened a prompt.
fn on_targets(
    app: &mut App,
    found: Result<Targets, String>,
    confirm_always: bool,
    ask: Ask,
    late: bool,
) {
    let (w_en, w_ja) = (DENIED_WARNING.en, DENIED_WARNING.ja);
    let Ask {
        paths,
        request,
        denied,
        pane,
    } = ask;
    let Targets {
        agents: mut targets,
        refused,
    } = match found {
        Ok(targets) => targets,
        Err(e) => {
            app.notify_error(tt!("Send failed: {e}", "送れなかった: {e}"));
            return;
        }
    };
    // A path denied to AI is never sent without asking.
    if opens_target_dialog(targets.len(), confirm_always || denied) {
        // A prompt opened meanwhile keeps the keys: no dialog over it.
        if late && app.prompt_open() {
            app.notify_error(Tr::new(
                "Not sent: finish the open prompt, then press Y again",
                "送らなかった: 開いている入力を終えてから、もう一度 Y を押す",
            ));
            return;
        }
        if denied {
            app.notify_error(tt!(
                "Send to which agent? {w_en}",
                "どのエージェントに送る? {w_ja}"
            ));
        }
        let back = Box::new(std::mem::replace(&mut app.mode, Mode::Filer));
        app.mode = Mode::SendTarget {
            targets,
            selected: 0,
            paths,
            request,
            back,
        };
    } else if targets.is_empty() {
        if copy_payload(app, &paths, request.as_deref()) {
            let n = paths.len();
            if let Some(why) = refused {
                let Tr { en, ja } = why.text();
                let (d_en, d_ja) = if denied {
                    (format!("; {w_en}"), format!("; {w_ja}"))
                } else {
                    (String::new(), String::new())
                };
                app.notify_error(tt!(
                    "Not typed: {en}; copied {n} path(s){d_en}",
                    "入力しなかった: {ja}; {n} 件の @path をコピー{d_ja}"
                ));
            } else if denied {
                app.notify_error(tt!(
                    "No agent pane found; copied {n} path(s); {w_en}",
                    "エージェントのペインがない; {n} 件の @path をコピー; {w_ja}"
                ));
            } else {
                app.notify_info(tt!(
                    "No agent pane found; copied {n} path(s)",
                    "エージェントのペインがない; {n} 件の @path をコピー"
                ));
            }
        }
    } else if let Some(sink) = app.agent.ade.sink() {
        send_to(app, sink, targets.remove(0), paths, request, pane);
    }
}

/// Enter in the target dialog: send to the highlighted agent.
pub fn confirm_send_target(app: &mut App) {
    let Mode::SendTarget {
        mut targets,
        selected,
        paths,
        request,
        back,
    } = std::mem::replace(&mut app.mode, Mode::Filer)
    else {
        return;
    };
    app.mode = *back;
    if targets.get(selected).is_some_and(Agent::is_claude_ide) {
        crate::claude_ide::send_paths(app, &paths);
        return;
    }
    if selected >= targets.len() {
        return;
    }
    let agent = targets.swap_remove(selected);
    let Some(sink) = app.agent.ade.sink() else {
        return;
    };
    // The dialog came up in the pane `Y` was pressed in.
    let pane = app.active;
    send_to(app, sink, agent, paths, request, pane);
}

fn send_to(
    app: &mut App,
    sink: Box<dyn Sink>,
    agent: Agent,
    paths: Vec<PathBuf>,
    request: Option<Vec<String>>,
    pane: crate::mode::PaneType,
) {
    let base = agent
        .cwd
        .as_deref()
        .unwrap_or(&app.launch_dir)
        .to_path_buf();
    let text = payload_text(&paths, request.as_deref(), &base);
    let sent = Sent {
        to: agent.short_name().to_string(),
        paths,
        request: request.is_some(),
        pane,
    };
    if sink.background() {
        sends::spawn(app, move || sends::Reply::Sent {
            result: sink.send_text(&agent, &text),
            sent,
        });
    } else {
        let result = sink.send_text(&agent, &text);
        on_sent(app, result, &sent, false);
    }
}

/// What was typed into an agent, for the message.
#[derive(Debug)]
struct Sent {
    /// The agent's short name.
    to: String,
    paths: Vec<PathBuf>,
    /// The red pen's request rather than `@path` references.
    request: bool,
    /// The pane the paths were marked in, as `Tab` may move away meanwhile.
    pane: crate::mode::PaneType,
}

/// The text was typed (or not): say so, and unmark what was sent.
/// `late`: from a background thread, after the panes may have moved, so
/// only the sent paths are unmarked.
fn on_sent(app: &mut App, result: Result<(), String>, sent: &Sent, late: bool) {
    if let Err(e) = result {
        app.notify_error(tt!("Send failed: {e}", "送れなかった: {e}"));
        return;
    }
    let to = &sent.to;
    if sent.request {
        app.notify_info(tt!(
            "Sent the marked-up image to {to}",
            "書き込んだ画像を {to} へ送った"
        ));
        return;
    }
    if !late {
        crate::actions::clear_sent_marks(app);
    } else if !matches!(app.mode, Mode::Changes { .. }) {
        let pane = match sent.pane {
            crate::mode::PaneType::Left => &mut app.left,
            crate::mode::PaneType::Right => &mut app.right,
        };
        pane.marked.retain(|p| !sent.paths.contains(p));
    }
    let n = sent.paths.len();
    app.notify_info(tt!(
        "Sent {n} path(s) to {to}",
        "{n} 件の @path を {to} へ送った"
    ));
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> AdeVars {
        let get = |k: &str| {
            pairs
                .iter()
                .find(|(name, _)| *name == k)
                .map(|(_, v)| v.to_string())
        };
        AdeVars {
            herdr_env: get("HERDR_ENV"),
            herdr_socket: get("HERDR_SOCKET_PATH"),
            herdr_pane_id: get("HERDR_PANE_ID"),
            herdr_workspace_id: get("HERDR_WORKSPACE_ID"),
            herdr_tab_id: get("HERDR_TAB_ID"),
            hc_terminal_id: get("HC_TERMINAL_ID"),
            tmux: get("TMUX"),
            tmux_pane: get("TMUX_PANE"),
            rex_block: get("REX_BLOCK"),
            rex_server: get("REX_SERVER"),
            rex_bin_dir: get("REX_BIN_DIR"),
            term_program: get("TERM_PROGRAM"),
            send_confirm: get("KURA_SEND_CONFIRM"),
            tmux_pane_is_kuras: None,
        }
    }

    #[test]
    fn detects_tui_herdr() {
        let ade = detect(&vars(&[
            ("HERDR_ENV", "1"),
            ("HERDR_SOCKET_PATH", "/s/herdr.sock"),
            ("HERDR_PANE_ID", "w1:p1"),
            ("HERDR_WORKSPACE_ID", "w1"),
            ("HERDR_TAB_ID", "w1:t1"),
        ]));
        assert_eq!(
            ade,
            Ade::Herdr(HerdrEnv {
                socket: PathBuf::from("/s/herdr.sock"),
                pane_id: Some("w1:p1".into()),
                workspace_id: Some("w1".into()),
                tab_id: Some("w1:t1".into()),
                send_confirm_always: false,
            })
        );
    }

    #[test]
    fn send_confirm_always_needs_the_value_always() {
        assert!(send_confirm_always(Some("always")));
        assert!(send_confirm_always(Some(" always\n")));
        for other in [None, Some(""), Some("never"), Some("1"), Some("yes")] {
            assert!(!send_confirm_always(other), "{other:?}");
        }
        let env = |pairs: &[(&str, &str)]| match detect(&vars(pairs)) {
            Ade::Herdr(env) => env.send_confirm_always,
            other => panic!("{other:?}"),
        };
        let herdr = [("HERDR_ENV", "1"), ("HERDR_SOCKET_PATH", "/s")];
        assert!(!env(&herdr));
        assert!(env(&[herdr[0], herdr[1], ("KURA_SEND_CONFIRM", "always")]));
        assert!(!env(&[herdr[0], herdr[1], ("KURA_SEND_CONFIRM", "once")]));
    }

    #[test]
    fn target_dialog_opens_for_several_or_when_always() {
        assert!(!opens_target_dialog(0, false));
        assert!(!opens_target_dialog(1, false));
        assert!(opens_target_dialog(2, false));
        // No target: the clipboard fallback, never an empty dialog.
        assert!(!opens_target_dialog(0, true));
        assert!(opens_target_dialog(1, true));
        assert!(opens_target_dialog(3, true));
    }

    #[test]
    fn detects_herdr_core() {
        assert_eq!(
            detect(&vars(&[("HC_TERMINAL_ID", "t7")])),
            Ade::HerdrCore {
                terminal_id: "t7".into()
            }
        );
    }

    #[test]
    fn tui_herdr_wins_over_herdr_core() {
        let ade = detect(&vars(&[
            ("HERDR_ENV", "1"),
            ("HERDR_SOCKET_PATH", "/s/herdr.sock"),
            ("HC_TERMINAL_ID", "t7"),
        ]));
        assert!(matches!(ade, Ade::Herdr(_)));
    }

    #[test]
    fn herdr_needs_env_flag_and_socket() {
        assert_eq!(detect(&vars(&[])), Ade::None);
        assert_eq!(detect(&vars(&[("HERDR_ENV", "1")])), Ade::None);
        assert_eq!(
            detect(&vars(&[("HERDR_ENV", "1"), ("HERDR_SOCKET_PATH", "")])),
            Ade::None
        );
        assert_eq!(
            detect(&vars(&[("HERDR_ENV", "0"), ("HERDR_SOCKET_PATH", "/s")])),
            Ade::None
        );
        // Without a socket, an hc terminal around herdr is still found.
        assert_eq!(
            detect(&vars(&[("HERDR_ENV", "1"), ("HC_TERMINAL_ID", "t7")])),
            Ade::HerdrCore {
                terminal_id: "t7".into()
            }
        );
        assert_eq!(detect(&vars(&[("HC_TERMINAL_ID", " ")])), Ade::None);
    }

    #[test]
    fn detects_tmux_last() {
        let tmux = [("TMUX", "/tmp/tmux-501/default,99,0"), ("TMUX_PANE", "%3")];
        assert_eq!(
            detect(&vars(&tmux)),
            Ade::Tmux(TmuxEnv {
                socket: PathBuf::from("/tmp/tmux-501/default"),
                pane_id: "%3".into(),
                send_confirm_always: false,
            })
        );
        let confirm = [tmux[0], tmux[1], ("KURA_SEND_CONFIRM", "always")];
        assert!(matches!(
            detect(&vars(&confirm)),
            Ade::Tmux(TmuxEnv {
                send_confirm_always: true,
                ..
            })
        ));
        // herdr and Herdr.app started from a tmux pane keep `TMUX`: they
        // still win, as before tmux was known.
        let herdr = [
            ("HERDR_ENV", "1"),
            ("HERDR_SOCKET_PATH", "/s"),
            tmux[0],
            tmux[1],
        ];
        assert!(matches!(detect(&vars(&herdr)), Ade::Herdr(_)));
        let hc = [("HC_TERMINAL_ID", "t7"), tmux[0], tmux[1]];
        assert!(matches!(detect(&vars(&hc)), Ade::HerdrCore { .. }));
        // tmux inside Herdr.app: tmux when its pane is kura's terminal.
        let inside = |known| {
            detect(&AdeVars {
                tmux_pane_is_kuras: known,
                ..vars(&hc)
            })
        };
        assert!(matches!(inside(Some(true)), Ade::Tmux(_)));
        assert!(matches!(inside(Some(false)), Ade::HerdrCore { .. }));
        assert!(matches!(inside(None), Ade::HerdrCore { .. }));
        // It never takes the place of TUI herdr.
        assert!(matches!(
            detect(&AdeVars {
                tmux_pane_is_kuras: Some(true),
                ..vars(&herdr)
            }),
            Ade::Herdr(_)
        ));
        // Without kura's own pane, tmux is not used.
        assert_eq!(detect(&vars(&tmux[..1])), Ade::None);
        assert_eq!(detect(&vars(&[tmux[0], ("TMUX_PANE", " ")])), Ade::None);
    }

    #[test]
    fn detects_rex_last() {
        let block = "block:01a26c43-fcbc-7eb9-b46b-564dcd5f9bf8";
        let rex = [
            ("REX_BLOCK", block),
            ("REX_SERVER", "unix:///run/rex/server.sock"),
            ("REX_BIN_DIR", "/opt/rex"),
        ];
        assert_eq!(
            detect(&vars(&rex)),
            Ade::Rex(RexEnv {
                program: PathBuf::from("/opt/rex/rex"),
                server: Some("unix:///run/rex/server.sock".into()),
                block_id: block.into(),
                send_confirm_always: false,
            })
        );
        // `REX_BLOCK` alone is enough.
        assert!(matches!(detect(&vars(&rex[..1])), Ade::Rex(_)));
        let confirm = [rex[0], ("KURA_SEND_CONFIRM", "always")];
        assert!(matches!(
            detect(&vars(&confirm)),
            Ade::Rex(RexEnv {
                send_confirm_always: true,
                ..
            })
        ));
        // Rex is the outermost terminal: tmux, herdr and Herdr.app started
        // in one of its blocks keep `REX_BLOCK`, and win.
        let tmux = [("TMUX", "/tmp/tmux-501/default,99,0"), ("TMUX_PANE", "%3")];
        let in_tmux = [rex[0], rex[1], rex[2], tmux[0], tmux[1]];
        assert!(matches!(detect(&vars(&in_tmux)), Ade::Tmux(_)));
        let in_herdr = [
            rex[0],
            rex[1],
            ("HERDR_ENV", "1"),
            ("HERDR_SOCKET_PATH", "/s"),
        ];
        assert!(matches!(detect(&vars(&in_herdr)), Ade::Herdr(_)));
        let in_hc = [rex[0], rex[1], ("HC_TERMINAL_ID", "t7")];
        assert!(matches!(detect(&vars(&in_hc)), Ade::HerdrCore { .. }));
        // A tmux that is not usable (no pane of kura's own) leaves Rex.
        assert!(matches!(detect(&vars(&[rex[0], tmux[0]])), Ade::Rex(_)));
        // A terminal started from a Rex block keeps `REX_BLOCK` but names
        // itself: kura is not in that block.
        for other in ["Orca", "t3code", "vscode", "Apple_Terminal", "ghostty"] {
            let inherited = [rex[0], rex[1], rex[2], ("TERM_PROGRAM", other)];
            assert_eq!(detect(&vars(&inherited)), Ade::None, "{other}");
        }
        for own in ["rex", "Rex", " rex ", ""] {
            let inside = [rex[0], rex[1], ("TERM_PROGRAM", own)];
            assert!(matches!(detect(&vars(&inside)), Ade::Rex(_)), "{own:?}");
        }
        assert!(!inherited_rex(None));
        assert!(!inherited_rex(Some("rex")));
        assert!(inherited_rex(Some("vscode")));
        // `TERM_PROGRAM` decides nothing for tmux and herdr.
        let tmux_named = [tmux[0], tmux[1], ("TERM_PROGRAM", "vscode")];
        assert!(matches!(detect(&vars(&tmux_named)), Ade::Tmux(_)));
        // Without kura's own block, or with something that is not a block
        // id, Rex is not used.
        assert_eq!(detect(&vars(&rex[1..])), Ade::None);
        for odd in [" ", "shell", "--help", "window:01a2"] {
            assert_eq!(detect(&vars(&[("REX_BLOCK", odd), rex[1]])), Ade::None);
        }
    }

    #[test]
    fn app_terminals_are_known_by_term_program() {
        assert_eq!(app_terminal(Some("Orca")), Some(AppTerminal::Orca));
        assert_eq!(app_terminal(Some(" t3code ")), Some(AppTerminal::T3Code));
        // Other terminals, and a multiplexer started inside the app.
        assert_eq!(app_terminal(Some("orca")), Some(AppTerminal::Orca));
        assert_eq!(app_terminal(Some("T3Code")), Some(AppTerminal::T3Code));
        for other in ["tmux", "iTerm.app", "ghostty", "Orca2", "t3", "", " "] {
            assert_eq!(app_terminal(Some(other)), None, "{other:?}");
        }
        assert_eq!(app_terminal(None), None);
        // `kura msg` reads herdr's variables through this.
        let value = || Some("w1".to_string());
        assert_eq!(own_var(None, value()), value());
        assert_eq!(own_var(Some("tmux"), value()), value());
        assert_eq!(own_var(Some("Orca"), value()), None);
        assert_eq!(own_var(Some("t3code"), value()), None);
    }

    #[test]
    fn inside_orca_or_t3_code_nothing_inherited_is_a_send_target() {
        // What herdr, Herdr.app and tmux hand down to an app started from
        // one of their panes.
        let herdr = [
            ("HERDR_ENV", "1"),
            ("HERDR_SOCKET_PATH", "/s"),
            ("HERDR_PANE_ID", "p1"),
        ];
        let hc = [("HC_TERMINAL_ID", "t7")];
        let tmux = [("TMUX", "/tmp/tmux-501/default,1,0"), ("TMUX_PANE", "%3")];
        for inherited in [&herdr[..], &hc[..], &tmux[..]] {
            // Outside the apps these are an ADE (herdr and tmux: one kura
            // types into).
            let outside = detect(&vars(inherited));
            assert_ne!(outside, Ade::None, "{inherited:?}");
            for program in ["Orca", "t3code"] {
                let mut pairs = inherited.to_vec();
                pairs.push(("TERM_PROGRAM", program));
                let ade = detect(&AdeVars {
                    // Even when tmux says the pane is kura's terminal.
                    tmux_pane_is_kuras: Some(true),
                    ..vars(&pairs)
                });
                assert_eq!(ade, Ade::None, "{program} with {inherited:?}");
                assert!(ade.sink().is_none());
                for feature in [
                    Feature::SendText,
                    Feature::DoneEvents,
                    Feature::PaneZoom,
                    Feature::WorktreeAgents,
                ] {
                    assert!(!ade.supports(feature), "{program}: {feature:?}");
                }
            }
            // A multiplexer started inside the app's terminal names
            // itself: found as before. Not prevented: with two levels
            // (herdr, the app in one of its panes, tmux in the app's
            // terminal) `TERM_PROGRAM` is `tmux` and herdr's variables
            // still came down, so this is herdr, as tmux inside herdr is.
            let mut pairs = inherited.to_vec();
            pairs.push(("TERM_PROGRAM", "tmux"));
            assert_eq!(detect(&vars(&pairs)), outside);
        }
        // Rex hands `REX_BLOCK` down too: the app comes before Rex, alone
        // and with the others.
        let rex = [
            ("REX_BLOCK", "block:01a26c43-fcbc-7eb9-b46b-5c1e0c1d2e3f"),
            ("REX_SERVER", "unix:///run/rex/server.sock"),
        ];
        assert!(matches!(detect(&vars(&rex)), Ade::Rex(_)));
        for program in ["Orca", "t3code"] {
            let mut pairs = rex.to_vec();
            pairs.push(("TERM_PROGRAM", program));
            assert_eq!(detect(&vars(&pairs)), Ade::None, "{program} in Rex");
            pairs.extend(herdr);
            pairs.extend(tmux);
            assert_eq!(detect(&vars(&pairs)), Ade::None, "{program} in all");
        }
    }

    #[test]
    fn features_by_ade() {
        use Feature::*;
        let all = [SendText, DoneEvents, PaneZoom, WorktreeAgents];
        let can = |ade: &Ade| {
            all.into_iter()
                .filter(|f| ade.supports(*f))
                .collect::<Vec<_>>()
        };
        assert_eq!(can(&Ade::None), []);
        assert_eq!(can(&Ade::Herdr(env())), all);
        let no_pane = HerdrEnv {
            pane_id: None,
            ..env()
        };
        assert_eq!(
            can(&Ade::Herdr(no_pane)),
            [SendText, DoneEvents, WorktreeAgents]
        );
        let core = Ade::HerdrCore {
            terminal_id: "t1".into(),
        };
        assert_eq!(can(&core), [DoneEvents, WorktreeAgents]);
        assert!(core.sink().is_none());
        let tmux = Ade::Tmux(TmuxEnv {
            socket: PathBuf::from("/s"),
            pane_id: "%1".into(),
            send_confirm_always: false,
        });
        assert_eq!(can(&tmux), [SendText, WorktreeAgents]);
        let rex = Ade::Rex(RexEnv {
            program: PathBuf::from("rex"),
            server: None,
            block_id: "block:01a2".into(),
            send_confirm_always: false,
        });
        assert_eq!(can(&rex), [SendText, WorktreeAgents]);
    }

    pub fn agent(pane: &str, tab: &str, name: Option<&str>) -> Agent {
        Agent {
            pane_id: pane.into(),
            workspace_id: pane.split(':').next().unwrap().into(),
            tab_id: tab.into(),
            agent: Some("claude".into()),
            name: name.map(String::from),
            cwd: None,
        }
    }

    fn env() -> HerdrEnv {
        HerdrEnv {
            socket: PathBuf::from("/s"),
            pane_id: Some("w1:p1".into()),
            workspace_id: Some("w1".into()),
            tab_id: Some("w1:t2".into()),
            send_confirm_always: false,
        }
    }

    #[test]
    fn targets_skip_own_pane_and_other_workspaces() {
        let agents = vec![
            agent("w1:p1", "w1:t2", None),
            agent("w2:p1", "w2:t1", None),
            agent("w1:p5", "w1:t1", None),
            agent("w1:p3", "w1:t2", None),
        ];
        let ids: Vec<_> = send_targets(agents, &env())
            .into_iter()
            .map(|a| a.pane_id)
            .collect();
        // Own tab first, then the rest of the workspace.
        assert_eq!(ids, ["w1:p3", "w1:p5"]);
    }

    #[test]
    fn targets_without_location_keep_every_other_agent() {
        let env = HerdrEnv {
            socket: PathBuf::from("/s"),
            pane_id: None,
            workspace_id: None,
            tab_id: None,
            send_confirm_always: false,
        };
        let agents = vec![agent("w1:p1", "w1:t1", None), agent("w2:p1", "w2:t1", None)];
        assert_eq!(send_targets(agents, &env).len(), 2);
    }

    #[test]
    fn parses_agent_list_entries() {
        let v = json!({
            "pane_id": "w1:p2", "workspace_id": "w1", "tab_id": "w1:t1",
            "agent": "claude", "display_agent": "Claude Code", "name": "fixer",
            "cwd": "/proj", "agent_status": "idle", "focused": false,
            "terminal_id": "x", "revision": 0
        });
        let a = Agent::from_json(&v).unwrap();
        assert_eq!(a.agent.as_deref(), Some("Claude Code"));
        assert_eq!(a.cwd, Some(PathBuf::from("/proj")));
        assert_eq!(a.label(), "Claude Code \"fixer\" (w1:p2)");
        assert_eq!(a.short_name(), "fixer");
        assert!(Agent::from_json(&json!({ "agent": "claude" })).is_none());
        let bare = agent("w1:p3", "w1:t1", None);
        assert_eq!(bare.label(), "claude (w1:p3)");
    }

    #[test]
    fn send_text_is_relative_with_a_trailing_space() {
        let paths = vec![PathBuf::from("/proj/src/a.rs"), PathBuf::from("/proj/b c")];
        assert_eq!(send_text(&paths, Path::new("/proj")), "@src/a.rs @\"b c\" ");
    }

    /// A fake herdr: answers each request line with `reply(request)`
    /// (`None`: never answers) and records the requests.
    #[cfg(unix)]
    pub struct FakeHerdr {
        pub socket: PathBuf,
        pub requests: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
        _dir: tempfile::TempDir,
    }

    #[cfg(unix)]
    impl FakeHerdr {
        /// `None` (after saying why) where sockets are not allowed; see
        /// [`crate::test_socket`].
        pub fn start(reply: impl Fn(&Value) -> Option<Value> + Send + 'static) -> Option<Self> {
            use std::io::{BufRead, BufReader, Write};
            use std::os::unix::net::UnixListener;
            let dir = crate::test_socket::short_dir("kh")?;
            let socket = dir.path().join("s");
            let listener = crate::test_socket::bound(UnixListener::bind(&socket))?;
            let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let log = std::sync::Arc::clone(&requests);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { return };
                    let mut line = String::new();
                    if BufReader::new(&stream).read_line(&mut line).is_err() {
                        continue;
                    }
                    let req: Value = serde_json::from_str(&line).unwrap();
                    log.lock().unwrap().push(req.clone());
                    match reply(&req) {
                        // An array is written as several lines.
                        Some(Value::Array(lines)) => {
                            for l in lines {
                                let _ = writeln!(stream, "{l}");
                            }
                        }
                        Some(resp) => {
                            let _ = writeln!(stream, "{resp}");
                        }
                        // Hold the connection open without answering.
                        None => std::thread::sleep(Duration::from_secs(5)),
                    }
                }
            });
            Some(FakeHerdr {
                socket,
                requests,
                _dir: dir,
            })
        }

        /// Answers like herdr: `agent.list` returns `agents`, the rest `ok`.
        pub fn with_agents(agents: Value) -> Option<Self> {
            Self::start(move |req| {
                let id = req["id"].clone();
                Some(match req["method"].as_str() {
                    Some("agent.list") => {
                        json!({"id": id, "result": {"type": "agent_list", "agents": agents}})
                    }
                    _ => json!({"id": id, "result": {"type": "ok"}}),
                })
            })
        }

        pub fn env(&self) -> HerdrEnv {
            HerdrEnv {
                socket: self.socket.clone(),
                pane_id: Some("w1:p1".into()),
                workspace_id: Some("w1".into()),
                tab_id: Some("w1:t1".into()),
                send_confirm_always: false,
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn request_returns_the_result_of_the_matching_id() {
        let Some(fake) = FakeHerdr::start(|req| {
            // Lines for other ids (or not JSON) come first and are skipped.
            Some(json!([
                {"id": "other", "result": {"type": "ok"}},
                "not json",
                {"id": req["id"], "result": {"type": "pong"}},
            ]))
        }) else {
            return;
        };
        let client = HerdrClient::new(&fake.socket);
        let result = client.request("ping", json!({})).unwrap();
        assert_eq!(result["type"], "pong");
        let req = &fake.requests.lock().unwrap()[0];
        assert_eq!(req["method"], "ping");
        assert!(req["id"].as_str().unwrap().starts_with("kura-"));
    }

    #[cfg(unix)]
    #[test]
    fn request_reports_error_responses() {
        let Some(fake) = FakeHerdr::start(|req| {
            Some(
                json!({"id": req["id"], "error": {"code": "not_found", "message": "pane not found"}}),
            )
        }) else {
            return;
        };
        let err = HerdrClient::new(&fake.socket)
            .send_text("w9:p9", "@a ")
            .unwrap_err();
        assert_eq!(err, "herdr: pane not found");
    }

    #[cfg(unix)]
    #[test]
    fn request_times_out_when_herdr_does_not_answer() {
        let Some(fake) = FakeHerdr::start(|_| None) else {
            return;
        };
        let start = std::time::Instant::now();
        let err = HerdrClient::with_timeout(&fake.socket, Duration::from_millis(200))
            .request("ping", json!({}))
            .unwrap_err();
        assert_eq!(err, "herdr did not respond");
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    fn request_fails_without_a_socket() {
        let err = HerdrClient::new("/nonexistent/kura-test.sock")
            .request("ping", json!({}))
            .unwrap_err();
        assert!(err.starts_with("herdr: "), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn agent_list_and_send_text_use_the_herdr_methods() {
        let Some(fake) = FakeHerdr::with_agents(json!([
            {"pane_id": "w1:p2", "workspace_id": "w1", "tab_id": "w1:t1", "agent": "claude"}
        ])) else {
            return;
        };
        let client = HerdrClient::new(&fake.socket);
        let agents = client.agent_list().unwrap();
        assert_eq!(agents[0].pane_id, "w1:p2");
        client.send_text("w1:p2", "@a ").unwrap();
        let reqs = fake.requests.lock().unwrap();
        assert_eq!(reqs[1]["method"], "pane.send_text");
        assert_eq!(
            reqs[1]["params"],
            json!({"pane_id": "w1:p2", "text": "@a "})
        );
    }
}
