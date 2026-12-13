//! tmux as an ADE: `Y` types `@path` references into the panes of kura's
//! tmux session where an agent runs.
//!
//! - Detected from `TMUX` (`socket,pid,session`) and `TMUX_PANE` (kura's
//!   own pane, `%N`). Every `tmux` call names that socket (`-S`), so kura
//!   only ever talks to the server it runs in.
//! - The agents are the panes of kura's session
//!   (`list-panes -s -t $TMUX_PANE`) whose foreground program is a known
//!   coding agent ([`agent_kind`]). An agent started through an
//!   interpreter (`node`, `python`, ...) shows as the interpreter in
//!   `pane_current_command`; for those panes the arguments of the
//!   foreground process are read with `ps` ([`foreground`]).
//! - Text goes in with `send-keys -l` (literally, no key names), never
//!   through a shell. Text with control characters is refused: a newline
//!   would press Enter and an escape would type a key ([`check_text`]).
//! - Nothing is typed into a pane in a mode (copy mode, ...: it would take
//!   the text as its keys), nor while `synchronize-panes` is on in the
//!   agent's window or in kura's (the keys would reach other panes, kura's
//!   own among them) ([`Refusal`]). This is checked when the agents are
//!   listed and again just before typing.
//!
//! tmux cannot tell kura when an agent finishes, and kura does not zoom
//! tmux panes ([`super::Feature`]).

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::{targets_at, AdeVars, Agent, Feature, Location, Refusal, Sink, Targets};

/// How long one `tmux` (or `ps`) call may take, so a stuck server cannot
/// freeze kura.
const TMUX_TIMEOUT: Duration = Duration::from_secs(1);
/// The most output read from one call.
const MAX_OUTPUT: u64 = 1 << 20;
/// The most panes looked at.
const MAX_PANES: usize = 1000;

/// The coding agents recognised by their program name.
const AGENTS: &[&str] = &[
    "claude",
    "codex",
    "gemini",
    "opencode",
    "aider",
    "amp",
    "goose",
    "crush",
    "cursor-agent",
    "qwen",
    "copilot",
];

/// What `list-panes` prints per pane. The path goes last: it is the field
/// most likely to hold a tab.
const PANE_FORMAT: &str = "#{pane_id}\t#{session_id}\t#{window_id}\t#{pane_current_command}\t#{pane_synchronized}\t#{pane_in_mode}\t#{pane_tty}\t#{pane_current_path}";

/// What `display` prints of a pane before typing into it.
const STATE_FORMAT: &str = "#{pane_in_mode} #{pane_synchronized}";

/// Where kura sits in tmux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxEnv {
    /// The server's socket, from `TMUX`.
    pub socket: PathBuf,
    /// `TMUX_PANE`: kura's own pane, never a send target.
    pub pane_id: String,
    /// `KURA_SEND_CONFIRM=always`.
    pub send_confirm_always: bool,
}

/// tmux from `TMUX` and `TMUX_PANE` (both needed: without its own pane,
/// kura cannot tell which pane not to type into).
pub fn detect(tmux: Option<&str>, pane: Option<&str>, confirm_always: bool) -> Option<TmuxEnv> {
    let socket = socket_of(tmux?)?;
    let pane = pane?.trim();
    is_pane_id(pane).then(|| TmuxEnv {
        socket,
        pane_id: pane.to_string(),
        send_confirm_always: confirm_always,
    })
}

/// The socket path in `TMUX` (`socket,pid,session`). Split from the right,
/// so a comma in the path stays in it.
pub fn socket_of(tmux: &str) -> Option<PathBuf> {
    let mut parts = tmux.trim().rsplitn(3, ',');
    let (_session, _pid, socket) = (parts.next()?, parts.next()?, parts.next()?);
    (!socket.is_empty()).then(|| PathBuf::from(socket))
}

/// A tmux pane id: `%` and digits.
pub fn is_pane_id(s: &str) -> bool {
    s.strip_prefix('%')
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// One line of `list-panes` ([`PANE_FORMAT`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneRow {
    pub pane_id: String,
    pub session_id: String,
    pub window_id: String,
    /// `pane_current_command`: the foreground program's name.
    pub command: String,
    /// `synchronize-panes` is on in the pane's window.
    pub synchronized: bool,
    /// The pane is in a mode (copy mode, ...).
    pub in_mode: bool,
    /// `pane_tty`, e.g. `/dev/ttys003`.
    pub tty: String,
    pub cwd: Option<PathBuf>,
}

/// Parse `list-panes -F PANE_FORMAT`; lines that do not fit are skipped.
pub fn parse_panes(out: &str) -> Vec<PaneRow> {
    out.lines()
        .filter_map(|line| {
            let mut f = line.splitn(8, '\t');
            let mut next = || f.next().map(String::from);
            let row = PaneRow {
                pane_id: next()?,
                session_id: next()?,
                window_id: next()?,
                command: next()?,
                synchronized: next()? == "1",
                in_mode: next()? == "1",
                tty: next()?,
                cwd: next().filter(|p| !p.is_empty()).map(PathBuf::from),
            };
            is_pane_id(&row.pane_id).then_some(row)
        })
        .take(MAX_PANES)
        .collect()
}

/// The agent a program name stands for: its file name without `.exe`,
/// `.js`, ... is one of [`AGENTS`]. `version_is_claude`: some versions of
/// Claude Code name their process after the version (`2.0.14`).
pub fn agent_kind(program: &str, version_is_claude: bool) -> Option<&'static str> {
    let name = program.rsplit('/').next().unwrap_or(program);
    let stem = [".exe", ".js", ".mjs", ".cjs", ".py"]
        .iter()
        .find_map(|ext| name.strip_suffix(ext))
        .unwrap_or(name);
    if let Some(kind) = AGENTS.iter().find(|a| **a == stem) {
        return Some(kind);
    }
    let version = {
        let parts: Vec<&str> = stem.split('.').collect();
        parts.len() >= 2
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    };
    (version_is_claude && version).then_some("claude")
}

/// Programs that run an agent written for them: the agent is then in the
/// arguments.
pub fn is_interpreter(command: &str) -> bool {
    matches!(command, "node" | "bun" | "deno" | "python" | "Python")
        || command
            .strip_prefix("python3")
            .is_some_and(|v| v.is_empty() || v.starts_with('.'))
}

/// The agent in an interpreter's command line, e.g.
/// `node /usr/local/bin/codex`: the first argument that is not an option.
///
/// `ps` joins the arguments with spaces, so a path with spaces
/// (`node /Users/me/My Tools/codex`) comes in several words: the words
/// after the first are added while they do not look like an argument of
/// their own (an option, or another absolute path). The interpreter's own
/// path must not hold a space.
pub fn kind_from_args(args: &str) -> Option<&'static str> {
    let words: Vec<&str> = args.split(' ').filter(|w| !w.is_empty()).collect();
    let start = words.iter().skip(1).position(|w| !w.starts_with('-'))? + 1;
    let mut path = String::new();
    for (i, word) in words.iter().enumerate().skip(start).take(16) {
        if i > start {
            if word.starts_with('-') || word.starts_with('/') {
                break;
            }
            path.push(' ');
        }
        path.push_str(word);
        if let Some(kind) = agent_kind(&path, false) {
            return Some(kind);
        }
    }
    None
}

/// The foreground process of each terminal, from
/// `ps -o pid=,tpgid=,tty=,args=`: tty name (without `/dev/`) → its
/// command line. The foreground process is the leader of the terminal's
/// foreground process group (`pid == tpgid`).
pub fn foreground(out: &str) -> HashMap<String, String> {
    out.lines()
        .filter_map(|line| {
            // Three columns, then the command line as `ps` prints it, its
            // spaces kept (`kind_from_args` reads them).
            let mut rest = line;
            let mut column = || {
                let t = rest.trim_start();
                let end = t.find(char::is_whitespace).unwrap_or(t.len());
                rest = &t[end..];
                Some(&t[..end]).filter(|c| !c.is_empty())
            };
            let (pid, tpgid, tty) = (column()?, column()?, column()?);
            let args = rest.trim();
            (pid == tpgid).then(|| (tty.to_string(), args.to_string()))
        })
        .take(MAX_PANES)
        .collect()
}

/// A tty name as `ps -t` takes it: without `/dev/`, and only plain
/// characters (it is passed on as an argument).
fn tty_name(tty: &str) -> Option<&str> {
    let name = tty.strip_prefix("/dev/").unwrap_or(tty);
    (!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'/'))
        .then_some(name)
}

/// The agents among the panes. `fg`: [`foreground`], for the panes whose
/// program is an interpreter.
pub fn pane_agents(rows: &[PaneRow], fg: &HashMap<String, String>) -> Vec<Agent> {
    rows.iter()
        .filter_map(|r| {
            let kind = agent_kind(&r.command, true).or_else(|| {
                let name = tty_name(&r.tty)?;
                is_interpreter(&r.command)
                    .then(|| fg.get(name))
                    .flatten()
                    .and_then(|args| kind_from_args(args))
            })?;
            Some(Agent {
                pane_id: r.pane_id.clone(),
                workspace_id: r.session_id.clone(),
                tab_id: r.window_id.clone(),
                agent: Some(kind.to_string()),
                name: None,
                cwd: r.cwd.clone(),
            })
        })
        .collect()
}

/// Why `text` cannot be typed into a pane, if it cannot: a control
/// character would act as a key (a newline presses Enter, an escape starts
/// a key sequence).
pub fn check_text(text: &str) -> Result<(), String> {
    if text.chars().any(char::is_control) {
        return Err("a path has control characters; nothing was typed".into());
    }
    Ok(())
}

/// The `tmux` arguments that type `text` into `pane` as it is.
///
/// tmux reads an argument ending in `;` as the end of a command (and drops
/// the `;`); one ending in `\;` keeps a `;`. So a final `;` is written as
/// `\;`.
pub fn send_args(pane: &str, text: &str) -> Vec<String> {
    let text = match text.strip_suffix(';') {
        Some(rest) => format!("{rest}\\;"),
        None => text.to_string(),
    };
    ["send-keys", "-t", pane, "-l", "--"]
        .into_iter()
        .map(String::from)
        .chain([text])
        .collect()
}

/// The targets `Y` may type into: none while `synchronize-panes` is on in
/// kura's window (`own`), and not the panes in a mode or a synchronized
/// window. `refused` says why, when that leaves agent panes out.
pub fn usable_targets(rows: &[PaneRow], targets: Vec<Agent>, own: &str) -> Targets {
    let row = |pane: &str| rows.iter().find(|r| r.pane_id == pane);
    if row(own).is_some_and(|r| r.synchronized) {
        return Targets {
            agents: Vec::new(),
            refused: (!targets.is_empty()).then_some(Refusal::Synchronized),
        };
    }
    let mut refused = None;
    let agents = targets
        .into_iter()
        .filter(|a| {
            let why = match row(&a.pane_id) {
                Some(r) if r.synchronized => Some(Refusal::Synchronized),
                Some(r) if r.in_mode => Some(Refusal::InMode),
                _ => None,
            };
            if let Some(why) = why {
                // Synchronized says more (it touches kura too).
                if refused != Some(Refusal::Synchronized) {
                    refused = Some(why);
                }
            }
            why.is_none()
        })
        .collect();
    Targets { agents, refused }
}

/// Whether the agent pane may be typed into, from two lines of
/// [`STATE_FORMAT`]: the agent pane's, then kura's. Anything else (a
/// missing line) counts as not allowed.
pub fn check_state(out: &str) -> Result<(), Refusal> {
    let mut lines = out.lines().map(str::trim);
    let (Some(agent), Some(own)) = (lines.next(), lines.next()) else {
        return Err(Refusal::InMode);
    };
    let flags = |l: &str| {
        let mut f = l.split(' ');
        (f.next() == Some("0"), f.next() == Some("0"))
    };
    let ((agent_plain, agent_alone), (_, own_alone)) = (flags(agent), flags(own));
    if !agent_alone || !own_alone {
        return Err(Refusal::Synchronized);
    }
    if !agent_plain {
        return Err(Refusal::InMode);
    }
    Ok(())
}

/// Whether the tmux pane `TMUX_PANE` is the terminal kura runs in: its
/// tty is kura's standard input, output or error. `None` when it cannot
/// be told (no tmux, no answer). Asked once at start, and only inside
/// Herdr.app ([`super::detect`]).
pub fn pane_is_kuras(vars: &AdeVars) -> Option<bool> {
    let env = detect(vars.tmux.as_deref(), vars.tmux_pane.as_deref(), false)?;
    let args = ["display", "-p", "-t", &env.pane_id, "#{pane_tty}"].map(String::from);
    let tty = env.tmux(&args).ok()?;
    let ours: Vec<u64> = ["/dev/stdin", "/dev/stdout", "/dev/stderr"]
        .iter()
        .filter_map(|p| device(std::path::Path::new(p)))
        .collect();
    Some(same_terminal(
        device(std::path::Path::new(tty.trim()))?,
        &ours,
    ))
}

/// The device a terminal file stands for.
fn device(path: &std::path::Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path)
            .ok()
            .map(|m| m.rdev())
            .filter(|&d| d != 0)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Whether the pane's terminal device is one of kura's.
pub fn same_terminal(pane: u64, ours: &[u64]) -> bool {
    ours.contains(&pane)
}

impl TmuxEnv {
    fn tmux(&self, args: &[String]) -> Result<String, String> {
        let mut all = vec!["-S".to_string(), self.socket.to_string_lossy().into_owned()];
        all.extend_from_slice(args);
        run("tmux", &all, TMUX_TIMEOUT)
    }

    /// The panes of kura's session.
    fn panes(&self) -> Result<Vec<PaneRow>, String> {
        let args = ["list-panes", "-s", "-t", &self.pane_id, "-F", PANE_FORMAT].map(String::from);
        Ok(parse_panes(&self.tmux(&args)?))
    }

    /// The panes and agents of kura's session, and where kura sits in it.
    fn scan(&self) -> Result<(Vec<PaneRow>, Vec<Agent>, Location), String> {
        let rows = self.panes()?;
        let own = rows.iter().find(|r| r.pane_id == self.pane_id);
        let here = Location {
            pane: Some(self.pane_id.clone()),
            workspace: own.map(|r| r.session_id.clone()),
            tab: own.map(|r| r.window_id.clone()),
        };
        let ttys: Vec<&str> = rows
            .iter()
            .filter(|r| agent_kind(&r.command, true).is_none() && is_interpreter(&r.command))
            .filter_map(|r| tty_name(&r.tty))
            .collect();
        // Without `ps` these panes are just not agents.
        let fg = if ttys.is_empty() {
            HashMap::new()
        } else {
            let args = ["-o", "pid=,tpgid=,tty=,args=", "-t"]
                .map(String::from)
                .into_iter()
                .chain([ttys.join(",")])
                .collect::<Vec<_>>();
            run("ps", &args, TMUX_TIMEOUT)
                .map(|out| foreground(&out))
                .unwrap_or_default()
        };
        let agents = pane_agents(&rows, &fg);
        Ok((rows, agents, here))
    }
}

impl Sink for TmuxEnv {
    fn location(&self) -> Location {
        Location {
            pane: Some(self.pane_id.clone()),
            ..Location::default()
        }
    }

    fn supports(&self, feature: Feature) -> bool {
        match feature {
            Feature::SendText | Feature::WorktreeAgents => true,
            Feature::DoneEvents | Feature::PaneZoom => false,
        }
    }

    fn agents(&self) -> Result<Vec<Agent>, String> {
        self.scan().map(|(_, agents, _)| agents)
    }

    fn targets(&self) -> Result<Targets, String> {
        let (rows, agents, here) = self.scan()?;
        Ok(usable_targets(
            &rows,
            targets_at(agents, &here),
            &self.pane_id,
        ))
    }

    fn send_text(&self, agent: &Agent, text: &str) -> Result<(), String> {
        check_text(text)?;
        if !is_pane_id(&agent.pane_id) {
            return Err(format!("tmux: not a pane: {}", agent.pane_id));
        }
        // The state may have changed since the agents were listed.
        let args = [
            "display",
            "-p",
            "-t",
            &agent.pane_id,
            STATE_FORMAT,
            ";",
            "display",
            "-p",
            "-t",
            &self.pane_id,
            STATE_FORMAT,
        ]
        .map(String::from);
        if let Err(why) = check_state(&self.tmux(&args)?) {
            return Err(format!("tmux: {}; nothing was typed", why.text().en));
        }
        self.tmux(&send_args(&agent.pane_id, text)).map(|_| ())
    }

    fn send_confirm_always(&self) -> bool {
        self.send_confirm_always
    }
}

/// Run `program` with `args` (no shell) and return its output, giving up
/// after `timeout`: the program runs in a process group of its own, which
/// is killed then.
pub(super) fn run(program: &str, args: &[String], timeout: Duration) -> Result<String, String> {
    run_until(program, args, timeout, &|| false)
}

/// [`run`], also giving up (and killing the process group) once `stopped`
/// says so: what asked is no longer waited for.
pub(super) fn run_until(
    program: &str,
    args: &[String],
    timeout: Duration,
    stopped: super::Stopped<'_>,
) -> Result<String, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0)
    };
    let mut child = cmd.spawn().map_err(|e| format!("{program}: {e}"))?;
    let pgid = i32::try_from(child.id()).unwrap_or(0);
    // Read on threads so a full pipe cannot block the child.
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                let mut buf = Vec::new();
                if let Some(pipe) = pipe {
                    let _ = pipe.take(MAX_OUTPUT).read_to_end(&mut buf);
                }
                String::from_utf8_lossy(&buf).into_owned()
            }))
            .unwrap_or_default()
        })
    };
    let out = read(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let err = read(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() >= deadline => {
                crate::cleanup::kill_group(pgid);
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{program} did not respond"));
            }
            Ok(None) if stopped() => {
                crate::cleanup::kill_group(pgid);
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{program} was stopped"));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(5)),
            Err(e) => return Err(format!("{program}: {e}")),
        }
    };
    let out = out.join().unwrap_or_default();
    let err = err.join().unwrap_or_default();
    if status.success() {
        return Ok(out);
    }
    match err.lines().map(str::trim).find(|l| !l.is_empty()) {
        Some(line) => Err(format!("{program}: {}", crate::archive::shown(line))),
        None => Err(format!("{program} failed ({status})")),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn detects_from_tmux_and_tmux_pane() {
        let env = detect(Some("/tmp/tmux-501/default,123,0"), Some("%4"), true).unwrap();
        assert_eq!(env.socket, PathBuf::from("/tmp/tmux-501/default"));
        assert_eq!(env.pane_id, "%4");
        assert!(env.send_confirm_always);
        // A comma in the socket path stays in it.
        assert_eq!(
            socket_of("/tmp/a,b/s,1,2"),
            Some(PathBuf::from("/tmp/a,b/s"))
        );
    }

    #[test]
    fn needs_a_socket_and_kuras_own_pane() {
        assert_eq!(detect(None, Some("%4"), false), None);
        assert_eq!(detect(Some("/s,1,0"), None, false), None);
        assert_eq!(detect(Some("/s"), Some("%4"), false), None);
        assert_eq!(detect(Some(",1,0"), Some("%4"), false), None);
        for pane in ["", "%", "4", "%4a", "w1:p1", "%-1"] {
            assert_eq!(detect(Some("/s,1,0"), Some(pane), false), None, "{pane}");
        }
    }

    #[test]
    fn parses_list_panes() {
        let out = "%0\t$0\t@0\tclaude\t0\t0\t/dev/ttys001\t/proj\n\
                   %1\t$0\t@1\tzsh\t1\t1\t/dev/ttys002\t/a\tb\n\
                   garbage\n\
                   x\t$0\t@0\tzsh\t0\t0\t/dev/ttys003\t/\n\
                   %2\t$0\t@0\tzsh\t0\t0\t/dev/ttys004\t\n";
        let rows = parse_panes(out);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].command, "claude");
        assert!(!rows[0].synchronized && !rows[0].in_mode);
        assert!(rows[1].synchronized && rows[1].in_mode);
        assert_eq!(rows[0].cwd, Some(PathBuf::from("/proj")));
        // A tab in the path stays in it: the path is the last field.
        assert_eq!(rows[1].cwd, Some(PathBuf::from("/a\tb")));
        assert_eq!(rows[2].cwd, None);
    }

    #[test]
    fn parsing_stops_at_the_pane_limit() {
        let out: String = (0..MAX_PANES + 50)
            .map(|i| format!("%{i}\t$0\t@0\tzsh\t0\t0\t/dev/t\t/\n"))
            .collect();
        assert_eq!(parse_panes(&out).len(), MAX_PANES);
    }

    #[test]
    fn knows_agents_by_program_name() {
        for (program, kind) in [
            ("claude", "claude"),
            // Claude Code's native build.
            ("claude.exe", "claude"),
            ("codex", "codex"),
            (
                "/usr/local/lib/node_modules/@openai/codex/bin/codex.js",
                "codex",
            ),
            ("gemini", "gemini"),
            ("cursor-agent", "cursor-agent"),
        ] {
            assert_eq!(agent_kind(program, true), Some(kind), "{program}");
        }
        // Claude Code installed with npm, named after its version.
        assert_eq!(agent_kind("2.0.14", true), Some("claude"));
        assert_eq!(agent_kind("2.0.14", false), None);
        for program in [
            "zsh", "bash", "vim", "node", "kura", "claude-x", "1", "1.", "v1.2",
        ] {
            assert_eq!(agent_kind(program, true), None, "{program}");
        }
    }

    #[test]
    fn finds_the_agent_an_interpreter_runs() {
        assert!(is_interpreter("node"));
        assert!(is_interpreter("python3"));
        assert!(is_interpreter("python3.12"));
        assert!(!is_interpreter("python3x"));
        assert!(!is_interpreter("zsh"));
        assert_eq!(
            kind_from_args("node /Users/me/.local/bin/codex"),
            Some("codex")
        );
        assert_eq!(
            kind_from_args("node --no-warnings /opt/gemini/bundle/gemini.js -y"),
            Some("gemini")
        );
        // The interpreter itself is never the agent, nor a later argument.
        assert_eq!(kind_from_args("codex"), None);
        assert_eq!(kind_from_args("node server.js codex"), None);
        assert_eq!(kind_from_args("node server.js /usr/bin/codex"), None);
        assert_eq!(kind_from_args("node server.js -x codex"), None);
        // A path with spaces.
        assert_eq!(
            kind_from_args("node /Users/me/My Tools/bin/codex --yolo"),
            Some("codex")
        );
        assert_eq!(
            kind_from_args("python3 /Users/me/a  b/aider.py"),
            Some("aider")
        );
    }

    #[test]
    fn foreground_takes_the_group_leader() {
        let ps = "  87756 87793 ttys035  zsh -f\n\
                  87793 87793 ttys035  node /u/My Tools/codex\n\
                  87795 87793 ttys035  /u/vendor/codex\n\
                    296   296 pts/3    vim a.txt\n\
                  garbage\n";
        let fg = foreground(ps);
        // The command line keeps its spaces.
        assert_eq!(fg["ttys035"], "node /u/My Tools/codex");
        assert_eq!(fg["pts/3"], "vim a.txt");
        assert_eq!(fg.len(), 2);
    }

    fn row(pane: &str, window: &str, command: &str, tty: &str) -> PaneRow {
        PaneRow {
            pane_id: pane.into(),
            session_id: "$0".into(),
            window_id: window.into(),
            command: command.into(),
            synchronized: false,
            in_mode: false,
            tty: tty.into(),
            cwd: Some(PathBuf::from("/proj")),
        }
    }

    #[test]
    fn no_typing_into_synchronized_panes_or_a_pane_in_a_mode() {
        let mut rows = vec![
            row("%0", "@0", "kura", "/dev/a"),
            row("%1", "@0", "claude", "/dev/b"),
            row("%2", "@1", "claude", "/dev/c"),
        ];
        let targets = |rows: &[PaneRow]| {
            let agents = targets_at(pane_agents(rows, &HashMap::new()), &Location::default());
            usable_targets(rows, agents, "%0")
        };
        let ids = |t: &Targets| {
            t.agents
                .iter()
                .map(|a| a.pane_id.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&targets(&rows)), ["%1", "%2"]);
        assert_eq!(targets(&rows).refused, None);

        rows[2].in_mode = true;
        let t = targets(&rows);
        assert_eq!(
            (ids(&t), t.refused),
            (vec!["%1".into()], Some(Refusal::InMode))
        );
        rows[1].synchronized = true;
        let t = targets(&rows);
        assert_eq!((ids(&t), t.refused), (vec![], Some(Refusal::Synchronized)));
        // kura's own window synchronized: nothing at all.
        rows[1].synchronized = false;
        rows[2].in_mode = false;
        rows[0].synchronized = true;
        let t = targets(&rows);
        assert_eq!((ids(&t), t.refused), (vec![], Some(Refusal::Synchronized)));
    }

    #[test]
    fn the_state_is_checked_again_before_typing() {
        assert_eq!(check_state("0 0\n0 0\n"), Ok(()));
        assert_eq!(check_state("1 0\n0 0\n"), Err(Refusal::InMode));
        assert_eq!(check_state("0 1\n0 1\n"), Err(Refusal::Synchronized));
        assert_eq!(check_state("0 0\n0 1\n"), Err(Refusal::Synchronized));
        // Not the expected answer: not typed.
        for odd in ["", "0 0\n", "x\ny\n"] {
            assert!(check_state(odd).is_err(), "{odd:?}");
        }
    }

    #[test]
    fn the_pane_is_kuras_when_its_terminal_is() {
        assert!(same_terminal(7, &[3, 7]));
        assert!(!same_terminal(7, &[3]));
        assert!(!same_terminal(7, &[]));
    }

    #[test]
    fn agents_are_the_panes_running_one() {
        let rows = [
            row("%0", "@0", "kura", "/dev/ttys001"),
            row("%1", "@0", "claude.exe", "/dev/ttys002"),
            row("%2", "@1", "zsh", "/dev/ttys003"),
            row("%3", "@1", "node", "/dev/ttys004"),
            row("%4", "@1", "node", "/dev/ttys005"),
        ];
        let fg = HashMap::from([
            ("ttys004".to_string(), "node /bin/codex".to_string()),
            ("ttys005".to_string(), "node server.js".to_string()),
            // Not an interpreter's pane: its arguments are not looked at.
            ("ttys003".to_string(), "zsh /bin/codex".to_string()),
        ]);
        let agents = pane_agents(&rows, &fg);
        let found: Vec<_> = agents
            .iter()
            .map(|a| (a.pane_id.as_str(), a.agent.as_deref().unwrap()))
            .collect();
        assert_eq!(found, [("%1", "claude"), ("%3", "codex")]);
        assert_eq!(agents[0].label(), "claude (%1)");
        assert_eq!(agents[0].cwd, Some(PathBuf::from("/proj")));
    }

    #[test]
    fn targets_skip_own_pane_and_put_own_window_first() {
        let agents = pane_agents(
            &[
                row("%1", "@1", "claude", "/dev/a"),
                row("%2", "@0", "claude", "/dev/b"),
                row("%0", "@0", "claude", "/dev/c"),
            ],
            &HashMap::new(),
        );
        let here = Location {
            pane: Some("%0".into()),
            workspace: Some("$0".into()),
            tab: Some("@0".into()),
        };
        let ids: Vec<_> = targets_at(agents, &here)
            .into_iter()
            .map(|a| a.pane_id)
            .collect();
        assert_eq!(ids, ["%2", "%1"]);
    }

    #[test]
    fn refuses_text_with_control_characters() {
        assert!(check_text("@src/a.rs @\"b c\" ").is_ok());
        assert!(check_text("@日本語.md ").is_ok());
        for bad in ["@a\n ", "@a\r ", "@a\u{1b}[A ", "@a\t ", "@a\u{7f} "] {
            assert!(check_text(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn send_args_type_literally_and_keep_a_final_semicolon() {
        assert_eq!(
            send_args("%3", "@a "),
            ["send-keys", "-t", "%3", "-l", "--", "@a "]
        );
        // `-x` after `--` is text, not an option.
        assert_eq!(send_args("%3", "-x")[5], "-x");
        assert_eq!(send_args("%3", "fix;")[5], "fix\\;");
        assert_eq!(send_args("%3", "a\\;")[5], "a\\\\;");
        assert_eq!(send_args("%3", "a; b")[5], "a; b");
    }

    #[test]
    fn run_gives_up_on_a_stuck_command() {
        let start = Instant::now();
        let err = run("sleep", &["5".to_string()], Duration::from_millis(100)).unwrap_err();
        assert_eq!(err, "sleep did not respond");
        assert!(start.elapsed() < Duration::from_secs(2));
        let err = run("ls", &["/nonexistent/kura-test".to_string()], TMUX_TIMEOUT).unwrap_err();
        assert!(err.starts_with("ls: "), "{err}");
    }

    /// A tmux server of the test's own (`-L kura-test-…` under a temporary
    /// `TMUX_TMPDIR`), killed when dropped.
    pub struct TestServer {
        name: String,
        dir: tempfile::TempDir,
    }

    /// kura's pane and an agent's pane in a [`TestServer`].
    pub struct WithAgent {
        /// What kura detects in its pane.
        pub env: TmuxEnv,
        pub kura_pane: String,
        pub agent_pane: String,
    }

    impl TestServer {
        /// `None` (after saying why) without tmux or where its socket
        /// cannot be made.
        pub fn start() -> Option<Self> {
            use std::sync::atomic::{AtomicU32, Ordering};
            static N: AtomicU32 = AtomicU32::new(0);
            if Command::new("tmux")
                .arg("-V")
                .output()
                .map_or(true, |o| !o.status.success())
            {
                eprintln!("skipped: tmux is not installed");
                return None;
            }
            let dir = crate::test_socket::short_dir("kt")?;
            let name = format!(
                "kura-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            );
            let server = TestServer { name, dir };
            let args = ["new-session", "-d", "-s", "t", "-x", "200", "-y", "20"];
            let ok = server
                .cmd(&args)
                .arg("cat")
                .status()
                .is_ok_and(|s| s.success());
            if !ok {
                eprintln!("skipped: could not start a tmux server");
                return None;
            }
            Some(server)
        }

        fn cmd(&self, args: &[&str]) -> Command {
            let mut c = Command::new("tmux");
            c.env("TMUX_TMPDIR", self.dir.path())
                .env_remove("TMUX")
                .env_remove("TMUX_PANE")
                .args(["-L", &self.name, "-f", "/dev/null"])
                .args(args)
                .stdin(Stdio::null());
            c
        }

        pub fn out(&self, args: &[&str]) -> String {
            let o = self.cmd(args).output().unwrap();
            String::from_utf8_lossy(&o.stdout).trim_end().to_string()
        }

        /// A Python script named `name` that waits for input, as a command
        /// line. It stands for an agent: a copy of `cat` named `claude` is
        /// killed by macOS, and `pane_current_command` follows the real
        /// program, not a link's name. So this also goes through `ps`
        /// ([`foreground`]).
        fn fake_agent(&self, name: &str) -> String {
            let script = self.dir.path().join(name);
            std::fs::write(&script, "import sys\nsys.stdin.read()\n").unwrap();
            format!("python3 {}", script.display())
        }

        /// Make the first pane kura's and add an agent pane working in
        /// `cwd`; wait until kura's pane sees both. kura's pane runs a fake
        /// `claude` too, so it would be a target if kura's own pane were
        /// not left out. `None` without python3.
        pub fn with_agent(&self, cwd: &std::path::Path) -> Option<WithAgent> {
            if Command::new("python3").arg("-V").output().is_err() {
                eprintln!("skipped: python3 is not installed");
                return None;
            }
            let kura_pane = self.out(&["display", "-p", "-t", "t", "#{pane_id}"]);
            let kura = self.fake_agent("claude.py");
            self.out(&["respawn-pane", "-k", "-t", &kura_pane, &kura]);
            let run = self.fake_agent("codex.py");
            let cwd = cwd.to_string_lossy();
            let agent_pane = self.out(&[
                "split-window",
                "-d",
                "-P",
                "-F",
                "#{pane_id}",
                "-t",
                "t",
                "-c",
                &cwd,
                &run,
            ]);
            let socket = self.out(&["display", "-p", "-t", "t", "#{socket_path}"]);
            let env = detect(Some(&format!("{socket},1,0")), Some(&kura_pane), false).unwrap();
            // `pane_current_command` may lag behind the start of the program.
            let deadline = Instant::now() + Duration::from_secs(5);
            while env.agents().unwrap().len() < 2 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
            Some(WithAgent {
                env,
                kura_pane,
                agent_pane,
            })
        }

        /// What `pane` shows once it shows `until` (or after 5 s), and the
        /// line its cursor is on.
        pub fn shown(&self, pane: &str, until: &str) -> (String, String) {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let shown = self.out(&["capture-pane", "-p", "-t", pane]);
                if shown.contains(until) || Instant::now() > deadline {
                    let y = self.out(&["display", "-p", "-t", pane, "#{cursor_y}"]);
                    return (shown, y);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        /// Turn `synchronize-panes` on or off in the window.
        pub fn synchronize(&self, on: bool) {
            let value = if on { "on" } else { "off" };
            self.out(&["set-window-option", "-t", "t", "synchronize-panes", value]);
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            let _ = self.cmd(&["kill-server"]).status();
        }
    }

    #[cfg(unix)]
    #[test]
    fn types_into_an_agent_pane_of_a_real_tmux() {
        let Some(server) = TestServer::start() else {
            return;
        };
        let Some(w) = server.with_agent(std::path::Path::new("/")) else {
            return;
        };
        // Both panes run an agent; kura's own is left out.
        assert_eq!(w.env.agents().unwrap().len(), 2);
        let targets = w.env.targets().unwrap();
        assert_eq!(targets.refused, None);
        let targets = targets.agents;
        assert_eq!(targets.len(), 1, "{targets:?}");
        assert_eq!(targets[0].pane_id, w.agent_pane);
        assert_eq!(targets[0].agent.as_deref(), Some("codex"));
        assert_eq!(targets[0].cwd.as_deref(), Some(std::path::Path::new("/")));

        let text = "@a -x @\"b c;\" 日本語 #{pane_id} fix;";
        w.env.send_text(&targets[0], text).unwrap();
        let (shown, cursor_y) = server.shown(&w.agent_pane, "fix;");
        // Typed as it is, on one line: Enter was not pressed.
        assert_eq!(shown, text);
        assert_eq!(cursor_y, "0");
        // kura's own pane got nothing.
        assert_eq!(server.out(&["capture-pane", "-p", "-t", &w.kura_pane]), "");
        // Control characters are refused before tmux is asked.
        assert!(w.env.send_text(&targets[0], "@a\n").is_err());
        let (_, cursor_y) = server.shown(&w.agent_pane, "");
        assert_eq!(cursor_y, "0");
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_typed_while_the_panes_are_synchronized() {
        let Some(server) = TestServer::start() else {
            return;
        };
        let Some(w) = server.with_agent(std::path::Path::new("/")) else {
            return;
        };
        let agent = w.env.targets().unwrap().agents.remove(0);
        server.synchronize(true);
        let t = w.env.targets().unwrap();
        assert_eq!(t.agents, []);
        assert_eq!(t.refused, Some(Refusal::Synchronized));
        // Also when the agent was chosen before the panes were synchronized.
        let err = w.env.send_text(&agent, "@my.txt ").unwrap_err();
        assert!(err.contains("synchronize-panes"), "{err}");
        server.synchronize(false);
        for pane in [&w.kura_pane, &w.agent_pane] {
            assert_eq!(
                server.out(&["capture-pane", "-p", "-t", pane]),
                "",
                "{pane}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_typed_into_a_pane_in_copy_mode() {
        let Some(server) = TestServer::start() else {
            return;
        };
        let Some(w) = server.with_agent(std::path::Path::new("/")) else {
            return;
        };
        let agent = w.env.targets().unwrap().agents.remove(0);
        server.out(&["copy-mode", "-t", &w.agent_pane]);
        let t = w.env.targets().unwrap();
        assert_eq!(t.agents, []);
        assert_eq!(t.refused, Some(Refusal::InMode));
        let err = w.env.send_text(&agent, "@a ").unwrap_err();
        assert!(err.contains("mode"), "{err}");
        // Still in copy mode: kura does not take the pane out of it.
        assert_eq!(
            server.out(&["display", "-p", "-t", &w.agent_pane, "#{pane_in_mode}"]),
            "1"
        );
        server.out(&["send-keys", "-t", &w.agent_pane, "-X", "cancel"]);
        assert_eq!(server.out(&["capture-pane", "-p", "-t", &w.agent_pane]), "");
    }

    #[cfg(unix)]
    #[test]
    fn a_dead_server_is_an_error_not_a_hang() {
        let Some(dir) = crate::test_socket::short_dir("kt") else {
            return;
        };
        let env = TmuxEnv {
            socket: dir.path().join("none"),
            pane_id: "%0".into(),
            send_confirm_always: false,
        };
        if Command::new("tmux").arg("-V").output().is_err() {
            return;
        }
        let err = env.targets().unwrap_err();
        assert!(err.starts_with("tmux"), "{err}");
    }
}
