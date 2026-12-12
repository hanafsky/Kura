//! "An agent finished": follow the agents' status in the agent terminal
//! and tell the event loop when one goes from `working` to `idle` / `done`
//! (see [`App::on_agent_done`]).
//!
//! - **herdr** (TUI): `events.subscribe` on the socket. Herdr only sends
//!   `pane.agent_status_changed` for the panes named in the subscription
//!   (`pane_id` is required), so kura lists the panes of its workspace
//!   (`pane.list`), subscribes to each of them and to `pane.created`, and
//!   subscribes again when a pane is created (a second `events.subscribe`
//!   on the same connection is ignored by herdr 0.9.5). A line looks like
//!   `{"event":"pane.agent_status_changed","data":{"pane_id":"w1:p2",
//!   "workspace_id":"w1","agent":"claude","agent_status":"idle"}}`.
//! - **Herdr.app** (`hc`): `hc events --json`, a snapshot of the terminals
//!   and then `{"method":"event","params":{"type":"status","terminal":"t7",
//!   "data":{"status":{"state":"done"}}}}` lines. hc has no workspaces:
//!   the terminals working in the directory kura was started in (or
//!   below it) are followed; one in a directory above it (the home, ...)
//!   is not.
//!
//! Elsewhere nothing runs. The reading happens on a background thread; a
//! lost connection is opened again after a pause that grows up to
//! [`MAX_BACKOFF`], without a message. The status words are herdr's
//! (`idle`, `working`, `blocked`, `done`, `unknown`) and hc's (`idle`,
//! `working`, `done`, `blocked`, `error`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use serde_json::{json, Value};

use crate::ade::{Ade, HerdrClient, HerdrEnv};

/// The first pause before connecting again.
const MIN_BACKOFF: Duration = Duration::from_secs(1);
/// The longest pause before connecting again.
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// An agent finished its work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    /// The agent's name for the status line.
    pub name: String,
}

/// Whether a change of status from `before` to `now` means the agent
/// finished: it was working and is now waiting for input. `blocked`
/// (a question or approval) and `unknown` are not the end of the work.
pub fn finished(before: Option<&str>, now: &str) -> bool {
    before == Some("working") && matches!(now, "idle" | "done")
}

/// The pause after `n` failed connections in a row (0: the first).
pub fn backoff(n: u32) -> Duration {
    MIN_BACKOFF
        .saturating_mul(1u32 << n.min(5))
        .min(MAX_BACKOFF)
}

/// The statuses last seen, by pane or terminal.
#[derive(Debug, Default)]
pub struct Tracker {
    status: HashMap<String, String>,
}

impl Tracker {
    /// Record `now` for `id`; whether that means it finished.
    pub fn update(&mut self, id: &str, now: &str) -> bool {
        let before = self.status.insert(id.to_string(), now.to_string());
        finished(before.as_deref(), now)
    }

    /// Forget `id` (it is gone, or its status is unknown).
    pub fn forget(&mut self, id: &str) {
        self.status.remove(id);
    }
}

/// The background reader. Dropping it stops `hc events` (the herdr thread
/// ends with kura).
pub struct Watch {
    rx: Receiver<Done>,
    child: std::sync::Arc<std::sync::Mutex<Option<std::process::Child>>>,
}

impl Watch {
    /// The finished agents reported since the last call.
    pub fn drain(&self) -> Vec<Done> {
        self.rx.try_iter().collect()
    }

    /// A watch fed by the test through `tx`.
    #[cfg(test)]
    pub fn from_channel(rx: Receiver<Done>) -> Self {
        Watch {
            rx,
            child: std::sync::Arc::default(),
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock() {
            if let Some(mut c) = child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }
}

/// Start following the agents of `ade`; `None` outside herdr and
/// Herdr.app.
pub fn start(ade: &Ade, launch_dir: &Path) -> Option<Watch> {
    if !ade.supports(crate::ade::Feature::DoneEvents) {
        return None;
    }
    let (tx, rx) = mpsc::channel();
    let child = std::sync::Arc::new(std::sync::Mutex::new(None));
    match ade.clone() {
        // tmux and Rex cannot tell when an agent finishes.
        Ade::None | Ade::Tmux(_) | Ade::Rex(_) => return None,
        Ade::Herdr(env) => {
            std::thread::Builder::new()
                .name("kura-herdr-events".into())
                .spawn(move || herdr_loop(&env, &tx))
                .ok()?;
        }
        Ade::HerdrCore { terminal_id } => {
            let roots = crate::watch::dir_keys(launch_dir);
            let slot = std::sync::Arc::clone(&child);
            std::thread::Builder::new()
                .name("kura-hc-events".into())
                .spawn(move || hc_loop(&terminal_id, &roots, &tx, &slot))
                .ok()?;
        }
    }
    Some(Watch { rx, child })
}

// ---------------------------------------------------------------- herdr

/// How one subscription ended.
#[derive(Debug, PartialEq, Eq)]
pub enum End {
    /// A pane was created: subscribe again at once.
    Refresh,
    /// kura is quitting (nobody listens any more).
    Quit,
}

/// One line read from a herdr subscription.
#[derive(Debug, PartialEq, Eq)]
pub enum HerdrLine {
    /// The answer to `events.subscribe`.
    Started,
    /// The subscription was refused.
    Failed(String),
    /// `pane.agent_status_changed`.
    Status {
        pane_id: String,
        workspace_id: Option<String>,
        status: String,
        agent: Option<String>,
    },
    /// `pane_created`, in this workspace.
    PaneCreated { workspace_id: Option<String> },
    /// Anything else (other events, lines that are not JSON).
    Other,
}

/// Read one line of a herdr subscription.
pub fn parse_herdr_line(line: &str) -> HerdrLine {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return HerdrLine::Other;
    };
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(String::from);
    if v.get("id").is_some() {
        if let Some(err) = v.get("error") {
            let msg = s(err, "message").unwrap_or_else(|| "unknown error".into());
            return HerdrLine::Failed(msg);
        }
        if v["result"]["type"] == "subscription_started" {
            return HerdrLine::Started;
        }
        return HerdrLine::Other;
    }
    let data = &v["data"];
    match v.get("event").and_then(Value::as_str) {
        Some("pane.agent_status_changed") => match (s(data, "pane_id"), s(data, "agent_status")) {
            (Some(pane_id), Some(status)) => HerdrLine::Status {
                pane_id,
                workspace_id: s(data, "workspace_id"),
                status,
                agent: s(data, "display_agent").or_else(|| s(data, "agent")),
            },
            _ => HerdrLine::Other,
        },
        Some("pane_created") => HerdrLine::PaneCreated {
            workspace_id: s(&data["pane"], "workspace_id"),
        },
        _ => HerdrLine::Other,
    }
}

/// Whether `workspace` is kura's (always, when kura does not know its own
/// workspace or herdr does not say).
fn same_workspace(env: &HerdrEnv, workspace: Option<&str>) -> bool {
    match (env.workspace_id.as_deref(), workspace) {
        (Some(own), Some(w)) => own == w,
        _ => true,
    }
}

/// What a subscription follows: the panes of kura's workspace other than
/// its own, with their status and agent name when herdr knows them.
#[derive(Debug, Default)]
pub struct Panes {
    pub ids: Vec<String>,
    pub status: Vec<(String, String)>,
    pub names: HashMap<String, String>,
}

/// The panes to follow, from the results of `pane.list` and
/// `agent.list`.
pub fn panes_to_follow(env: &HerdrEnv, pane_list: &Value, agent_list: &Value) -> Panes {
    let mut panes = Panes::default();
    let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(String::from);
    let entries = |v: &Value, k: &str| v.get(k).and_then(Value::as_array).cloned();
    for p in entries(pane_list, "panes").unwrap_or_default() {
        let Some(id) = s(&p, "pane_id") else { continue };
        if env.pane_id.as_deref() == Some(id.as_str())
            || !same_workspace(env, s(&p, "workspace_id").as_deref())
        {
            continue;
        }
        if let Some(status) = s(&p, "agent_status") {
            panes.status.push((id.clone(), status));
        }
        panes.ids.push(id);
    }
    for a in entries(agent_list, "agents").unwrap_or_default() {
        let Some(id) = s(&a, "pane_id") else { continue };
        let name = s(&a, "name")
            .or_else(|| s(&a, "display_agent"))
            .or_else(|| s(&a, "agent"));
        if let Some(name) = name {
            panes.names.insert(id, name);
        }
    }
    panes
}

/// The parameters of `events.subscribe` for `panes`.
pub fn subscribe_params(panes: &[String]) -> Value {
    let mut subs = vec![json!({"type": "pane.created"})];
    subs.extend(
        panes
            .iter()
            .map(|p| json!({"type": "pane.agent_status_changed", "pane_id": p})),
    );
    json!({ "subscriptions": subs })
}

fn herdr_loop(env: &HerdrEnv, tx: &Sender<Done>) {
    let mut failures = 0;
    loop {
        match herdr_session(env, tx) {
            Ok(End::Quit) => return,
            Ok(End::Refresh) => failures = 0,
            Err(started) => {
                if started {
                    failures = 0;
                }
                std::thread::sleep(backoff(failures));
                failures = failures.saturating_add(1);
            }
        }
    }
}

/// One subscription, until a pane is created or the connection is lost
/// (`Err(whether the subscription had started)`).
#[cfg(unix)]
#[expect(
    clippy::map_err_ignore,
    reason = "the caller only needs whether the subscription had started; it retries after any error"
)]
pub fn herdr_session(env: &HerdrEnv, tx: &Sender<Done>) -> Result<End, bool> {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;

    let client = HerdrClient::new(&env.socket);
    let params = json!({ "workspace_id": env.workspace_id });
    let pane_list = client.request("pane.list", params).map_err(|_| false)?;
    // Without names the pane id or the agent kind is shown.
    let agent_list = client.request("agent.list", json!({})).unwrap_or_default();
    let panes = panes_to_follow(env, &pane_list, &agent_list);
    let mut tracker = Tracker::default();
    for (id, status) in &panes.status {
        tracker.update(id, status);
    }

    let stream = UnixStream::connect(&env.socket).map_err(|_| false)?;
    // Both before the request, as in `HerdrClient::request`.
    let timeout = Some(crate::ade::HERDR_TIMEOUT);
    stream.set_write_timeout(timeout).map_err(|_| false)?;
    stream.set_read_timeout(timeout).map_err(|_| false)?;
    let mut line = json!({
        "id": "kura-events",
        "method": "events.subscribe",
        "params": subscribe_params(&panes.ids),
    })
    .to_string();
    line.push('\n');
    (&stream).write_all(line.as_bytes()).map_err(|_| false)?;

    let mut reader = BufReader::new(&stream);
    let mut started = false;
    loop {
        let mut buf = String::new();
        match reader.read_line(&mut buf) {
            Ok(0) | Err(_) => return Err(started),
            Ok(_) => {}
        }
        match parse_herdr_line(&buf) {
            HerdrLine::Started if !started => {
                started = true;
                // Events may be far apart.
                stream.set_read_timeout(None).map_err(|_| true)?;
            }
            HerdrLine::Failed(_) => return Err(started),
            HerdrLine::PaneCreated { workspace_id } => {
                if same_workspace(env, workspace_id.as_deref()) {
                    return Ok(End::Refresh);
                }
            }
            HerdrLine::Status {
                pane_id,
                workspace_id,
                status,
                agent,
            } => {
                if env.pane_id.as_deref() == Some(pane_id.as_str())
                    || !same_workspace(env, workspace_id.as_deref())
                {
                    continue;
                }
                if tracker.update(&pane_id, &status) {
                    let name = panes
                        .names
                        .get(&pane_id)
                        .cloned()
                        .or(agent)
                        .unwrap_or_else(|| pane_id.clone());
                    if tx.send(Done { name }).is_err() {
                        return Ok(End::Quit);
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(not(unix))]
pub fn herdr_session(_env: &HerdrEnv, _tx: &Sender<Done>) -> Result<End, bool> {
    Err(false)
}

// ------------------------------------------------------------------- hc

/// A terminal of Herdr.app, as far as kura needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HcTerminal {
    pub address: String,
    pub name: String,
    /// Where it was started and where its program is now.
    pub dirs: Vec<PathBuf>,
    /// `status.state`, if it ever reported one.
    pub state: Option<String>,
}

impl HcTerminal {
    fn from_json(v: &Value) -> Option<Self> {
        let s = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).map(String::from);
        let address = s(v, "address")?;
        let foreground = v.get("foreground").unwrap_or(&Value::Null);
        let name = s(v, "name")
            .or_else(|| s(v, "agent"))
            .or_else(|| s(foreground, "name"))
            .unwrap_or_else(|| address.clone());
        let dirs = [s(v, "cwd"), s(foreground, "cwd")]
            .into_iter()
            .flatten()
            .map(PathBuf::from)
            .collect();
        Some(HcTerminal {
            address,
            name,
            dirs,
            state: s(&v["status"], "state"),
        })
    }

    /// Whether it works on the directory kura was started in (spelled as
    /// in `roots`): one of its directories is it or lies in it. A terminal
    /// in a directory above it (the home, ...) is not.
    pub fn in_scope(&self, roots: &[PathBuf]) -> bool {
        self.dirs
            .iter()
            .any(|d| roots.iter().any(|r| d.starts_with(r)))
    }
}

/// One line of `hc events --json`.
#[derive(Debug, PartialEq, Eq)]
pub enum HcLine {
    /// The terminals there are (the first line, and after `missed`).
    Snapshot(Vec<HcTerminal>),
    /// A terminal was created.
    Created(HcTerminal),
    /// A terminal's status changed (`None`: it no longer says).
    Status {
        terminal: String,
        state: Option<String>,
    },
    /// A terminal was removed or its program ended.
    Gone(String),
    Other,
}

/// Read one line of `hc events --json`.
pub fn parse_hc_line(line: &str) -> HcLine {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return HcLine::Other;
    };
    let snapshot = |v: &Value| {
        v.get("terminals")
            .and_then(Value::as_array)
            .map(|ts| HcLine::Snapshot(ts.iter().filter_map(HcTerminal::from_json).collect()))
    };
    if v.get("method").is_none() {
        return snapshot(&v).unwrap_or(HcLine::Other);
    }
    let params = &v["params"];
    let data = &params["data"];
    let terminal = params.get("terminal").and_then(Value::as_str);
    match params.get("type").and_then(Value::as_str) {
        Some("status") => match terminal {
            Some(t) => HcLine::Status {
                terminal: t.to_string(),
                state: data["status"]["state"].as_str().map(String::from),
            },
            None => HcLine::Other,
        },
        Some("created") => HcTerminal::from_json(data).map_or(HcLine::Other, HcLine::Created),
        Some("finished" | "removed" | "lost") => {
            terminal.map_or(HcLine::Other, |t| HcLine::Gone(t.to_string()))
        }
        Some("missed") => snapshot(data)
            .or_else(|| snapshot(params))
            .unwrap_or(HcLine::Other),
        _ => HcLine::Other,
    }
}

/// The followed terminals of Herdr.app and their last status.
pub struct HcState<'a> {
    own: &'a str,
    roots: &'a [PathBuf],
    names: HashMap<String, String>,
    tracker: Tracker,
}

impl<'a> HcState<'a> {
    pub fn new(own: &'a str, roots: &'a [PathBuf]) -> Self {
        HcState {
            own,
            roots,
            names: HashMap::new(),
            tracker: Tracker::default(),
        }
    }

    fn follow(&mut self, t: HcTerminal) {
        if t.address == self.own || !t.in_scope(self.roots) {
            return;
        }
        match &t.state {
            Some(state) => {
                self.tracker.update(&t.address, state);
            }
            None => self.tracker.forget(&t.address),
        }
        self.names.insert(t.address, t.name);
    }

    /// Take one line; the agent that finished, if any.
    pub fn take(&mut self, line: HcLine) -> Option<Done> {
        match line {
            HcLine::Snapshot(terminals) => {
                self.names.clear();
                self.tracker = Tracker::default();
                for t in terminals {
                    self.follow(t);
                }
            }
            HcLine::Created(t) => self.follow(t),
            HcLine::Status { terminal, state } => {
                let name = self.names.get(&terminal)?.clone();
                match state {
                    Some(state) if self.tracker.update(&terminal, &state) => {
                        return Some(Done { name });
                    }
                    Some(_) => {}
                    None => self.tracker.forget(&terminal),
                }
            }
            HcLine::Gone(terminal) => {
                self.names.remove(&terminal);
                self.tracker.forget(&terminal);
            }
            HcLine::Other => {}
        }
        None
    }
}

type ChildSlot = std::sync::Arc<std::sync::Mutex<Option<std::process::Child>>>;

fn hc_loop(own: &str, roots: &[PathBuf], tx: &Sender<Done>, slot: &ChildSlot) {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    let mut failures = 0;
    loop {
        let spawned = Command::new("hc")
            .args(["events", "--json"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut started = false;
        if let Ok(mut child) = spawned {
            let stdout = child.stdout.take();
            match slot.lock() {
                Ok(mut s) => *s = Some(child),
                // kura is quitting.
                Err(_) => return,
            }
            let mut state = HcState::new(own, roots);
            for line in stdout.into_iter().flat_map(|o| BufReader::new(o).lines()) {
                let Ok(line) = line else { break };
                let line = parse_hc_line(&line);
                started |= matches!(line, HcLine::Snapshot(_));
                if let Some(done) = state.take(line) {
                    if tx.send(done).is_err() {
                        return;
                    }
                }
            }
            if let Ok(mut s) = slot.lock() {
                if let Some(mut c) = s.take() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
            }
        }
        if started {
            failures = 0;
        }
        std::thread::sleep(backoff(failures));
        failures = failures.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finished_only_from_working_to_idle_or_done() {
        assert!(finished(Some("working"), "idle"));
        assert!(finished(Some("working"), "done"));
        for (before, now) in [
            (None, "idle"),
            (None, "done"),
            (Some("idle"), "done"),
            (Some("done"), "idle"),
            (Some("blocked"), "idle"),
            (Some("working"), "blocked"),
            (Some("working"), "unknown"),
            (Some("working"), "working"),
            (Some("working"), "error"),
        ] {
            assert!(!finished(before, now), "{before:?} -> {now}");
        }
    }

    #[test]
    fn tracker_reports_each_finish_once() {
        let mut t = Tracker::default();
        assert!(!t.update("p", "working"));
        assert!(!t.update("p", "blocked"));
        assert!(!t.update("p", "working"));
        assert!(t.update("p", "idle"));
        // Seen: done -> idle is no new finish.
        assert!(!t.update("p", "done"));
        assert!(!t.update("q", "idle"));
        assert!(!t.update("p", "working"));
        t.forget("p");
        assert!(!t.update("p", "idle"));
    }

    #[test]
    fn backoff_grows_up_to_the_limit() {
        assert_eq!(backoff(0), Duration::from_secs(1));
        assert_eq!(backoff(1), Duration::from_secs(2));
        assert_eq!(backoff(4), Duration::from_secs(16));
        assert_eq!(backoff(5), MAX_BACKOFF);
        assert_eq!(backoff(1000), MAX_BACKOFF);
    }

    #[test]
    fn parses_herdr_subscription_lines() {
        // As herdr 0.9.5 writes them.
        assert_eq!(
            parse_herdr_line(r#"{"id":"kura-events","result":{"type":"subscription_started"}}"#),
            HerdrLine::Started
        );
        assert_eq!(
            parse_herdr_line(
                r#"{"id":"C","error":{"code":"invalid_request","message":"missing field `pane_id`"}}"#
            ),
            HerdrLine::Failed("missing field `pane_id`".into())
        );
        assert_eq!(
            parse_herdr_line(
                r#"{"data":{"agent":"claude","agent_status":"idle","pane_id":"w1:p2","workspace_id":"w1"},"event":"pane.agent_status_changed"}"#
            ),
            HerdrLine::Status {
                pane_id: "w1:p2".into(),
                workspace_id: Some("w1".into()),
                status: "idle".into(),
                agent: Some("claude".into()),
            }
        );
        assert_eq!(
            parse_herdr_line(
                r#"{"data":{"pane":{"pane_id":"w1:p3","workspace_id":"w1"},"type":"pane_created"},"event":"pane_created"}"#
            ),
            HerdrLine::PaneCreated {
                workspace_id: Some("w1".into())
            }
        );
        assert_eq!(
            parse_herdr_line(r#"{"event":"pane.agent_status_changed","data":{}}"#),
            HerdrLine::Other
        );
        assert_eq!(parse_herdr_line("not json"), HerdrLine::Other);
        assert_eq!(
            parse_herdr_line(r#"{"event":"pane_agent_detected","data":{}}"#),
            HerdrLine::Other
        );
    }

    fn env(workspace: Option<&str>) -> HerdrEnv {
        HerdrEnv {
            socket: PathBuf::from("/s"),
            pane_id: Some("w1:p1".into()),
            workspace_id: workspace.map(String::from),
            tab_id: None,
            send_confirm_always: false,
        }
    }

    #[test]
    fn follows_the_other_panes_of_the_workspace() {
        let panes = json!({"type": "pane_list", "panes": [
            {"pane_id": "w1:p1", "workspace_id": "w1", "agent_status": "unknown"},
            {"pane_id": "w1:p2", "workspace_id": "w1", "agent_status": "working"},
            {"pane_id": "w1:p3", "workspace_id": "w1"},
            {"pane_id": "w2:p1", "workspace_id": "w2", "agent_status": "working"},
        ]});
        let agents = json!({"agents": [
            {"pane_id": "w1:p2", "agent": "claude", "display_agent": "Claude Code", "name": "fixer"},
            {"pane_id": "w1:p3", "agent": "codex"},
        ]});
        let p = panes_to_follow(&env(Some("w1")), &panes, &agents);
        assert_eq!(p.ids, ["w1:p2", "w1:p3"]);
        assert_eq!(p.status, [("w1:p2".to_string(), "working".to_string())]);
        assert_eq!(p.names["w1:p2"], "fixer");
        assert_eq!(p.names["w1:p3"], "codex");
        // Without its workspace, kura follows every other pane.
        let all = panes_to_follow(&env(None), &panes, &json!({}));
        assert_eq!(all.ids, ["w1:p2", "w1:p3", "w2:p1"]);
    }

    #[test]
    fn subscribes_to_new_panes_and_each_pane_status() {
        assert_eq!(
            subscribe_params(&["w1:p2".into()]),
            json!({"subscriptions": [
                {"type": "pane.created"},
                {"type": "pane.agent_status_changed", "pane_id": "w1:p2"},
            ]})
        );
    }

    fn hc_term(address: &str, cwd: &str, state: Option<&str>) -> Value {
        json!({"address": address, "name": format!("n-{address}"), "cwd": cwd,
               "status": state.map(|s| json!({"state": s}))})
    }

    #[test]
    fn parses_hc_event_lines() {
        // As hc 0.1.22 writes them.
        let snap = json!({"channel": null, "seq": 5, "terminals": [
            {"address": "t2", "cwd": "/p", "foreground": {"name": "claude", "cwd": "/p/sub"},
             "status": {"state": "working"}},
            {"address": "t3", "cwd": "/q", "name": "fixer", "status": null},
        ]});
        assert_eq!(
            parse_hc_line(&snap.to_string()),
            HcLine::Snapshot(vec![
                HcTerminal {
                    address: "t2".into(),
                    name: "claude".into(),
                    dirs: vec!["/p".into(), "/p/sub".into()],
                    state: Some("working".into()),
                },
                HcTerminal {
                    address: "t3".into(),
                    name: "fixer".into(),
                    dirs: vec!["/q".into()],
                    state: None,
                },
            ])
        );
        let status = r#"{"jsonrpc":"2.0","method":"event","params":{"data":{"records":{},"reported":true,"status":{"state":"done"}},"seq":5725,"terminal":"t3z","type":"status"}}"#;
        assert_eq!(
            parse_hc_line(status),
            HcLine::Status {
                terminal: "t3z".into(),
                state: Some("done".into())
            }
        );
        let cleared = r#"{"jsonrpc":"2.0","method":"event","params":{"data":{"status":null},"terminal":"t3z","type":"status"}}"#;
        assert_eq!(
            parse_hc_line(cleared),
            HcLine::Status {
                terminal: "t3z".into(),
                state: None
            }
        );
        let created = json!({"jsonrpc": "2.0", "method": "event",
            "params": {"type": "created", "terminal": "t9", "data": hc_term("t9", "/p", None)}});
        assert!(
            matches!(parse_hc_line(&created.to_string()), HcLine::Created(t) if t.address == "t9")
        );
        let gone = r#"{"jsonrpc":"2.0","method":"event","params":{"type":"removed","terminal":"t9","data":{}}}"#;
        assert_eq!(parse_hc_line(gone), HcLine::Gone("t9".into()));
        let beat = r#"{"jsonrpc":"2.0","method":"heartbeat","params":{}}"#;
        assert_eq!(parse_hc_line(beat), HcLine::Other);
        assert_eq!(parse_hc_line("nope"), HcLine::Other);
    }

    #[test]
    fn hc_terminals_in_scope_work_in_the_start_folder() {
        let t = |dirs: &[&str]| HcTerminal {
            address: "t1".into(),
            name: "a".into(),
            dirs: dirs.iter().map(PathBuf::from).collect(),
            state: None,
        };
        let roots = [PathBuf::from("/proj/sub")];
        assert!(t(&["/proj/sub"]).in_scope(&roots));
        assert!(t(&["/proj/sub/deeper"]).in_scope(&roots));
        assert!(t(&["/else", "/proj/sub/x"]).in_scope(&roots));
        // Above the start folder: not followed.
        assert!(!t(&["/proj"]).in_scope(&roots));
        assert!(!t(&["/"]).in_scope(&roots));
        assert!(!t(&["/proj/other"]).in_scope(&roots));
        assert!(!t(&["/projector"]).in_scope(&roots));
        assert!(!t(&[]).in_scope(&roots));
    }

    #[test]
    fn hc_state_reports_terminals_in_scope_that_finish() {
        let roots = [PathBuf::from("/p")];
        let mut s = HcState::new("t1", &roots);
        let line = |v: Value| parse_hc_line(&v.to_string());
        let status = |t: &str, st: Option<&str>| HcLine::Status {
            terminal: t.into(),
            state: st.map(String::from),
        };
        let snap = json!({"seq": 1, "terminals": [
            hc_term("t1", "/p", Some("working")),
            hc_term("t2", "/p", Some("working")),
            hc_term("t3", "/elsewhere", Some("working")),
            hc_term("t5", "/", Some("working")),
        ]});
        assert_eq!(s.take(line(snap)), None);
        // kura's own terminal and terminals elsewhere are not followed.
        assert_eq!(s.take(status("t1", Some("idle"))), None);
        assert_eq!(s.take(status("t3", Some("done"))), None);
        // Above the start folder (the home, ...): not followed either.
        assert_eq!(s.take(status("t5", Some("done"))), None);
        // Working at the snapshot, then done.
        assert_eq!(
            s.take(status("t2", Some("done"))),
            Some(Done {
                name: "n-t2".into()
            })
        );
        assert_eq!(s.take(status("t2", Some("idle"))), None);
        // A new terminal.
        let created = json!({"method": "event",
            "params": {"type": "created", "terminal": "t4", "data": hc_term("t4", "/p/x", None)}});
        s.take(line(created));
        assert_eq!(s.take(status("t4", Some("working"))), None);
        assert_eq!(s.take(status("t4", None)), None);
        assert_eq!(s.take(status("t4", Some("idle"))), None);
        assert_eq!(s.take(status("t4", Some("working"))), None);
        s.take(HcLine::Gone("t4".into()));
        assert_eq!(s.take(status("t4", Some("idle"))), None);
    }

    /// A fake herdr for subscriptions: answers `pane.list` / `agent.list`,
    /// and on `events.subscribe` writes `subscription_started` and then
    /// what `events` sends (one line each), keeping the connection open
    /// until it closes.
    #[cfg(unix)]
    struct FakeEvents {
        socket: PathBuf,
        subscribes: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
        events: Sender<Option<Value>>,
        _dir: tempfile::TempDir,
    }

    #[cfg(unix)]
    impl FakeEvents {
        fn start(panes: Value, agents: Value) -> Option<Self> {
            use std::io::{BufRead, BufReader, Write};
            use std::os::unix::net::UnixListener;
            let dir = crate::test_socket::short_dir("ke")?;
            let socket = dir.path().join("s");
            let listener = crate::test_socket::bound(UnixListener::bind(&socket))?;
            let subscribes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let log = std::sync::Arc::clone(&subscribes);
            let (events, rx) = mpsc::channel::<Option<Value>>();
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { return };
                    let mut line = String::new();
                    if BufReader::new(&stream).read_line(&mut line).is_err() {
                        continue;
                    }
                    let req: Value = serde_json::from_str(&line).unwrap();
                    let id = req["id"].clone();
                    let reply = match req["method"].as_str() {
                        Some("pane.list") => json!({"id": id, "result": panes}),
                        Some("agent.list") => json!({"id": id, "result": agents}),
                        Some("events.subscribe") => {
                            log.lock().unwrap().push(req["params"].clone());
                            let _ = writeln!(
                                stream,
                                "{}",
                                json!({"id": id, "result": {"type": "subscription_started"}})
                            );
                            // `None` closes this subscription.
                            while let Ok(Some(event)) = rx.recv() {
                                let _ = writeln!(stream, "{event}");
                            }
                            continue;
                        }
                        _ => json!({"id": id, "result": {"type": "ok"}}),
                    };
                    let _ = writeln!(stream, "{reply}");
                }
            });
            Some(FakeEvents {
                socket,
                subscribes,
                events,
                _dir: dir,
            })
        }

        fn env(&self) -> HerdrEnv {
            HerdrEnv {
                socket: self.socket.clone(),
                ..env(Some("w1"))
            }
        }

        fn status(&self, pane: &str, workspace: &str, status: &str) {
            let e = json!({"event": "pane.agent_status_changed", "data": {
                "pane_id": pane, "workspace_id": workspace, "agent": "claude",
                "agent_status": status}});
            self.events.send(Some(e)).unwrap();
        }
    }

    #[cfg(unix)]
    fn fake() -> Option<FakeEvents> {
        FakeEvents::start(
            json!({"type": "pane_list", "panes": [
                {"pane_id": "w1:p1", "workspace_id": "w1", "agent_status": "unknown"},
                {"pane_id": "w1:p2", "workspace_id": "w1", "agent_status": "working"},
                {"pane_id": "w1:p3", "workspace_id": "w1", "agent_status": "idle"},
            ]}),
            json!({"type": "agent_list", "agents": [
                {"pane_id": "w1:p2", "agent": "claude", "name": "fixer"},
            ]}),
        )
    }

    #[cfg(unix)]
    #[test]
    fn herdr_session_reports_agents_that_finish() {
        let Some(fake) = fake() else { return };
        let (tx, rx) = mpsc::channel();
        let env = fake.env();
        let session = std::thread::spawn(move || herdr_session(&env, &tx));
        // Already working when kura subscribed.
        fake.status("w1:p2", "w1", "idle");
        // Another workspace, and kura's own pane.
        fake.status("w2:p9", "w2", "working");
        fake.status("w2:p9", "w2", "idle");
        fake.status("w1:p1", "w1", "working");
        fake.status("w1:p1", "w1", "idle");
        // Not named by agent.list: the agent kind.
        fake.status("w1:p3", "w1", "working");
        fake.status("w1:p3", "w1", "done");
        let wait = Duration::from_secs(5);
        assert_eq!(rx.recv_timeout(wait).unwrap().name, "fixer");
        assert_eq!(rx.recv_timeout(wait).unwrap().name, "claude");
        // The connection is lost after the subscription had started.
        fake.events.send(None).unwrap();
        assert_eq!(session.join().unwrap(), Err(true));
        assert!(rx.try_recv().is_err());
        let subs = fake.subscribes.lock().unwrap();
        assert_eq!(subs[0], subscribe_params(&["w1:p2".into(), "w1:p3".into()]));
    }

    #[cfg(unix)]
    #[test]
    fn herdr_session_subscribes_again_when_a_pane_is_created() {
        let Some(fake) = fake() else { return };
        let (tx, rx) = mpsc::channel();
        let env = fake.env();
        let session = std::thread::spawn(move || herdr_session(&env, &tx));
        // In another workspace: nothing to do.
        let created = |w: &str| {
            json!({"event": "pane_created", "data": {"type": "pane_created",
                "pane": {"pane_id": format!("{w}:p7"), "workspace_id": w}}})
        };
        fake.events.send(Some(created("w2"))).unwrap();
        fake.events.send(Some(created("w1"))).unwrap();
        assert_eq!(session.join().unwrap(), Ok(End::Refresh));
        drop(rx);
        // The fake serves one connection at a time: let the old one go.
        fake.events.send(None).unwrap();
        // kura quits: the next finish ends the session.
        let (tx, rx) = mpsc::channel();
        drop(rx);
        let env = fake.env();
        let session = std::thread::spawn(move || herdr_session(&env, &tx));
        fake.status("w1:p2", "w1", "done");
        assert_eq!(session.join().unwrap(), Ok(End::Quit));
    }

    #[cfg(unix)]
    #[test]
    fn herdr_session_fails_without_herdr() {
        let (tx, _rx) = mpsc::channel();
        let env = HerdrEnv {
            socket: PathBuf::from("/nonexistent/kura-events.sock"),
            ..env(Some("w1"))
        };
        assert_eq!(herdr_session(&env, &tx), Err(false));
    }

    #[test]
    fn nothing_is_followed_outside_an_agent_terminal() {
        assert!(start(&Ade::None, Path::new("/")).is_none());
    }
}
