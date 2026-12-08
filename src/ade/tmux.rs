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
//!
//! tmux cannot tell kura when an agent finishes, and kura does not zoom
//! tmux panes ([`super::Feature`]).

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::{targets_at, Agent, Feature, Location, Sink};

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
const PANE_FORMAT: &str = "#{pane_id}\t#{session_id}\t#{window_id}\t#{pane_current_command}\t#{pane_tty}\t#{pane_current_path}";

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
    /// `pane_tty`, e.g. `/dev/ttys003`.
    pub tty: String,
    pub cwd: Option<PathBuf>,
}

/// Parse `list-panes -F PANE_FORMAT`; lines that do not fit are skipped.
pub fn parse_panes(out: &str) -> Vec<PaneRow> {
    out.lines()
        .filter_map(|line| {
            let mut f = line.splitn(6, '\t');
            let mut next = || f.next().map(String::from);
            let row = PaneRow {
                pane_id: next()?,
                session_id: next()?,
                window_id: next()?,
                command: next()?,
                tty: next()?,
                cwd: next().filter(|p| !p.is_empty()).map(PathBuf::from),
            };
            is_pane_id(&row.pane_id).then_some(row)
        })
        .take(MAX_PANES)
        .collect()
}

/// The agent a program name stands for: its file name without `.exe`,
/// `.js`, ... is one of [`AGENTS`]. `version_is_claude`: Claude Code
/// installed with npm names its process after its version (`2.0.14`).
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
pub fn kind_from_args(args: &str) -> Option<&'static str> {
    args.split_whitespace()
        .skip(1)
        .find(|a| !a.starts_with('-'))
        .and_then(|a| agent_kind(a, false))
}

/// The foreground process of each terminal, from
/// `ps -o pid=,tpgid=,tty=,args=`: tty name (without `/dev/`) → its
/// command line. The foreground process is the leader of the terminal's
/// foreground process group (`pid == tpgid`).
pub fn foreground(out: &str) -> HashMap<String, String> {
    out.lines()
        .filter_map(|line| {
            let mut f = line.split_whitespace();
            let (pid, tpgid, tty) = (f.next()?, f.next()?, f.next()?);
            (pid == tpgid).then(|| (tty.to_string(), f.collect::<Vec<_>>().join(" ")))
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

    /// The agents of kura's session and where kura sits in it.
    fn scan(&self) -> Result<(Vec<Agent>, Location), String> {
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
        Ok((pane_agents(&rows, &fg), here))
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
        self.scan().map(|(agents, _)| agents)
    }

    fn targets(&self) -> Result<Vec<Agent>, String> {
        let (agents, here) = self.scan()?;
        Ok(targets_at(agents, &here))
    }

    fn send_text(&self, agent: &Agent, text: &str) -> Result<(), String> {
        check_text(text)?;
        if !is_pane_id(&agent.pane_id) {
            return Err(format!("tmux: not a pane: {}", agent.pane_id));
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
fn run(program: &str, args: &[String], timeout: Duration) -> Result<String, String> {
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
        let out = "%0\t$0\t@0\tclaude\t/dev/ttys001\t/proj\n\
                   %1\t$0\t@1\tzsh\t/dev/ttys002\t/a\tb\n\
                   garbage\n\
                   x\t$0\t@0\tzsh\t/dev/ttys003\t/\n\
                   %2\t$0\t@0\tzsh\t/dev/ttys004\t\n";
        let rows = parse_panes(out);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].command, "claude");
        assert_eq!(rows[0].cwd, Some(PathBuf::from("/proj")));
        // A tab in the path stays in it: the path is the last field.
        assert_eq!(rows[1].cwd, Some(PathBuf::from("/a\tb")));
        assert_eq!(rows[2].cwd, None);
    }

    #[test]
    fn parsing_stops_at_the_pane_limit() {
        let out: String = (0..MAX_PANES + 50)
            .map(|i| format!("%{i}\t$0\t@0\tzsh\t/dev/t\t/\n"))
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
    }

    #[test]
    fn foreground_takes_the_group_leader() {
        let ps = "  87756 87793 ttys035  zsh -f\n\
                  87793 87793 ttys035  node /u/.local/bin/codex\n\
                  87795 87793 ttys035  /u/vendor/codex\n\
                  91000 91000 ttys036  vim a.txt\n";
        let fg = foreground(ps);
        assert_eq!(fg["ttys035"], "node /u/.local/bin/codex");
        assert_eq!(fg["ttys036"], "vim a.txt");
        assert_eq!(fg.len(), 2);
    }

    fn row(pane: &str, window: &str, command: &str, tty: &str) -> PaneRow {
        PaneRow {
            pane_id: pane.into(),
            session_id: "$0".into(),
            window_id: window.into(),
            command: command.into(),
            tty: tty.into(),
            cwd: Some(PathBuf::from("/proj")),
        }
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
    /// `TMUX_TMPDIR`), killed when dropped. Its first pane, `cat`, stands
    /// for kura's.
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

        /// Add an agent pane working in `cwd`, and wait until kura's pane
        /// sees it. The agent is a Python script named `codex.py` that
        /// waits for input: a copy of `cat` named `claude` is killed by
        /// macOS, and `pane_current_command` follows the real program, not
        /// a link's name. So this also goes through `ps` ([`foreground`]).
        /// `None` without python3.
        pub fn with_agent(&self, cwd: &std::path::Path) -> Option<WithAgent> {
            if Command::new("python3").arg("-V").output().is_err() {
                eprintln!("skipped: python3 is not installed");
                return None;
            }
            let kura_pane = self.out(&["display", "-p", "-t", "t", "#{pane_id}"]);
            let script = self.dir.path().join("codex.py");
            std::fs::write(&script, "import sys\nsys.stdin.read()\n").unwrap();
            let run = format!("python3 {}", script.display());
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
            while env.targets().unwrap().is_empty() && Instant::now() < deadline {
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
        let targets = w.env.targets().unwrap();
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
