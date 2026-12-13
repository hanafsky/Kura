//! Rex as an ADE: `Y` types `@path` references into the blocks (panes) of
//! kura's Rex session where an agent runs.
//!
//! - Detected from `REX_BLOCK` (kura's own block, `block:<uuid>`). kura
//!   talks through the `rex` command: the one in `REX_BIN_DIR` when Rex
//!   set it, else the one on `PATH`. Every call names the server Rex gave
//!   (`REX_SERVER`, `-S`), never starts one (`--autostart=false`) and names
//!   kura's own block as the session (`-s`), so kura only ever reaches the
//!   session it runs in.
//! - The agents are the terminal blocks of that session
//!   (`rex block ls --json`) whose foreground program is a known coding
//!   agent. Rex tells the foreground process of a block with the block
//!   method `process` (`rex block call -b BLOCK process`): its name, the
//!   path it was started through, its first argument, the script an
//!   interpreter runs, and its working directory ([`process_agent`]). Only
//!   the foreground process counts: text typed into a block goes to it.
//! - Text goes in with `rex send -b BLOCK -- TEXT` (typed as it is, no
//!   Enter), never through a shell. Text with control characters is
//!   refused, as in tmux ([`super::tmux::check_text`]). The foreground
//!   process is asked again just before typing.
//! - Looking for the agents is bounded in all, not only per call
//!   ([`TARGETS_TIMEOUT`]). The blocks that gave no answer in time, and
//!   those beyond [`MAX_BLOCKS`], are counted ([`Survey::unasked`]), and
//!   `W` says so.
//!
//! Rex has no way to tell kura that an agent finished its turn (a block's
//! `program_status` only holds what a program reported itself with OSC
//! 7501), and kura does not zoom Rex blocks ([`super::Feature`]).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::Value;

use super::tmux::{agent_kind, check_text};
use super::{targets_at, Agent, Feature, Location, Sink, Stopped, Survey, Targets};

/// How long one `rex` call may take, so a stuck server cannot freeze kura.
/// `rex` is told the limit of each call too (`--timeout`).
const REX_TIMEOUT: Duration = Duration::from_secs(2);
/// The most blocks asked for their process, and how many at a time.
const MAX_BLOCKS: usize = 64;
const AT_A_TIME: usize = 8;
/// How long looking for the agents may take in all (the list and every
/// block's process), for `Y` and for `W` alike: both ask on a background
/// thread.
const TARGETS_TIMEOUT: Duration = Duration::from_secs(4);
/// What a `rex` call that ran out of time fails with.
const NO_ANSWER: &str = "rex did not respond";
/// A call that failed this close to its limit ran out of time: `rex` is
/// told the same limit (`--timeout`) and may give up on its own, with an
/// error of its own, just before kura stops it.
const LIMIT_SLACK: Duration = Duration::from_millis(250);
/// How long asking what is in front of a block may take just before typing
/// into it. Typing then has [`REX_TIMEOUT`] of its own.
const RECHECK_TIMEOUT: Duration = Duration::from_secs(1);
/// The longest block or window id taken.
const MAX_ID: usize = 128;
/// The block type of a terminal.
const TERMINAL: &str = "com.superlogical.terminal";

/// Where kura sits in Rex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RexEnv {
    /// The `rex` command.
    pub program: PathBuf,
    /// `REX_SERVER`: the server kura's block belongs to.
    pub server: Option<String>,
    /// `REX_BLOCK`: kura's own block, never a send target.
    pub block_id: String,
    /// `KURA_SEND_CONFIRM=always`.
    pub send_confirm_always: bool,
}

/// Rex from `REX_BLOCK` (needed: without its own block, kura can tell
/// neither its session nor which block not to type into), `REX_SERVER` and
/// `REX_BIN_DIR` (used only when it is an absolute path; else `rex` is
/// looked up on `PATH`).
pub fn detect(
    block: Option<&str>,
    server: Option<&str>,
    bin_dir: Option<&str>,
    confirm_always: bool,
) -> Option<RexEnv> {
    let block = block?.trim();
    fn filled(v: Option<&str>) -> Option<&str> {
        v.map(str::trim).filter(|s| !s.is_empty())
    }
    is_block_id(block).then(|| RexEnv {
        program: filled(bin_dir)
            .map(PathBuf::from)
            .filter(|d| d.is_absolute())
            .map_or_else(|| PathBuf::from("rex"), |d| d.join("rex")),
        server: filled(server).map(String::from),
        block_id: block.to_string(),
        send_confirm_always: confirm_always,
    })
}

/// A Rex id of `kind` (`block`, `window`): `kind:` and then letters,
/// digits and `-` (a UUID). Never an option or a label.
fn is_id(kind: &str, s: &str) -> bool {
    s.len() <= MAX_ID
        && s.strip_prefix(kind)
            .and_then(|rest| rest.strip_prefix(':'))
            .is_some_and(|id| {
                !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
}

/// A full Rex block id: `block:<uuid>`.
pub fn is_block_id(s: &str) -> bool {
    is_id("block", s)
}

/// A block id as shown: its last 8 characters, as Rex shortens ids itself
/// (and takes them back: an id's end names the block).
pub fn short_id(block: &str) -> &str {
    if !is_block_id(block) {
        return block;
    }
    let id = &block["block:".len()..];
    &id[id.len().saturating_sub(8)..]
}

/// One terminal block of `rex block ls`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockRow {
    pub block_id: String,
    /// The window (tab) the block sits in.
    pub window_id: String,
}

/// Parse `rex block ls --json`: the terminal blocks placed in a window
/// ([`MAX_BLOCKS`] at most), and how many more there were, `own` (kura's
/// block, never asked) aside. Other block types, detached blocks and
/// entries that do not fit are skipped.
pub fn parse_blocks(out: &str, own: &str) -> Result<(Vec<BlockRow>, usize), String> {
    let v: Option<Value> = serde_json::from_str(out).ok();
    let blocks = v
        .as_ref()
        .and_then(|v| v.get("blocks"))
        .and_then(Value::as_array)
        .ok_or("rex: unexpected block list")?;
    let mut fitting = blocks.iter().filter_map(|b| {
        let s = |k: &str| b.get(k).and_then(Value::as_str);
        let (block, window) = (s("block_id")?, s("window_id")?);
        (s("creator_name") == Some(TERMINAL)
            && s("placement").is_none_or(|p| p == "placed")
            && is_block_id(block)
            && is_id("window", window))
        .then(|| BlockRow {
            block_id: block.to_string(),
            window_id: window.to_string(),
        })
    });
    let rows: Vec<BlockRow> = fitting.by_ref().take(MAX_BLOCKS).collect();
    Ok((rows, fitting.filter(|r| r.block_id != own).count()))
}

/// The agent one process of a block's `process` reply is: by the script an
/// interpreter runs, the path it was started through, its first argument or
/// its name. Claude Code's native build runs from a file named after its
/// version (`2.0.14`), so a name like that counts as Claude Code too.
fn kind_of(process: &Value) -> Option<&'static str> {
    let s = |k: &str| process.get(k).and_then(Value::as_str);
    ["script", "invoked_path", "argv0", "name"]
        .into_iter()
        .filter_map(s)
        .find_map(|program| agent_kind(program, false))
        .or_else(|| agent_kind(s("name")?, true))
}

/// The agent in front of a block, from the reply of its `process` method:
/// its kind and working directory. Only the foreground process counts, as
/// with tmux: what kura types goes to that program, so a block where an
/// agent has put an editor, a pager or a shell in front is not a target
/// (`@b` typed into vim would run a macro). `None` when no agent is in
/// front (or the reply does not fit).
pub fn process_agent(out: &str) -> Option<(&'static str, Option<PathBuf>)> {
    let v: Value = serde_json::from_str(out).ok()?;
    let p = v.get("foreground")?;
    let cwd = p.get("cwd").and_then(Value::as_str).map(PathBuf::from);
    Some((kind_of(p)?, cwd))
}

/// The agent in front of a block ([`process_agent`]): its kind and working
/// directory.
type Front = Option<(&'static str, Option<PathBuf>)>;

/// The agents among the blocks; `probe` gives the agent of one block
/// ([`process_agent`]).
pub fn block_agents(
    rows: &[BlockRow],
    probe: impl Fn(&BlockRow) -> Option<(&'static str, Option<PathBuf>)>,
) -> Vec<Agent> {
    rows.iter()
        .filter_map(|r| {
            let (kind, cwd) = probe(r)?;
            Some(Agent {
                pane_id: r.block_id.clone(),
                // Only kura's session is listed.
                workspace_id: String::new(),
                tab_id: r.window_id.clone(),
                agent: Some(kind.to_string()),
                name: None,
                cwd,
            })
        })
        .collect()
}

impl RexEnv {
    /// The options every `rex` call starts with.
    fn global_args(&self) -> Vec<String> {
        let mut args = vec![
            "--autostart=false".to_string(),
            "--color".to_string(),
            "never".to_string(),
        ];
        if let Some(server) = &self.server {
            args.extend(["-S".to_string(), server.clone()]);
        }
        args
    }

    /// The arguments that list the blocks of kura's session (a block's id
    /// also names the session that holds it).
    pub fn list_args(&self) -> Vec<String> {
        let mut args = self.global_args();
        args.extend(["block", "ls", "-s", &self.block_id, "--json"].map(String::from));
        args
    }

    /// The arguments that ask for the processes of `block`.
    pub fn process_args(&self, block: &str) -> Vec<String> {
        let mut args = self.global_args();
        args.extend(
            [
                "block",
                "call",
                "-s",
                &self.block_id,
                "-b",
                block,
                "process",
            ]
            .map(String::from),
        );
        args
    }

    /// The arguments that type `text` into `block` as it is: after `--`,
    /// so text that starts with `-` is not read as an option.
    pub fn send_args(&self, block: &str, text: &str) -> Vec<String> {
        let mut args = self.global_args();
        args.extend(["send", "-s", &self.block_id, "-b", block, "--", text].map(String::from));
        args
    }

    /// The limit of one call as `rex` takes it (`--timeout`), in whole
    /// milliseconds.
    pub fn timeout_arg(limit: Duration) -> String {
        format!("{}ms", limit.as_millis().max(1))
    }

    /// Run `rex` for `limit` at most: it is told so (`--timeout`), and
    /// stopped then if it is still running.
    fn rex(&self, args: &[String], limit: Duration) -> Result<String, String> {
        self.rex_stoppable(args, limit, &|| false)
    }

    /// [`RexEnv::rex`], also stopped once `stopped` says so.
    fn rex_stoppable(
        &self,
        args: &[String],
        limit: Duration,
        stopped: Stopped<'_>,
    ) -> Result<String, String> {
        let program = self.program.to_string_lossy();
        let mut all = vec!["--timeout".to_string(), Self::timeout_arg(limit)];
        all.extend_from_slice(args);
        // The path of the command says nothing in the status line.
        super::tmux::run_until(&program, &all, limit, stopped).map_err(|e| {
            match e.strip_prefix(program.as_ref()) {
                Some(rest) => format!("rex{rest}"),
                None => e,
            }
        })
    }

    /// Run `rex`, giving up at `deadline` (and after [`REX_TIMEOUT`]),
    /// or once `stopped`. The second value: it failed for want of time
    /// (by the clock, whoever gave up first and whatever the error says).
    fn rex_until(
        &self,
        args: &[String],
        deadline: Instant,
        stopped: Stopped<'_>,
    ) -> (Result<String, String>, bool) {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return (Err(NO_ANSWER.into()), true);
        }
        let limit = left.min(REX_TIMEOUT);
        let started = Instant::now();
        let out = self.rex_stoppable(args, limit, stopped);
        let late = out.is_err() && started.elapsed().saturating_add(LIMIT_SLACK) >= limit;
        (out, late)
    }

    /// The agent in each of `rows` (same order), asking a few blocks at a
    /// time. Every question ends at `deadline`, so the wait for a group of
    /// them does too; the blocks not asked by then are not agents, and
    /// are counted (the second value): never asked, or asked and not
    /// answered in time. A block that says at once that it cannot be
    /// asked (it is gone) was asked. Once `stopped`, no more are asked
    /// and those being asked are let go.
    fn probe_all(
        &self,
        rows: &[BlockRow],
        deadline: Instant,
        stopped: Stopped<'_>,
    ) -> (Vec<Front>, usize) {
        let mut found = Vec::with_capacity(rows.len());
        let mut unasked = 0_usize;
        for chunk in rows.chunks(AT_A_TIME) {
            if Instant::now() >= deadline || stopped() {
                break;
            }
            std::thread::scope(|scope| {
                let jobs: Vec<_> = chunk
                    .iter()
                    .map(|row| {
                        scope.spawn(|| {
                            // A block that cannot be asked is not an agent.
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                let args = self.process_args(&row.block_id);
                                match self.rex_until(&args, deadline, stopped) {
                                    (Ok(out), _) => (process_agent(&out), false),
                                    // Out of time, or a block that is gone.
                                    (Err(_), late) => (None, late),
                                }
                            }))
                            .unwrap_or_default()
                        })
                    })
                    .collect();
                for job in jobs {
                    let (agent, late) = job.join().unwrap_or_default();
                    found.push(agent);
                    unasked = unasked.saturating_add(usize::from(late));
                }
            });
        }
        unasked = unasked.saturating_add(rows.len().saturating_sub(found.len()));
        found.resize(rows.len(), None);
        (found, unasked)
    }

    /// The agents of kura's session, and where kura sits in it, within
    /// `budget` in all. An error once `stopped`: nobody waits for it.
    fn scan(&self, budget: Duration, stopped: Stopped<'_>) -> Result<(Survey, Location), String> {
        let deadline = Instant::now() + budget;
        let list = self.rex_until(&self.list_args(), deadline, stopped).0?;
        let (rows, beyond) = parse_blocks(&list, &self.block_id)?;
        let here = Location {
            pane: Some(self.block_id.clone()),
            workspace: None,
            tab: rows
                .iter()
                .find(|r| r.block_id == self.block_id)
                .map(|r| r.window_id.clone()),
        };
        // kura's own block is not asked: it is never a target.
        let others: Vec<BlockRow> = rows
            .into_iter()
            .filter(|r| r.block_id != self.block_id)
            .collect();
        let (found, unasked) = self.probe_all(&others, deadline, stopped);
        if stopped() {
            return Err("rex: stopped".into());
        }
        let agents = block_agents(&others, |row| {
            let i = others.iter().position(|r| r.block_id == row.block_id)?;
            found.get(i).cloned().flatten()
        });
        let unasked = unasked.saturating_add(beyond);
        Ok((Survey { agents, unasked }, here))
    }
}

impl Sink for RexEnv {
    fn location(&self) -> Location {
        Location {
            pane: Some(self.block_id.clone()),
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
        self.survey(&|| false).map(|found| found.agents)
    }

    fn survey(&self, stopped: Stopped<'_>) -> Result<Survey, String> {
        self.scan(TARGETS_TIMEOUT, stopped).map(|(found, _)| found)
    }

    fn targets(&self) -> Result<Targets, String> {
        let (found, here) = self.scan(TARGETS_TIMEOUT, &|| false)?;
        Ok(Targets {
            agents: targets_at(found.agents, &here),
            refused: None,
        })
    }

    fn send_text(&self, agent: &Agent, text: &str) -> Result<(), String> {
        check_text(text)?;
        if !is_block_id(&agent.pane_id) {
            return Err(format!("rex: not a block: {}", agent.pane_id));
        }
        if agent.pane_id == self.block_id {
            return Err("rex: kura's own block; nothing was typed".into());
        }
        // What is in front may have changed since the agents were listed
        // (the agent opened an editor, or ended): asked again.
        let front = self.rex(&self.process_args(&agent.pane_id), RECHECK_TIMEOUT)?;
        if process_agent(&front).is_none() {
            return Err("rex: the agent is not in front of its block; nothing was typed".into());
        }
        // A limit of its own, however long the question took: `rex send`
        // cut short after Rex took the text would report an error for text
        // that was typed, and the next `Y` would type it twice.
        self.rex(&self.send_args(&agent.pane_id, text), REX_TIMEOUT)
            .map(|_| ())
    }

    fn send_confirm_always(&self) -> bool {
        self.send_confirm_always
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::path::Path;

    const OWN: &str = "block:01a26c43-fcbc-7eb9-b46b-564dcd5f9bf8";
    const AGENT: &str = "block:01a26c44-b62e-73d8-ae80-7f5aefce2065";
    const OTHER: &str = "block:01a26c44-b690-75df-8804-2fa98d1e9720";
    const WIN_A: &str = "window:01a26c43-fd0d-7b62-899e-a84d24b474c6";
    const WIN_B: &str = "window:01a26c44-b6ae-77cc-8428-1dd59dfb9e14";

    fn env(program: &Path) -> RexEnv {
        RexEnv {
            program: program.to_path_buf(),
            server: Some("unix:///run/rex/server.sock".into()),
            block_id: OWN.into(),
            send_confirm_always: false,
        }
    }

    #[test]
    fn detects_from_rex_block() {
        let found = detect(
            Some(OWN),
            Some("unix:///run/rex/server.sock"),
            Some("/Apps/Rex Server.app/Contents/MacOS"),
            true,
        )
        .unwrap();
        assert_eq!(found.block_id, OWN);
        assert_eq!(
            found.program,
            PathBuf::from("/Apps/Rex Server.app/Contents/MacOS/rex")
        );
        assert_eq!(found.server.as_deref(), Some("unix:///run/rex/server.sock"));
        assert!(found.send_confirm_always);
        // Without `REX_BIN_DIR` and `REX_SERVER`: `rex` from `PATH`, and
        // the server it finds itself.
        let bare = detect(Some(OWN), None, Some(" "), false).unwrap();
        assert_eq!(bare.program, PathBuf::from("rex"));
        assert_eq!(bare.server, None);
        // A `REX_BIN_DIR` that is not absolute would name a command
        // relative to the folder kura is in: not used.
        for dir in ["bin", ".", "./rex-bin", "../x", "~/bin"] {
            let found = detect(Some(OWN), None, Some(dir), false).unwrap();
            assert_eq!(found.program, PathBuf::from("rex"), "{dir}");
        }
    }

    #[test]
    fn needs_kuras_own_block() {
        assert_eq!(detect(None, Some("unix:///s"), None, false), None);
        let long = format!("block:{}", "a".repeat(MAX_ID));
        for block in [
            "",
            "block:",
            "block",
            "01a26c43-fcbc",
            "window:01a26c43",
            "block:01a2 6c43",
            "block:../x",
            "--help",
            "block:é",
            long.as_str(),
        ] {
            assert_eq!(detect(Some(block), None, None, false), None, "{block}");
        }
    }

    #[test]
    fn shows_the_end_of_a_block_id() {
        assert_eq!(short_id(OWN), "cd5f9bf8");
        assert_eq!(short_id("block:ab"), "ab");
        // Not a block id: as it is.
        assert_eq!(short_id("%3"), "%3");
        assert_eq!(short_id("w1:p2"), "w1:p2");
    }

    fn block(id: &str, window: &str) -> String {
        format!(
            r#"{{"block_id":"{id}","label":"shell","creator_name":"{TERMINAL}","flavor":"{TERMINAL}.shell","host_id":"h","placement":"placed","window_id":"{window}"}}"#
        )
    }

    #[test]
    fn parses_block_ls() {
        let out = format!(
            r#"{{"blocks":[{},{},
                {{"block_id":"block:aa","creator_name":"com.superlogical.onboarding","placement":"placed","window_id":"{WIN_A}"}},
                {{"block_id":"block:bb","creator_name":"{TERMINAL}","placement":"detached"}},
                {{"block_id":"block:cc","creator_name":"{TERMINAL}","placement":"detached","window_id":"{WIN_A}"}},
                {{"block_id":"-b","creator_name":"{TERMINAL}","placement":"placed","window_id":"{WIN_A}"}},
                {{"block_id":"block:dd","creator_name":"{TERMINAL}","placement":"placed","window_id":"x"}},
                7, {{}}]}}"#,
            block(OWN, WIN_A),
            block(AGENT, WIN_B),
        );
        let (rows, more) = parse_blocks(&out, OWN).unwrap();
        assert_eq!(more, 0);
        assert_eq!(
            rows,
            [
                BlockRow {
                    block_id: OWN.into(),
                    window_id: WIN_A.into()
                },
                BlockRow {
                    block_id: AGENT.into(),
                    window_id: WIN_B.into()
                },
            ]
        );
        assert_eq!(parse_blocks(r#"{"blocks":[]}"#, OWN).unwrap(), (vec![], 0));
        for odd in ["", "[]", "{}", r#"{"blocks":7}"#, "Error: no server"] {
            assert!(parse_blocks(odd, OWN).is_err(), "{odd:?}");
        }
    }

    #[test]
    fn parsing_stops_at_the_block_limit() {
        let blocks: Vec<String> = (0..MAX_BLOCKS + 50)
            .map(|i| block(&format!("block:{i}"), WIN_A))
            .collect();
        let out = format!(r#"{{"blocks":[{}]}}"#, blocks.join(","));
        // Those left out are counted, not kept.
        let (rows, more) = parse_blocks(&out, OWN).unwrap();
        assert_eq!((rows.len(), more), (MAX_BLOCKS, 50));
        // kura's own block is never asked, so it is not one left out.
        let (_, more) = parse_blocks(&out, &format!("block:{}", MAX_BLOCKS + 7)).unwrap();
        assert_eq!(more, 49);
    }

    #[test]
    fn knows_the_agent_from_the_foreground_process() {
        let agent = |fg: &str| process_agent(&format!(r#"{{"last_exit":null,"foreground":{fg}}}"#));
        // A program of that name.
        assert_eq!(
            agent(
                r#"{"pid":1,"user_id":501,"name":"codex","path":"/opt/bin/codex","argv0":"codex","cwd":"/proj"}"#
            ),
            Some(("codex", Some(PathBuf::from("/proj"))))
        );
        // Claude Code's native build: the file is named after the version,
        // started through a link named `claude`.
        assert_eq!(
            agent(
                r#"{"pid":1,"user_id":501,"name":"2.0.14","path":"/u/.local/share/claude/versions/2.0.14","invoked_path":"/u/.local/bin/claude","argv0":"claude","cwd":"/w"}"#
            ),
            Some(("claude", Some(PathBuf::from("/w"))))
        );
        // Claude Code as Rex 1.0.1 shows it: no paths.
        assert_eq!(
            agent(
                r#"{"pid":1,"user_id":501,"name":"claude.exe","path":null,"invoked_path":null,"argv0":"claude","cwd":"/w"}"#
            ),
            Some(("claude", Some(PathBuf::from("/w"))))
        );
        assert_eq!(
            agent(r#"{"pid":1,"user_id":501,"name":"claude.exe","argv0":"claude"}"#),
            Some(("claude", None))
        );
        // ... and when only the name is known.
        assert_eq!(
            agent(r#"{"pid":1,"user_id":501,"name":"2.0.14"}"#),
            Some(("claude", None))
        );
        // An interpreter: the script it runs.
        assert_eq!(
            agent(
                r#"{"pid":1,"user_id":501,"name":"node","path":"/usr/bin/node","argv0":"node","script":"/usr/lib/node_modules/@google/gemini-cli/dist/gemini.js","cwd":"/g"}"#
            ),
            Some(("gemini", Some(PathBuf::from("/g"))))
        );
        for other in [
            r#"{"pid":1,"user_id":501,"name":"fish","path":"/bin/fish","argv0":"fish","cwd":"/proj"}"#,
            r#"{"pid":1,"user_id":501,"name":"node","argv0":"node","script":"/srv/server.js"}"#,
            r#"{"pid":1,"user_id":501,"name":"kura","argv0":"kura"}"#,
            // A directory named like an agent is not one.
            r#"{"pid":1,"user_id":501,"name":"vim","path":"/opt/claude/vim","cwd":"/codex"}"#,
            "null",
            "7",
        ] {
            assert_eq!(agent(other), None, "{other}");
        }
        for odd in [
            "",
            "{}",
            "[]",
            "Error: block not found",
            r#"{"last_exit":null}"#,
        ] {
            assert_eq!(process_agent(odd), None, "{odd:?}");
        }
    }

    #[test]
    fn a_block_is_no_target_while_the_agent_has_something_else_in_front() {
        // What kura types goes to the foreground program: vim would take
        // `@b` as a macro.
        for front in ["vim", "less", "zsh", "cargo"] {
            let out = format!(
                r#"{{"last_exit":null,
                "foreground":{{"pid":3,"user_id":501,"name":"{front}","cwd":"/proj/sub"}},
                "ancestors":[{{"pid":2,"user_id":501,"name":"claude","cwd":"/proj"}},
                             {{"pid":1,"user_id":0,"name":"login"}}]}}"#
            );
            assert_eq!(process_agent(&out), None, "{front}");
        }
    }

    #[test]
    fn agents_are_the_blocks_running_one() {
        let rows = [
            BlockRow {
                block_id: AGENT.into(),
                window_id: WIN_B.into(),
            },
            BlockRow {
                block_id: OTHER.into(),
                window_id: WIN_A.into(),
            },
        ];
        let agents = block_agents(&rows, |r| {
            (r.block_id == AGENT).then(|| ("codex", Some(PathBuf::from("/proj"))))
        });
        assert_eq!(agents.len(), 1);
        assert_eq!(agents[0].pane_id, AGENT);
        assert_eq!(agents[0].tab_id, WIN_B);
        assert_eq!(agents[0].cwd, Some(PathBuf::from("/proj")));
        // The long id is shortened where it is shown.
        assert_eq!(agents[0].label(), "codex (efce2065)");
    }

    #[test]
    fn every_call_names_the_server_and_kuras_session_and_starts_no_server() {
        let env = env(Path::new("rex"));
        for args in [
            env.list_args(),
            env.process_args(AGENT),
            env.send_args(AGENT, "@a "),
        ] {
            assert_eq!(args[0], "--autostart=false", "{args:?}");
            let after = |flag: &str| {
                let i = args.iter().position(|a| a == flag).unwrap();
                args[i + 1].clone()
            };
            assert_eq!(after("-S"), "unix:///run/rex/server.sock");
            assert_eq!(after("-s"), OWN);
        }
        // Text after `--`, as one argument and the last.
        let args = env.send_args(AGENT, "-x @\"b c;\" ");
        let n = args.len();
        assert_eq!(
            &args[n - 7..],
            ["send", "-s", OWN, "-b", AGENT, "--", "-x @\"b c;\" "]
        );
        assert_eq!(RexEnv::timeout_arg(Duration::from_secs(2)), "2000ms");
        assert_eq!(RexEnv::timeout_arg(Duration::from_micros(1500)), "1ms");
        assert_eq!(RexEnv::timeout_arg(Duration::ZERO), "1ms");
        // Without `REX_SERVER`, rex finds the server itself.
        let bare = RexEnv {
            server: None,
            ..env
        };
        assert!(!bare.list_args().contains(&"-S".to_string()));
    }

    /// The tests against a `rex` command of their own ([`FakeRex`]).
    #[cfg(unix)]
    pub mod fake {
        use super::*;

        /// A `rex` command of the test's own: a shell script that answers from
        /// files in its directory and writes down what it was asked. It never
        /// reaches a real Rex.
        pub struct FakeRex {
            dir: tempfile::TempDir,
        }

        /// The blocks of a [`FakeRex`] session.
        pub struct Session {
            pub env: RexEnv,
            pub agent_block: String,
        }

        const SCRIPT: &str = r#"#!/bin/sh
    dir=$(dirname "$0")
    [ -f "$dir/down" ] && { echo "Error: no Rex server is running, and autostart is disabled" >&2; exit 4; }
    [ -f "$dir/stuck" ] && exec sleep 30
case " $* " in *" process "*) [ -f "$dir/stuck-process" ] && exec sleep 30 ;; esac
    block= ; what= ; prev= ; text= ; dashes=
    for a in "$@"; do
      if [ -n "$dashes" ]; then text=$a; continue; fi
      case "$a" in
        --) dashes=1 ;;
        ls|process|send|version) what=$a ;;
      esac
      [ "$prev" = "-b" ] && block=$a
      prev=$a
    done
    printf '%s\n' "$*" >> "$dir/calls.txt"
    case "$what" in
      ls) cat "$dir/blocks.json" ;;
      process)
        f="$dir/process-$(printf '%s' "$block" | tr -c 'a-z0-9-' '_').json"
        [ -f "$f.stuck" ] && exec sleep 30
        [ -f "$f.gives-up" ] && { sleep 1.9; echo "Error: request timed out" >&2; exit 2; }
        [ -f "$f" ] || { echo "Error: block target \"$block\" not found" >&2; exit 3; }
        cat "$f" ;;
      send) printf '%s|%s\n' "$block" "$text" >> "$dir/sent.txt" ;;
      version) echo "rex fake" ;;
    esac
    "#;

        impl FakeRex {
            /// `None` (after saying why) where a script cannot be run.
            pub fn start() -> Option<Self> {
                use std::os::unix::fs::PermissionsExt;
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("rex");
                std::fs::write(&path, SCRIPT).unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
                let fake = FakeRex { dir };
                // Another test's child may still hold the script open for
                // writing (inherited across its fork): wait until it runs.
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    match std::process::Command::new(&path).arg("version").output() {
                        Ok(o) if o.status.success() => break,
                        _ if Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        other => {
                            eprintln!("skipped: could not run a script: {other:?}");
                            return None;
                        }
                    }
                }
                let _ = std::fs::remove_file(fake.dir.path().join("calls.txt"));
                Some(fake)
            }

            pub fn env(&self) -> RexEnv {
                env(&self.dir.path().join("rex"))
            }

            fn file(&self, name: &str) -> PathBuf {
                self.dir.path().join(name)
            }

            fn process_file(&self, block: &str) -> PathBuf {
                let name: String = block
                    .chars()
                    .map(|c| {
                        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                self.file(&format!("process-{name}.json"))
            }

            /// Give the session these blocks: `(id, window, foreground)`.
            pub fn blocks(&self, blocks: &[(&str, &str, &str)]) {
                let list: Vec<String> = blocks.iter().map(|(id, w, _)| block(id, w)).collect();
                std::fs::write(
                    self.file("blocks.json"),
                    format!(r#"{{"blocks":[{}]}}"#, list.join(",")),
                )
                .unwrap();
                for (id, _, fg) in blocks {
                    std::fs::write(
                        self.process_file(id),
                        format!(r#"{{"last_exit":null,"foreground":{fg}}}"#),
                    )
                    .unwrap();
                }
            }

            /// kura's block (running a `claude` too, so it would be a target
            /// if kura's own block were not left out), a `codex` working in
            /// `cwd` in another window, and a shell.
            pub fn with_agent(&self, cwd: &Path) -> Session {
                let cwd = serde_json::to_string(&cwd.to_string_lossy()).unwrap();
                let codex = format!(
                    r#"{{"pid":2,"user_id":501,"name":"node","argv0":"node","script":"/opt/bin/codex.js","cwd":{cwd}}}"#
                );
                self.blocks(&[
                    (OWN, WIN_A, r#"{"pid":1,"user_id":501,"name":"claude"}"#),
                    (AGENT, WIN_B, &codex),
                    (OTHER, WIN_A, r#"{"pid":3,"user_id":501,"name":"zsh"}"#),
                ]);
                Session {
                    env: self.env(),
                    agent_block: AGENT.to_string(),
                }
            }

            /// What was typed, as `block|text` lines.
            pub fn sent(&self) -> Vec<String> {
                std::fs::read_to_string(self.file("sent.txt"))
                    .unwrap_or_default()
                    .lines()
                    .map(String::from)
                    .collect()
            }

            /// The arguments of every call, one line each.
            pub fn calls(&self) -> Vec<String> {
                std::fs::read_to_string(self.file("calls.txt"))
                    .unwrap_or_default()
                    .lines()
                    .map(String::from)
                    .collect()
            }

            /// The server is gone (`on`) or back.
            pub fn down(&self, on: bool) {
                if on {
                    std::fs::write(self.file("down"), "").unwrap();
                } else {
                    let _ = std::fs::remove_file(self.file("down"));
                }
            }
        }

        #[test]
        fn types_into_an_agent_block() {
            let Some(fake) = FakeRex::start() else {
                return;
            };
            let s = fake.with_agent(Path::new("/proj"));
            let targets = s.env.targets().unwrap();
            assert_eq!(targets.refused, None);
            let targets = targets.agents;
            // kura's own block runs an agent too, and is left out.
            assert_eq!(targets.len(), 1, "{targets:?}");
            assert_eq!(targets[0].pane_id, s.agent_block);
            assert_eq!(targets[0].agent.as_deref(), Some("codex"));
            assert_eq!(targets[0].cwd.as_deref(), Some(Path::new("/proj")));
            // kura's own block was not even asked.
            assert!(!fake
                .calls()
                .iter()
                .any(|c| c.contains("process") && c.contains(&format!("-b {OWN}"))));

            let text = "-x @a @\"b c;\" 日本語 $HOME `id` fix;";
            s.env.send_text(&targets[0], text).unwrap();
            assert_eq!(fake.sent(), [format!("{AGENT}|{text}")]);
            // Control characters are refused before rex is asked.
            assert!(s.env.send_text(&targets[0], "@a\n").is_err());
            assert!(s.env.send_text(&targets[0], "@a\u{1b}[A").is_err());
            assert_eq!(fake.sent().len(), 1);
        }

        #[test]
        fn never_types_into_kuras_own_block_or_something_that_is_no_block() {
            let Some(fake) = FakeRex::start() else {
                return;
            };
            let s = fake.with_agent(Path::new("/proj"));
            let mut agent = s.env.targets().unwrap().agents.remove(0);
            agent.pane_id = OWN.into();
            assert!(s.env.send_text(&agent, "@a ").is_err());
            for odd in ["--help", "shell", "%1", "block:a b", ""] {
                agent.pane_id = odd.into();
                assert!(s.env.send_text(&agent, "@a ").is_err(), "{odd}");
            }
            assert_eq!(fake.sent(), [] as [String; 0]);
        }

        #[test]
        fn agents_in_kuras_window_come_first() {
            let Some(fake) = FakeRex::start() else {
                return;
            };
            let claude = r#"{"pid":1,"user_id":501,"name":"claude"}"#;
            fake.blocks(&[
                (AGENT, WIN_B, claude),
                (OWN, WIN_A, r#"{"pid":1,"user_id":501,"name":"kura"}"#),
                (OTHER, WIN_A, claude),
            ]);
            let ids: Vec<String> = fake
                .env()
                .targets()
                .unwrap()
                .agents
                .into_iter()
                .map(|a| a.pane_id)
                .collect();
            assert_eq!(ids, [OTHER, AGENT]);
            // `W` lists every agent.
            // (With `Y`'s longer limit, so a slow machine does not cut the
            // list short: what `agents` returns, before the targets are
            // picked and ordered.)
            let (all, _) = fake.env().scan(TARGETS_TIMEOUT, &|| false).unwrap();
            assert_eq!(all.agents.len(), 2);
            assert_eq!(all.agents[0].pane_id, AGENT);
            assert_eq!(all.unasked, 0);
        }

        #[test]
        fn a_block_that_cannot_be_asked_is_not_an_agent() {
            let Some(fake) = FakeRex::start() else {
                return;
            };
            let s = fake.with_agent(Path::new("/proj"));
            // Closed between the list and the question.
            std::fs::remove_file(fake.process_file(AGENT)).unwrap();
            assert_eq!(s.env.targets().unwrap().agents, []);
        }

        #[test]
        fn a_dead_server_is_an_error_not_a_hang() {
            let Some(fake) = FakeRex::start() else {
                return;
            };
            let s = fake.with_agent(Path::new("/proj"));
            let agent = s.env.targets().unwrap().agents.remove(0);
            fake.down(true);
            let err = s.env.targets().unwrap_err();
            assert_eq!(
                err,
                "rex: Error: no Rex server is running, and autostart is disabled"
            );
            assert!(s.env.send_text(&agent, "@a ").is_err());
            assert_eq!(fake.sent(), [] as [String; 0]);
            fake.down(false);
            // No `rex` at all.
            let none = RexEnv {
                program: fake.file("none"),
                ..s.env.clone()
            };
            let err = none.targets().unwrap_err();
            assert!(err.starts_with("rex: "), "{err}");
            // A stuck one is given up on.
            std::fs::write(fake.file("stuck"), "").unwrap();
            let start = Instant::now();
            assert_eq!(s.env.targets().unwrap_err(), "rex did not respond");
            assert!(start.elapsed() < REX_TIMEOUT + Duration::from_secs(3));
        }

        #[test]
        fn listing_the_agents_ends_in_time_however_many_blocks_hang() {
            let Some(fake) = FakeRex::start() else {
                return;
            };
            // Without the limit in all, every group would take the limit
            // of a call.
            const GROUPS: usize = 5;
            const SLOW: Duration = Duration::from_secs(10);
            assert!(REX_TIMEOUT * 5 >= SLOW && TARGETS_TIMEOUT * 2 < SLOW);
            // Several groups of blocks, none of which answers.
            let ids: Vec<String> = (0..AT_A_TIME * GROUPS)
                .map(|i| format!("block:{i:04}"))
                .collect();
            let claude = r#"{"pid":1,"user_id":501,"name":"claude"}"#;
            let mut blocks: Vec<(&str, &str, &str)> =
                ids.iter().map(|id| (id.as_str(), WIN_B, claude)).collect();
            blocks.push((OWN, WIN_A, claude));
            fake.blocks(&blocks);
            std::fs::write(fake.file("stuck-process"), "").unwrap();
            // `W` is told what it missed: the blocks asked without an
            // answer and those never asked.
            let start = Instant::now();
            let found = fake.env().survey(&|| false).unwrap();
            let took = start.elapsed();
            assert_eq!(found.agents, []);
            assert_eq!(found.unasked, ids.len());
            assert!(took < SLOW, "{took:?}");
            // The list itself hanging is an error, as soon.
            std::fs::write(fake.file("stuck"), "").unwrap();
            let start = Instant::now();
            assert_eq!(fake.env().agents().unwrap_err(), "rex did not respond");
            let took = start.elapsed();
            assert!(took < SLOW, "{took:?}");
        }

        #[test]
        fn only_blocks_that_ran_out_of_time_count_as_not_asked() {
            let Some(fake) = FakeRex::start() else {
                return;
            };
            let s = fake.with_agent(Path::new("/proj"));
            // A block that is gone by the time it is asked: `rex` says so
            // at once. It was asked, and is no agent.
            let gone = "block:01a26c44-0000-7000-8000-00000000dead";
            let stuck = [
                "block:01a26c44-0000-7000-8000-000000000001",
                "block:01a26c44-0000-7000-8000-000000000002",
            ];
            let claude = r#"{"pid":1,"user_id":501,"name":"claude"}"#;
            let codex = std::fs::read_to_string(fake.process_file(AGENT)).unwrap();
            let set = |extra: &[&str]| {
                let mut blocks = vec![(OWN, WIN_A, claude), (AGENT, WIN_B, claude)];
                blocks.extend(extra.iter().map(|id| (*id, WIN_B, claude)));
                fake.blocks(&blocks);
                // As `with_agent` left it.
                std::fs::write(fake.process_file(AGENT), &codex).unwrap();
            };
            set(&[gone]);
            std::fs::remove_file(fake.process_file(gone)).unwrap();
            let found = s.env.survey(&|| false).unwrap();
            assert_eq!(found.agents.len(), 1);
            assert_eq!(found.unasked, 0);
            // Some answer and some hang: the count is those that hang.
            set(&[gone, stuck[0], stuck[1]]);
            std::fs::remove_file(fake.process_file(gone)).unwrap();
            for id in stuck {
                let mut name = fake.process_file(id).into_os_string();
                name.push(".stuck");
                std::fs::write(name, "").unwrap();
            }
            let found = s.env.survey(&|| false).unwrap();
            assert_eq!(found.agents.len(), 1);
            assert_eq!(found.agents[0].pane_id, AGENT);
            assert_eq!(found.unasked, stuck.len());
        }

        #[test]
        fn a_block_rex_itself_gave_up_on_counts_as_not_asked() {
            let Some(fake) = FakeRex::start() else {
                return;
            };
            let s = fake.with_agent(Path::new("/proj"));
            // `rex` is told the limit of the call too, and may end just
            // before kura stops it, with an error of its own. (Should kura
            // be first on a slow machine, the block counts all the same.)
            assert!(REX_TIMEOUT < Duration::from_millis(1900) + LIMIT_SLACK);
            let mut name = fake.process_file(OTHER).into_os_string();
            name.push(".gives-up");
            std::fs::write(name, "").unwrap();
            let found = s.env.survey(&|| false).unwrap();
            assert_eq!(found.agents.len(), 1);
            assert_eq!(found.unasked, 1);
        }

        #[test]
        fn a_stopped_search_ends_without_waiting_for_the_blocks() {
            use std::sync::atomic::{AtomicUsize, Ordering};
            let Some(fake) = FakeRex::start() else {
                return;
            };
            // More groups of blocks than fit in the time, none answering.
            let ids: Vec<String> = (0..AT_A_TIME * 5)
                .map(|i| format!("block:{i:04}"))
                .collect();
            let claude = r#"{"pid":1,"user_id":501,"name":"claude"}"#;
            let mut blocks: Vec<(&str, &str, &str)> =
                ids.iter().map(|id| (id.as_str(), WIN_B, claude)).collect();
            blocks.push((OWN, WIN_A, claude));
            fake.blocks(&blocks);
            for id in &ids {
                let mut name = fake.process_file(id).into_os_string();
                name.push(".stuck");
                std::fs::write(name, "").unwrap();
            }
            // Told to stop once the first blocks are being asked: left to
            // itself it would end with what it missed (the test above).
            let said = AtomicUsize::new(0);
            let stopped = || {
                let asking = fake.calls().iter().any(|c| c.contains(" process"));
                if asking {
                    said.fetch_add(1, Ordering::AcqRel);
                }
                asking
            };
            assert_eq!(fake.env().survey(&stopped).unwrap_err(), "rex: stopped");
            // No group after the first was started: each block being asked
            // hears it once, and the search itself twice.
            let said = said.load(Ordering::Acquire);
            assert!(said <= AT_A_TIME + 2, "{said}");
            // The blocks being asked heard it too, and were let go instead
            // of waited for.
            assert!(said > 2, "{said}");
        }

        #[test]
        fn blocks_beyond_the_limit_count_as_not_asked() {
            let Some(fake) = FakeRex::start() else {
                return;
            };
            // None of them has a process to tell: each says so at once.
            let ids: Vec<String> = (0..MAX_BLOCKS + 2)
                .map(|i| format!("block:{i:04}"))
                .collect();
            let list = |own_at: usize| {
                let mut all: Vec<&str> = ids.iter().map(String::as_str).collect();
                all.insert(own_at, OWN);
                let rows: Vec<String> = all.iter().map(|id| block(id, WIN_A)).collect();
                std::fs::write(
                    fake.file("blocks.json"),
                    format!(r#"{{"blocks":[{}]}}"#, rows.join(",")),
                )
                .unwrap();
            };
            // kura's own block among those read: three more were left out.
            list(0);
            let found = fake.env().survey(&|| false).unwrap();
            assert_eq!((found.agents.len(), found.unasked), (0, 3));
            // kura's own block among those left out: it is never asked, so
            // it is not missed.
            list(ids.len());
            let found = fake.env().survey(&|| false).unwrap();
            assert_eq!((found.agents.len(), found.unasked), (0, 2));
            // kura's own block not listed as a terminal in a window at all:
            // nothing is taken off for it.
            let rows: Vec<String> = ids.iter().map(|id| block(id, WIN_A)).collect();
            std::fs::write(
                fake.file("blocks.json"),
                format!(
                    r#"{{"blocks":[{{"block_id":"{OWN}","creator_name":"{TERMINAL}","placement":"detached"}},{}]}}"#,
                    rows.join(",")
                ),
            )
            .unwrap();
            let found = fake.env().survey(&|| false).unwrap();
            assert_eq!((found.agents.len(), found.unasked), (0, 2));
        }

        #[test]
        fn typing_has_a_time_limit_of_its_own() {
            let Some(fake) = FakeRex::start() else {
                return;
            };
            let s = fake.with_agent(Path::new("/proj"));
            let agent = s.env.targets().unwrap().agents.remove(0);
            let before = fake.calls().len();
            s.env.send_text(&agent, "@b ").unwrap();
            assert_eq!(fake.sent(), [format!("{AGENT}|@b ")]);
            // No clock here: the limit of each call is what rex was told.
            let calls = fake.calls();
            let limit = |call: &str| {
                let mut words = call.split(' ');
                words.find(|w| *w == "--timeout");
                words.next().map(String::from)
            };
            let [question, typing] = &calls[before..] else {
                panic!("{calls:?}");
            };
            assert!(question.contains(" process"), "{question}");
            assert_eq!(limit(question), Some(RexEnv::timeout_arg(RECHECK_TIMEOUT)));
            // The whole of it, whatever the question used up.
            assert!(typing.contains(" send "), "{typing}");
            assert_eq!(limit(typing), Some(RexEnv::timeout_arg(REX_TIMEOUT)));
        }

        #[test]
        fn nothing_is_typed_when_the_question_gets_no_answer() {
            let Some(fake) = FakeRex::start() else {
                return;
            };
            let s = fake.with_agent(Path::new("/proj"));
            let agent = s.env.targets().unwrap().agents.remove(0);
            std::fs::write(fake.file("stuck-process"), "").unwrap();
            assert_eq!(
                s.env.send_text(&agent, "@c ").unwrap_err(),
                "rex did not respond"
            );
            assert_eq!(fake.sent(), [] as [String; 0]);
        }

        #[test]
        fn nothing_is_typed_once_the_agent_is_no_longer_in_front() {
            let Some(fake) = FakeRex::start() else {
                return;
            };
            let s = fake.with_agent(Path::new("/proj"));
            let agent = s.env.targets().unwrap().agents.remove(0);
            // The agent opened an editor while the dialog was up.
            fake.blocks(&[
                (OWN, WIN_A, r#"{"pid":1,"user_id":501,"name":"kura"}"#),
                (AGENT, WIN_B, r#"{"pid":9,"user_id":501,"name":"vim"}"#),
            ]);
            let err = s.env.send_text(&agent, "@b ").unwrap_err();
            assert!(err.contains("not in front"), "{err}");
            // ... or its block is gone.
            std::fs::remove_file(fake.process_file(AGENT)).unwrap();
            assert!(s.env.send_text(&agent, "@b ").is_err());
            assert_eq!(fake.sent(), [] as [String; 0]);
        }
    }
}
