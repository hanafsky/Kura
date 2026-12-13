//! Git worktrees of the active pane's repository (`W`), listed in the
//! active pane; `Enter` opens the chosen one there.
//!
//! The list comes from `git worktree list --porcelain` everywhere. Inside
//! an agent terminal each worktree also shows the agents working in it,
//! matched by their working directory:
//!
//! - herdr: `agent.list` over the socket ([`crate::ade::HerdrClient`]),
//!   from every workspace (herdr opens each worktree in its own workspace).
//! - tmux: the agent panes of kura's session, at their current directory.
//! - herdr-core (`hc`): `hc ls --json`; terminals that report an agent
//!   `status` count as agents, plain shells do not.
//!
//! - Rex: the blocks of kura's session where an agent is in front.
//!
//! The worktrees are listed at once; the agents are asked for on a
//! background thread ([`AgentsLoad`]) and put on the rows when they come
//! (#288). Each question has a generation number: an answer to an older
//! one (`R` pressed meanwhile, the list opened again) is dropped. Closing
//! the list says so ([`App::forget_worktree_agents`]), and what comes
//! after is dropped too; a screen opened over the list (the key help)
//! does not close it, and the answer still goes on its rows.
//!
//! Parsing and matching are plain functions here.

use crate::i18n::{tt, Tr};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::ade::{Ade, Feature, Sink, Stopped};
use crate::app::{fs_error_message, App};
use crate::mode::Mode;
use crate::watch;

/// How long `hc ls` may take before kura gives up on it.
const HC_TIMEOUT: Duration = Duration::from_secs(1);

/// One worktree from `git worktree list --porcelain`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Worktree {
    pub path: PathBuf,
    /// Commit checked out (full hash).
    pub head: Option<String>,
    /// Branch name without `refs/heads/`; `None` when detached or bare.
    pub branch: Option<String>,
    pub detached: bool,
    pub bare: bool,
    pub locked: bool,
    pub prunable: bool,
    /// Agents whose working directory lies in this worktree (labels).
    pub agents: Vec<String>,
}

impl Worktree {
    /// What is checked out: the branch, `(detached abc1234)` or `(bare)`.
    pub fn checkout(&self) -> String {
        if self.bare {
            return "(bare)".into();
        }
        match (&self.branch, &self.head) {
            (Some(b), _) => b.clone(),
            (None, Some(h)) => format!("(detached {})", &h[..h.len().min(7)]),
            (None, None) => "(detached)".into(),
        }
    }
}

/// Parse `git worktree list --porcelain`: one block of `key value` lines
/// per worktree, blocks separated by blank lines.
pub fn parse_porcelain(out: &str) -> Vec<Worktree> {
    let mut list = Vec::new();
    let mut cur: Option<Worktree> = None;
    for line in out.lines().map(|l| l.trim_end_matches('\r')) {
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        if key == "worktree" {
            list.extend(cur.take());
            cur = Some(Worktree {
                path: PathBuf::from(value),
                ..Worktree::default()
            });
            continue;
        }
        let Some(wt) = cur.as_mut() else {
            continue;
        };
        match key {
            "" => list.extend(cur.take()),
            "HEAD" => wt.head = Some(value.to_string()),
            "branch" => wt.branch = Some(value.strip_prefix("refs/heads/").unwrap_or(value).into()),
            "detached" => wt.detached = true,
            "bare" => wt.bare = true,
            "locked" => wt.locked = true,
            "prunable" => wt.prunable = true,
            _ => {}
        }
    }
    list.extend(cur);
    list
}

/// The worktree that contains `path`: the deepest one, since worktrees can
/// sit inside the main one (e.g. Claude Code's `.claude/worktrees/`). Both
/// sides are compared in every spelling ([`watch::dir_keys`]), so
/// `/tmp` and `/private/tmp` match on macOS.
pub fn containing(roots: &[PathBuf], path: &Path) -> Option<usize> {
    let keys = watch::dir_keys(path);
    roots
        .iter()
        .enumerate()
        .filter_map(|(i, root)| {
            watch::dir_keys(root)
                .iter()
                .filter(|r| keys.iter().any(|k| k.starts_with(r)))
                .map(|r| r.components().count())
                .max()
                .map(|depth| (i, depth))
        })
        .max_by_key(|&(_, depth)| depth)
        .map(|(i, _)| i)
}

/// An agent and where it works.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCwd {
    pub label: String,
    pub cwd: PathBuf,
}

/// Put each agent on the worktree it works in.
pub fn assign_agents(worktrees: &mut [Worktree], agents: &[AgentCwd]) {
    let roots: Vec<PathBuf> = worktrees.iter().map(|w| w.path.clone()).collect();
    for agent in agents {
        if let Some(i) = containing(&roots, &agent.cwd) {
            worktrees[i].agents.push(agent.label.clone());
        }
    }
}

/// Agents in `hc ls --json` output: terminals with an agent `status`
/// (shells have none), except kura's own terminal.
pub fn hc_agents(ls: &Value, own_terminal: &str) -> Vec<AgentCwd> {
    let Some(terminals) = ls.get("terminals").and_then(Value::as_array) else {
        return Vec::new();
    };
    terminals
        .iter()
        .filter(|t| t.get("status").is_some())
        .filter_map(|t| {
            let s = |k: &str| t.get(k).and_then(Value::as_str);
            let address = s("address")?;
            if address == own_terminal {
                return None;
            }
            let kind = s("agent").unwrap_or("agent");
            let label = match s("name") {
                Some(name) if name != kind => format!("{kind} \"{name}\" ({address})"),
                _ => format!("{kind} ({address})"),
            };
            Some(AgentCwd {
                label,
                cwd: PathBuf::from(s("cwd")?),
            })
        })
        .collect()
}

/// The agents found for the list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listed {
    pub agents: Vec<AgentCwd>,
    /// Panes that could not be asked in time ([`crate::ade::Survey`]).
    pub unasked: usize,
}

/// The agents of the terminal kura runs in, with their working directory.
/// Once `stopped`, nobody waits for them.
fn ade_agents(ade: &Ade, stopped: Stopped<'_>) -> Result<Listed, String> {
    match ade {
        Ade::HerdrCore { terminal_id } => {
            let out = run_with_timeout(Command::new("hc").args(["ls", "--json"]), HC_TIMEOUT)?;
            let ls: Value =
                serde_json::from_str(&out).map_err(|e| format!("hc ls: unexpected output: {e}"))?;
            Ok(Listed {
                agents: hc_agents(&ls, terminal_id),
                unasked: 0,
            })
        }
        _ => match ade.sink() {
            Some(sink) => sink_agents(sink.as_ref(), stopped),
            None => Ok(Listed::default()),
        },
    }
}

/// The agents `sink` knows, with their working directory: every agent but
/// kura's own pane.
fn sink_agents(sink: &dyn Sink, stopped: Stopped<'_>) -> Result<Listed, String> {
    if !sink.supports(Feature::WorktreeAgents) {
        return Ok(Listed::default());
    }
    let own = sink.location().pane;
    let found = sink.survey(stopped)?;
    Ok(Listed {
        agents: found
            .agents
            .into_iter()
            .filter(|a| own.as_deref() != Some(a.pane_id.as_str()))
            .filter_map(|a| {
                Some(AgentCwd {
                    label: a.label(),
                    cwd: a.cwd?,
                })
            })
            .collect(),
        unasked: found.unasked,
    })
}

/// Lists the agents instead of the ADE (tests use a fake one).
pub type ReadAgents = Arc<dyn Fn(Stopped<'_>) -> Result<Listed, String> + Send + Sync>;

/// What a lookup brings back; `None`: it panicked.
type Answer = Option<Result<Listed, String>>;

/// The worktrees listed in `mode`, also under a screen opened over the
/// list that goes back to it (the key help, the question before
/// quitting).
fn listed(mode: &mut Mode) -> Option<&mut Vec<Worktree>> {
    match mode {
        Mode::Worktrees { items, .. } => Some(items),
        Mode::Help { back, .. }
        | Mode::ConfirmQuit { back, .. }
        | Mode::SendTarget { back, .. } => listed(back),
        _ => None,
    }
}

/// The agents of the worktree list, asked for on a background thread
/// ([`crate::app::AgentLinks::worktree_agents`]).
///
/// At most one thread asks at a time: asked again while one runs (`R`
/// held down), the next starts when that one ends, and what the older one
/// brings is dropped. The one running is told that it is no longer waited
/// for (as is the one of a list that was closed), so that an ADE asked
/// many times (Rex: every block) ends at once and the next need not wait
/// for the whole of its time.
pub struct AgentsLoad {
    /// The generation of the newest question.
    generation: u64,
    /// Whether the newest question has no answer yet.
    waiting: bool,
    /// Whether a thread is asking.
    running: bool,
    /// The newest question waits for the running thread to end.
    again: bool,
    /// Set to tell the thread started last that it is not waited for.
    cancel: Arc<AtomicBool>,
    tx: Sender<(u64, Answer)>,
    rx: Receiver<(u64, Answer)>,
    /// Lists the agents instead of the ADE (tests use a fake one).
    pub read: Option<ReadAgents>,
    /// How many threads were started.
    #[cfg(test)]
    started: usize,
}

impl Default for AgentsLoad {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        AgentsLoad {
            generation: 0,
            waiting: false,
            running: false,
            again: false,
            cancel: Arc::new(AtomicBool::new(false)),
            tx,
            rx,
            read: None,
            #[cfg(test)]
            started: 0,
        }
    }
}

impl AgentsLoad {
    /// Whether an answer is awaited (the event loop then polls often, and
    /// the list says so).
    pub fn busy(&self) -> bool {
        self.waiting
    }

    /// Waiting for an answer that never comes (to draw the list so).
    #[cfg(test)]
    pub fn waiting_for_test() -> Self {
        AgentsLoad {
            waiting: true,
            ..AgentsLoad::default()
        }
    }

    /// No answer is wanted any more (the list was closed).
    fn forget(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.waiting = false;
        self.again = false;
        self.cancel.store(true, Ordering::Release);
    }
}

/// Run a command and return its stdout, giving up after `timeout`.
fn run_with_timeout(cmd: &mut Command, timeout: Duration) -> Result<String, String> {
    let name = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{name}: {e}"))?;
    // Read in a thread so a full pipe cannot block the child.
    #[expect(clippy::expect_used, reason = "stdout was piped above")]
    let mut stdout = child.stdout.take().expect("piped");
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        stdout.read_to_string(&mut s).map(|_| s)
    });
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(status)) => return Err(format!("{name} failed ({status})")),
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{name} did not respond"));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(format!("{name}: {e}")),
        }
    }
    match reader.join() {
        Ok(Ok(s)) => Ok(s),
        Ok(Err(e)) => Err(format!("{name}: {e}")),
        Err(_) => Err(format!("{name}: output could not be read")),
    }
}

/// The other worktrees of the repository `dir` is in, for the folders an
/// AI may use ([`crate::guard`]). The worktree `dir` lies inside is left
/// out (the start folder itself is allowed), as are bare ones. None outside
/// a repository.
pub fn other_worktrees(dir: &Path) -> Vec<PathBuf> {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let here = real(dir);
    git_worktrees(dir)
        .unwrap_or_default()
        .into_iter()
        .filter(|w| !w.bare && !here.starts_with(real(&w.path)))
        .map(|w| w.path)
        .collect()
}

/// `git worktree list --porcelain` in `dir`.
fn git_worktrees(dir: &Path) -> Result<Vec<Worktree>, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["worktree", "list", "--porcelain"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err("Not in a git repository".into());
    }
    Ok(parse_porcelain(&String::from_utf8_lossy(&out.stdout)))
}

/// The agents column of a worktree row: the first agent's name, and how
/// many more there are (`claude +6`), so a long list does not run off the
/// row. Empty without agents.
pub fn agents_label(agents: &[String]) -> String {
    match agents {
        [] => String::new(),
        [only] => only.clone(),
        [first, rest @ ..] => format!("{first} +{}", rest.len()),
    }
}

impl App {
    /// Read the worktrees of the active pane's repository, without their
    /// agents. `None` (after reporting why) if there are none.
    fn read_worktrees(&mut self) -> Option<Vec<Worktree>> {
        let Some(dir) = self.current_pane().local_dir().map(Path::to_path_buf) else {
            self.notify_info(crate::app::LOCAL_ONLY);
            return None;
        };
        match git_worktrees(&dir) {
            Ok(list) if !list.is_empty() => Some(list),
            Ok(_) => {
                self.notify_error(Tr::new("No worktrees found", "worktree がない"));
                None
            }
            Err(e) => {
                self.notify_error(e);
                None
            }
        }
    }

    /// Ask for the agents of the list just shown, in the background. An
    /// answer still to come for an older list is dropped.
    fn request_worktree_agents(&mut self) {
        let load = &mut self.agent.worktree_agents;
        if load.read.is_none() && !self.agent.ade.supports(Feature::WorktreeAgents) {
            return;
        }
        load.generation = load.generation.wrapping_add(1);
        load.waiting = true;
        self.start_worktree_agents();
    }

    /// Start the thread that asks for the agents, unless one is asking:
    /// then once it ends ([`App::poll_worktree_agents`]).
    fn start_worktree_agents(&mut self) {
        let load = &mut self.agent.worktree_agents;
        if load.running {
            // What it brings is dropped: it need not go on.
            load.cancel.store(true, Ordering::Release);
            load.again = true;
            return;
        }
        load.again = false;
        load.cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&load.cancel);
        let (generation, tx) = (load.generation, load.tx.clone());
        let read = load.read.clone();
        let ade = self.agent.ade.clone();
        let started = std::thread::Builder::new()
            .name("kura-wt-agents".into())
            .spawn(move || {
                // A panic here must not reach the terminal (see CLAUDE.md).
                let stopped = || flag.load(Ordering::Acquire);
                let answer =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &read {
                        Some(read) => read(&stopped),
                        None => ade_agents(&ade, &stopped),
                    }))
                    .ok();
                let _ = tx.send((generation, answer));
            });
        match started {
            Ok(_) => {
                let load = &mut self.agent.worktree_agents;
                load.running = true;
                #[cfg(test)]
                {
                    load.started += 1;
                }
            }
            Err(e) => {
                self.agent.worktree_agents.waiting = false;
                self.notify_error(tt!(
                    "Cannot list agents: {e}",
                    "エージェントの一覧を取れない: {e}"
                ));
            }
        }
    }

    /// Put the agents come from the background on the list, if they are
    /// the answer to its newest question. Called in the event loop;
    /// whether the screen changed.
    pub fn poll_worktree_agents(&mut self) -> bool {
        let load = &mut self.agent.worktree_agents;
        let mut newest = None;
        while let Ok((generation, answer)) = load.rx.try_recv() {
            load.running = false;
            // Asked before `R`, or before the list was closed or opened
            // again: not the answer for what is shown.
            if generation == load.generation && load.waiting {
                load.waiting = false;
                newest = Some(answer);
            }
        }
        if load.again && !load.running {
            self.start_worktree_agents();
        }
        let Some(answer) = newest else {
            return false;
        };
        // The list may be under the key help: the answer is its all the
        // same. Without a list there is nothing to say.
        let Some(items) = listed(&mut self.mode) else {
            return false;
        };
        for wt in items.iter_mut() {
            wt.agents.clear();
        }
        match answer {
            Some(Ok(listed)) => {
                assign_agents(items, &listed.agents);
                let n = listed.unasked;
                if n > 0 {
                    self.notify_info(tt!(
                        "Agents: {n} block(s) could not be asked in time (R: read again)",
                        "エージェント: {n} 個のブロックは時間内に調べられなかった (R: 読み直す)"
                    ));
                }
            }
            // The list is still useful without the agents.
            Some(Err(e)) => self.notify_error(tt!(
                "Cannot list agents: {e}",
                "エージェントの一覧を取れない: {e}"
            )),
            None => self.notify_error(Tr::new(
                "Cannot list agents: internal error",
                "エージェントの一覧を取れない: 内部のエラー",
            )),
        }
        true
    }

    /// The worktree list is closed: an answer still to come is not waited
    /// for, and is dropped (with its error) when it comes. Called where
    /// the list is left for good, not where a screen opens over it.
    pub fn forget_worktree_agents(&mut self) {
        self.agent.worktree_agents.forget();
    }

    /// The listed worktree that holds the active pane's directory.
    pub fn current_worktree(&self, items: &[Worktree]) -> Option<usize> {
        let roots: Vec<PathBuf> = items.iter().map(|w| w.path.clone()).collect();
        containing(&roots, self.current_pane().local_dir()?)
    }

    /// `W`: list the worktrees in the active pane, the cursor on the one
    /// the pane is in.
    pub fn open_worktrees(&mut self) {
        let Some(items) = self.read_worktrees() else {
            return;
        };
        let selected = self.current_worktree(&items).unwrap_or(0);
        self.mode = Mode::Worktrees { items, selected };
        self.request_worktree_agents();
    }

    /// `R` in the list: read it again, keeping the cursor on the same
    /// worktree (or row). The agents are asked for again; until they come
    /// the rows keep those they had.
    pub fn reload_worktrees(&mut self) {
        let Some(mut new_items) = self.read_worktrees() else {
            return;
        };
        if let Mode::Worktrees { items, selected } = &mut self.mode {
            let cursor = items.get(*selected).map(|w| w.path.clone());
            let found = cursor.and_then(|c| new_items.iter().position(|w| w.path == c));
            *selected = found
                .unwrap_or(*selected)
                .min(new_items.len().saturating_sub(1));
            for new in &mut new_items {
                if let Some(old) = items.iter_mut().find(|w| w.path == new.path) {
                    new.agents = std::mem::take(&mut old.agents);
                }
            }
            *items = new_items;
            self.request_worktree_agents();
        }
    }

    /// Move the cursor of the list `n` rows down / up (clamped).
    pub fn move_worktree_cursor(&mut self, n: usize, down: bool) {
        if let Mode::Worktrees { items, selected } = &mut self.mode {
            let to = if down {
                selected.saturating_add(n)
            } else {
                selected.saturating_sub(n)
            };
            *selected = to.min(items.len().saturating_sub(1));
        }
    }

    /// `Enter`: close the list and show the chosen worktree in the active
    /// pane.
    pub fn open_selected_worktree(&mut self) {
        let Mode::Worktrees { items, selected } = &self.mode else {
            return;
        };
        let Some(path) = items.get(*selected).map(|w| w.path.clone()) else {
            return;
        };
        if let Err(e) = self.current_pane_mut().change_dir_local(path.clone()) {
            self.notify_error(fs_error_message(&e, &path));
            return;
        }
        self.forget_worktree_agents();
        self.mode = Mode::Filer;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Command as Cmd;
    use crate::mode::PaneType;
    use ratatui_image::picker::Picker;
    use serde_json::json;
    use std::fs;

    const PORCELAIN: &str = "\
worktree /repo
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main

worktree /repo/.claude/worktrees/fix
HEAD 2222222222222222222222222222222222222222
branch refs/heads/fix
locked reason here

worktree /wt/detached
HEAD 3333333333333333333333333333333333333333
detached
prunable gitdir file points to non-existent location

";

    #[test]
    fn parses_porcelain_blocks() {
        let list = parse_porcelain(PORCELAIN);
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].path, PathBuf::from("/repo"));
        assert_eq!(list[0].branch.as_deref(), Some("main"));
        assert_eq!(list[0].checkout(), "main");
        assert!(list[1].locked && !list[1].prunable);
        assert!(list[2].detached && list[2].prunable);
        assert_eq!(list[2].checkout(), "(detached 3333333)");
    }

    #[test]
    fn parses_bare_and_missing_final_blank_line() {
        let list = parse_porcelain(
            "worktree /r.git\nbare\n\nworktree /r/a\r\nHEAD abc\r\nbranch refs/heads/a",
        );
        assert_eq!(list.len(), 2);
        assert!(list[0].bare);
        assert_eq!(list[0].checkout(), "(bare)");
        assert_eq!(list[1].path, PathBuf::from("/r/a"));
        assert_eq!(list[1].checkout(), "a");
        assert!(parse_porcelain("").is_empty());
    }

    #[test]
    fn agents_label_names_the_first_and_counts_the_rest() {
        let names = |n: &[&str]| {
            n.iter()
                .map(std::string::ToString::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(agents_label(&[]), "");
        assert_eq!(agents_label(&names(&["Claude Code"])), "Claude Code");
        assert_eq!(agents_label(&names(&["a", "b"])), "a +1");
        let many = names(&[
            "claude-wsl-setup",
            "claude",
            "claude",
            "claude",
            "claude",
            "claude",
            "opencode",
        ]);
        assert_eq!(agents_label(&many), "claude-wsl-setup +6");
    }

    #[test]
    fn containing_prefers_the_deepest_worktree() {
        let roots = [
            PathBuf::from("/repo"),
            PathBuf::from("/repo/.claude/worktrees/fix"),
            PathBuf::from("/wt/b"),
        ];
        let at = |p: &str| containing(&roots, Path::new(p));
        assert_eq!(at("/repo/src"), Some(0));
        assert_eq!(at("/repo/.claude/worktrees/fix/src"), Some(1));
        assert_eq!(at("/repo/.claude/worktrees/fix"), Some(1));
        assert_eq!(at("/wt/b"), Some(2));
        // Whole components only.
        assert_eq!(at("/repository"), None);
        assert_eq!(at("/elsewhere"), None);
    }

    #[test]
    fn containing_matches_other_spellings_of_a_path() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        fs::create_dir(&real).unwrap();
        let roots = [real.clone()];
        #[cfg(unix)]
        {
            let link = tmp.path().join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert_eq!(containing(&roots, &link), Some(0));
            assert_eq!(containing(&[link], &real), Some(0));
        };
        assert_eq!(containing(&roots, &real), Some(0));
    }

    #[test]
    fn agents_go_to_their_worktree() {
        let mut list = parse_porcelain(PORCELAIN);
        let agent = |label: &str, cwd: &str| AgentCwd {
            label: label.into(),
            cwd: cwd.into(),
        };
        assign_agents(
            &mut list,
            &[
                agent("claude (w1:p2)", "/repo/src"),
                agent("codex (w2:p1)", "/repo/.claude/worktrees/fix"),
                agent("claude (w3:p1)", "/somewhere/else"),
            ],
        );
        assert_eq!(list[0].agents, ["claude (w1:p2)"]);
        assert_eq!(list[1].agents, ["codex (w2:p1)"]);
        assert!(list[2].agents.is_empty());
    }

    #[test]
    fn hc_agents_skip_shells_and_own_terminal() {
        // Shape of real `hc ls --json` output.
        let ls = json!({"hidden_finished": 8, "terminals": [
            {"address": "t2", "agent": "zsh", "cwd": "/repo", "state": "live", "turn": 30, "where": "repo / 1"},
            {"address": "t15", "agent": "claude-code", "cwd": "/repo", "state": "live", "status": "done", "turn": 20, "where": "repo / 1"},
            {"address": "t2j", "agent": "claude-code", "cwd": "/wt/b", "name": "w-b", "parent": "t1m", "state": "live", "status": "working", "turn": 0, "where": "kura / 1"},
            {"address": "t9", "agent": "claude-code", "cwd": "/repo", "status": "idle"},
            {"address": "t3", "agent": "claude-code", "status": "idle"}
        ]});
        assert_eq!(
            hc_agents(&ls, "t9"),
            [
                AgentCwd {
                    label: "claude-code (t15)".into(),
                    cwd: "/repo".into()
                },
                AgentCwd {
                    label: "claude-code \"w-b\" (t2j)".into(),
                    cwd: "/wt/b".into()
                },
            ]
        );
        assert!(hc_agents(&json!({}), "t9").is_empty());
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    /// A repository with one commit and a linked worktree `wt-a`; returns
    /// (temp dir, repo, worktree), canonicalized.
    fn repo_with_worktree() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let repo = base.join("repo");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        git(
            &repo,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        );
        let wt = base.join("wt-a");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat-a",
                wt.to_str().unwrap(),
            ],
        );
        fs::write(wt.join("in-wt.txt"), "x").unwrap();
        (tmp, repo, wt)
    }

    #[test]
    fn w_lists_worktrees_and_enter_opens_one_in_the_active_pane() {
        let (_tmp, repo, wt) = repo_with_worktree();
        let mut app = App::with_dir(Picker::halfblocks(), repo.clone()).unwrap();
        app.active = PaneType::Right;
        let _ = app.apply(Cmd::ToggleWorktrees);
        let Mode::Worktrees { items, selected } = &app.mode else {
            panic!("not listing worktrees");
        };
        let paths: Vec<_> = items.iter().map(|w| w.path.clone()).collect();
        assert_eq!(paths, [repo.clone(), wt.clone()]);
        assert_eq!(items[1].branch.as_deref(), Some("feat-a"));
        // The cursor starts on the worktree the pane is in.
        assert_eq!(*selected, 0);
        let _ = app.apply(Cmd::MoveDown(5));
        assert!(matches!(app.mode, Mode::Worktrees { selected: 1, .. }));
        let _ = app.apply(Cmd::Open);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(app.right.current_dir(), wt);
        assert_eq!(app.left.current_dir(), repo);
        // From inside the worktree the cursor starts on it.
        let _ = app.apply(Cmd::ToggleWorktrees);
        assert!(matches!(app.mode, Mode::Worktrees { selected: 1, .. }));
        let _ = app.apply(Cmd::MoveUp(1));
        let _ = app.apply(Cmd::Refresh);
        assert!(matches!(app.mode, Mode::Worktrees { selected: 0, .. }));
        // `W` again, Esc and q close the list.
        let _ = app.apply(Cmd::ToggleWorktrees);
        assert!(matches!(app.mode, Mode::Filer));
        let _ = app.apply(Cmd::ToggleWorktrees);
        let _ = app.apply(Cmd::Back);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(app.right.current_dir(), wt);
    }

    #[test]
    fn w_outside_a_repository_reports_it() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::with_dir(Picker::halfblocks(), tmp.path().to_path_buf()).unwrap();
        let _ = app.apply(Cmd::ToggleWorktrees);
        assert!(matches!(app.mode, Mode::Filer));
        let msg = app.message.as_ref().unwrap();
        assert_eq!(msg.level, crate::app::MessageLevel::Error);
        assert_eq!(msg.text, "Not in a git repository");
    }

    #[test]
    fn enter_on_a_removed_worktree_keeps_the_list() {
        let (_tmp, repo, wt) = repo_with_worktree();
        let mut app = App::with_dir(Picker::halfblocks(), repo.clone()).unwrap();
        let _ = app.apply(Cmd::ToggleWorktrees);
        fs::remove_dir_all(&wt).unwrap();
        let _ = app.apply(Cmd::MoveDown(1));
        let _ = app.apply(Cmd::Open);
        assert!(matches!(app.mode, Mode::Worktrees { .. }));
        assert_eq!(app.left.current_dir(), repo);
        assert_eq!(
            app.message.as_ref().unwrap().level,
            crate::app::MessageLevel::Error
        );
    }

    /// Wait until an answer from the background is put on the list.
    fn settle(app: &mut App) {
        let give_up = Instant::now() + Duration::from_secs(30);
        while !app.poll_worktree_agents() {
            assert!(Instant::now() < give_up, "no answer came");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// An ADE that answers only when the test says so: each
    /// [`Sink::survey`] waits for the next answer handed to
    /// [`FakeSink::answer`], for as long as it takes.
    struct FakeSink {
        /// Whether it ends once told that nobody waits (as Rex does); else
        /// it goes on to its answer (as an ADE asked with one call does).
        heeds_stop: bool,
        answers: std::sync::Mutex<Receiver<Result<crate::ade::Survey, String>>>,
        /// Tells that a `survey` started waiting.
        asked: std::sync::Mutex<Sender<()>>,
    }

    /// The test's end of a [`FakeSink`].
    struct FakeAde {
        answer: Sender<Result<crate::ade::Survey, String>>,
        asked: Receiver<()>,
    }

    impl FakeAde {
        /// An app listing `repo`, in an ADE that answers through the
        /// returned handle.
        fn app(repo: &Path) -> (App, FakeAde) {
            Self::app_with(repo, false)
        }

        /// [`FakeAde::app`], in an ADE that ends a search once told that
        /// nobody waits for it.
        fn stoppable(repo: &Path) -> (App, FakeAde) {
            Self::app_with(repo, true)
        }

        fn app_with(repo: &Path, heeds_stop: bool) -> (App, FakeAde) {
            let (answer, answers) = mpsc::channel();
            let (asked_tx, asked) = mpsc::channel();
            let sink = Arc::new(FakeSink {
                heeds_stop,
                answers: std::sync::Mutex::new(answers),
                asked: std::sync::Mutex::new(asked_tx),
            });
            let mut app = App::with_dir(Picker::halfblocks(), repo.to_path_buf()).unwrap();
            app.agent.worktree_agents.read =
                Some(Arc::new(move |stopped| sink_agents(sink.as_ref(), stopped)));
            (app, FakeAde { answer, asked })
        }

        /// Answer the question being waited on with these agents
        /// (`(pane, cwd)`) and this many panes not asked.
        fn agents(&self, agents: &[(&str, &Path)], unasked: usize) {
            let agents = agents
                .iter()
                .map(|(pane, cwd)| crate::ade::Agent {
                    pane_id: (*pane).into(),
                    workspace_id: String::new(),
                    tab_id: String::new(),
                    agent: Some("claude".into()),
                    name: None,
                    cwd: Some(cwd.to_path_buf()),
                })
                .collect();
            self.answer
                .send(Ok(crate::ade::Survey { agents, unasked }))
                .unwrap();
        }

        /// Wait until the ADE is asked once more.
        fn asked(&self) {
            self.asked.recv_timeout(Duration::from_secs(30)).unwrap();
        }
    }

    impl Sink for FakeSink {
        fn location(&self) -> crate::ade::Location {
            crate::ade::Location {
                pane: Some("own".into()),
                ..Default::default()
            }
        }
        fn supports(&self, _: Feature) -> bool {
            true
        }
        fn agents(&self) -> Result<Vec<crate::ade::Agent>, String> {
            self.survey(&|| false).map(|found| found.agents)
        }
        fn survey(&self, stopped: Stopped<'_>) -> Result<crate::ade::Survey, String> {
            let _ = self.asked.lock().unwrap().send(());
            let answers = self.answers.lock().unwrap();
            if !self.heeds_stop {
                return answers.recv().map_err(|e| e.to_string())?;
            }
            loop {
                if stopped() {
                    return Err("stopped".into());
                }
                match answers.recv_timeout(Duration::from_millis(1)) {
                    Ok(answer) => return answer,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(e) => return Err(e.to_string()),
                }
            }
        }
        fn send_text(&self, _: &crate::ade::Agent, _: &str) -> Result<(), String> {
            Err("not in this test".into())
        }
        fn send_confirm_always(&self) -> bool {
            false
        }
    }

    fn agents_of(app: &App) -> Vec<Vec<String>> {
        let Mode::Worktrees { items, .. } = &app.mode else {
            panic!("not listing worktrees");
        };
        items.iter().map(|w| w.agents.clone()).collect()
    }

    #[test]
    fn w_opens_without_waiting_for_the_agents() {
        // On a thread of its own, so that a `W` that waits for the ADE
        // fails here instead of hanging the tests.
        let (opened_tx, opened) = mpsc::channel();
        let test = std::thread::spawn(move || {
            let (_tmp, repo, wt) = repo_with_worktree();
            // The ADE does not answer until told to, below.
            let (mut app, ade) = FakeAde::app(&repo);
            let _ = app.apply(Cmd::ToggleWorktrees);
            opened_tx.send(()).unwrap();
            assert_eq!(agents_of(&app), [[""; 0], [""; 0]]);
            assert!(app.agent.worktree_agents.busy());
            // The list works meanwhile.
            ade.asked();
            assert!(!app.poll_worktree_agents());
            let _ = app.apply(Cmd::MoveDown(1));
            assert!(matches!(app.mode, Mode::Worktrees { selected: 1, .. }));
            assert!(app.message.is_none());
            // The agents come: on their rows, kura's own pane left out.
            ade.agents(&[("own", &repo), ("p2", &repo.join("src")), ("p3", &wt)], 0);
            settle(&mut app);
            assert_eq!(agents_of(&app), [["claude (p2)"], ["claude (p3)"]]);
            assert!(matches!(app.mode, Mode::Worktrees { selected: 1, .. }));
            assert!(!app.agent.worktree_agents.busy());
            assert!(app.message.is_none());
        });
        // Far longer than listing two worktrees takes; the ADE itself
        // never answers on its own.
        let came = opened.recv_timeout(Duration::from_secs(20));
        assert!(came.is_ok(), "`W` waited for the agents: {came:?}");
        test.join().unwrap();
    }

    #[test]
    fn the_answer_still_comes_after_the_key_help_was_opened_over_the_list() {
        let (_tmp, repo, wt) = repo_with_worktree();
        let (mut app, ade) = FakeAde::app(&repo);
        let _ = app.apply(Cmd::ToggleWorktrees);
        ade.asked();
        // `?` over the list does not close it.
        let _ = app.apply(Cmd::Help);
        assert!(matches!(app.mode, Mode::Help { .. }));
        assert!(!app.poll_worktree_agents());
        assert!(app.agent.worktree_agents.busy());
        let _ = app.apply(Cmd::Back);
        assert!(matches!(app.mode, Mode::Worktrees { .. }));
        assert!(app.agent.worktree_agents.busy());
        ade.agents(&[("p3", &wt)], 0);
        settle(&mut app);
        assert_eq!(agents_of(&app), [vec![], vec!["claude (p3)".to_string()]]);
        // Come while the help is open, it is on the rows under it.
        let _ = app.apply(Cmd::Refresh);
        let _ = app.apply(Cmd::Help);
        ade.agents(&[("p2", &repo)], 0);
        settle(&mut app);
        assert!(matches!(app.mode, Mode::Help { .. }));
        assert!(!app.agent.worktree_agents.busy());
        let _ = app.apply(Cmd::Back);
        assert_eq!(agents_of(&app), [vec!["claude (p2)".to_string()], vec![]]);
    }

    #[test]
    fn reading_again_and_again_asks_the_ade_one_at_a_time() {
        let (_tmp, repo, wt) = repo_with_worktree();
        let (mut app, ade) = FakeAde::app(&repo);
        let _ = app.apply(Cmd::ToggleWorktrees);
        // `R` held down while the first question is out.
        for _ in 0..5 {
            let _ = app.apply(Cmd::Refresh);
        }
        assert_eq!(app.agent.worktree_agents.started, 1);
        // Once it ends, one more for all of them.
        ade.agents(&[("p2", &repo)], 0);
        ade.agents(&[("p2", &wt)], 0);
        settle(&mut app);
        assert_eq!(app.agent.worktree_agents.started, 2);
        assert_eq!(agents_of(&app), [vec![], vec!["claude (p2)".to_string()]]);
        assert!(!app.agent.worktree_agents.busy());
        // Each thread asked once: nothing more is out.
        ade.asked();
        ade.asked();
        assert!(ade.asked.try_recv().is_err());
    }

    /// Wait until the thread asking the ADE has ended, without an answer
    /// being put on the list.
    fn ended(app: &mut App) {
        let give_up = Instant::now() + Duration::from_secs(30);
        while app.agent.worktree_agents.running {
            assert!(!app.poll_worktree_agents());
            assert!(Instant::now() < give_up, "the thread did not end");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn reading_again_stops_the_question_still_out() {
        let (_tmp, repo, wt) = repo_with_worktree();
        let (mut app, ade) = FakeAde::stoppable(&repo);
        let _ = app.apply(Cmd::ToggleWorktrees);
        ade.asked();
        let _ = app.apply(Cmd::Refresh);
        // The first question ends on its own, never answered: the one
        // answer goes to the second, which did not wait for an ADE that
        // takes its time.
        let give_up = Instant::now() + Duration::from_secs(30);
        while app.agent.worktree_agents.started < 2 {
            assert!(!app.poll_worktree_agents());
            assert!(Instant::now() < give_up, "the first did not end");
            std::thread::sleep(Duration::from_millis(2));
        }
        ade.asked();
        ade.agents(&[("p3", &wt)], 0);
        settle(&mut app);
        assert_eq!(agents_of(&app), [vec![], vec!["claude (p3)".to_string()]]);
        assert_eq!(app.agent.worktree_agents.started, 2);
    }

    #[test]
    fn closing_the_list_stops_the_question_still_out() {
        let (_tmp, repo, wt) = repo_with_worktree();
        let (mut app, ade) = FakeAde::stoppable(&repo);
        let _ = app.apply(Cmd::ToggleWorktrees);
        ade.asked();
        let _ = app.apply(Cmd::ToggleWorktrees);
        assert!(matches!(app.mode, Mode::Filer));
        // Never answered, and yet it ends.
        ended(&mut app);
        assert!(app.message.is_none());
        // The list opened again asks at once.
        let _ = app.apply(Cmd::ToggleWorktrees);
        ade.asked();
        ade.agents(&[("p3", &wt)], 0);
        settle(&mut app);
        assert_eq!(agents_of(&app), [vec![], vec!["claude (p3)".to_string()]]);
    }

    #[test]
    fn every_way_out_of_the_list_stops_waiting() {
        let (_tmp, repo, _wt) = repo_with_worktree();
        let (mut app, ade) = FakeAde::app(&repo);
        type Leave = fn(&mut App);
        let leave: [(&str, Leave); 4] = [
            ("W", |app| {
                let _ = app.apply(Cmd::ToggleWorktrees);
            }),
            ("Esc", |app| {
                let _ = app.apply(Cmd::Back);
            }),
            ("Enter", |app| {
                let _ = app.apply(Cmd::Open);
            }),
            ("kura msg", |app| {
                assert!(app.leave_for_external("test"));
            }),
        ];
        for (how, leave) in leave {
            let _ = app.apply(Cmd::ToggleWorktrees);
            assert!(app.agent.worktree_agents.busy(), "{how}");
            leave(&mut app);
            assert!(matches!(app.mode, Mode::Filer), "{how}");
            assert!(!app.agent.worktree_agents.busy(), "{how}");
            // What comes afterwards says nothing.
            ade.answer.send(Err("fake: down".into())).unwrap();
            let give_up = Instant::now() + Duration::from_secs(30);
            while app.agent.worktree_agents.running {
                assert!(!app.poll_worktree_agents(), "{how}");
                assert!(Instant::now() < give_up, "{how}: the thread did not end");
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(app.message.is_none(), "{how}");
        }
    }

    #[test]
    fn an_answer_to_an_older_question_is_dropped() {
        let (_tmp, repo, wt) = repo_with_worktree();
        let (mut app, ade) = FakeAde::app(&repo);
        let _ = app.apply(Cmd::ToggleWorktrees);
        ade.asked();
        // Read again while the first question is still out.
        let _ = app.apply(Cmd::Refresh);
        // The first answer says the agent is in the repository, the second
        // that it went to the worktree.
        ade.agents(&[("p2", &repo)], 0);
        ade.agents(&[("p2", &wt)], 0);
        settle(&mut app);
        // Only the second was ever put on the list.
        assert_eq!(agents_of(&app), [vec![], vec!["claude (p2)".to_string()]]);
        assert!(!app.agent.worktree_agents.busy());
        assert!(!app.poll_worktree_agents());
    }

    #[test]
    fn a_reload_keeps_the_agents_until_the_new_ones_come() {
        let (_tmp, repo, wt) = repo_with_worktree();
        let (mut app, ade) = FakeAde::app(&repo);
        let _ = app.apply(Cmd::ToggleWorktrees);
        ade.agents(&[("p2", &repo)], 0);
        settle(&mut app);
        let _ = app.apply(Cmd::Refresh);
        assert_eq!(agents_of(&app), [vec!["claude (p2)".to_string()], vec![]]);
        assert!(app.agent.worktree_agents.busy());
        ade.agents(&[("p2", &wt)], 0);
        settle(&mut app);
        assert_eq!(agents_of(&app), [vec![], vec!["claude (p2)".to_string()]]);
    }

    #[test]
    fn an_answer_after_the_list_was_closed_is_dropped() {
        let (_tmp, repo, wt) = repo_with_worktree();
        let (mut app, ade) = FakeAde::app(&repo);
        let _ = app.apply(Cmd::ToggleWorktrees);
        ade.asked();
        let _ = app.apply(Cmd::ToggleWorktrees);
        assert!(matches!(app.mode, Mode::Filer));
        // Not waited for any more, and nothing is said when it fails.
        assert!(!app.poll_worktree_agents());
        assert!(!app.agent.worktree_agents.busy());
        ade.answer.send(Err("fake: down".into())).unwrap();
        // Opened again: only the answer to the new question shows.
        let _ = app.apply(Cmd::ToggleWorktrees);
        ade.agents(&[("p3", &wt)], 0);
        settle(&mut app);
        assert_eq!(agents_of(&app), [vec![], vec!["claude (p3)".to_string()]]);
        assert!(app.message.is_none());
    }

    #[test]
    fn blocks_not_asked_in_time_are_reported() {
        let (_tmp, repo, _wt) = repo_with_worktree();
        let (mut app, ade) = FakeAde::app(&repo);
        let _ = app.apply(Cmd::ToggleWorktrees);
        ade.agents(&[("p2", &repo)], 3);
        settle(&mut app);
        assert_eq!(agents_of(&app), [vec!["claude (p2)".to_string()], vec![]]);
        let msg = app.message.as_ref().unwrap();
        assert_eq!(msg.level, crate::app::MessageLevel::Info);
        assert_eq!(
            msg.text,
            "Agents: 3 block(s) could not be asked in time (R: read again)"
        );
    }

    #[test]
    fn a_failing_or_panicking_lookup_leaves_the_list_and_reports() {
        let (_tmp, repo, _wt) = repo_with_worktree();
        let (mut app, ade) = FakeAde::app(&repo);
        let _ = app.apply(Cmd::ToggleWorktrees);
        ade.agents(&[("p2", &repo)], 0);
        settle(&mut app);
        // The agents shown before are not kept as if they were still true.
        let _ = app.apply(Cmd::Refresh);
        ade.answer.send(Err("fake: down".into())).unwrap();
        settle(&mut app);
        assert_eq!(agents_of(&app), [[""; 0], [""; 0]]);
        let msg = app.message.take().unwrap();
        assert_eq!(msg.level, crate::app::MessageLevel::Error);
        assert_eq!(msg.text, "Cannot list agents: fake: down");
        // A panic on the background thread ends as a message too.
        app.agent.worktree_agents.read = Some(Arc::new(|_| panic!("fake panic")));
        let _ = app.apply(Cmd::Refresh);
        settle(&mut app);
        assert!(matches!(&app.mode, Mode::Worktrees { items, .. } if items.len() == 2));
        assert_eq!(
            app.message.as_ref().unwrap().text,
            "Cannot list agents: internal error"
        );
    }

    #[cfg(unix)]
    #[test]
    fn herdr_agents_from_every_workspace_are_matched() {
        use crate::ade::tests::FakeHerdr;
        let (_tmp, repo, wt) = repo_with_worktree();
        let Some(fake) = FakeHerdr::with_agents(json!([
            // kura's own pane is never listed.
            {"pane_id": "w1:p1", "workspace_id": "w1", "tab_id": "w1:t1", "agent": "claude", "cwd": repo},
            {"pane_id": "w1:p2", "workspace_id": "w1", "tab_id": "w1:t1", "agent": "claude", "cwd": repo.join("src")},
            {"pane_id": "w2:p1", "workspace_id": "w2", "tab_id": "w2:t1", "agent": "codex", "name": "fixer", "cwd": wt},
        ])) else {
            return;
        };
        let mut app = App::with_dir(Picker::halfblocks(), repo.clone()).unwrap();
        app.agent.ade = Ade::Herdr(fake.env());
        let _ = app.apply(Cmd::ToggleWorktrees);
        settle(&mut app);
        let Mode::Worktrees { items, .. } = &app.mode else {
            panic!("not listing worktrees");
        };
        assert_eq!(items[0].agents, ["claude (w1:p2)"]);
        assert_eq!(items[1].agents, ["codex \"fixer\" (w2:p1)"]);
        assert_eq!(fake.requests.lock().unwrap()[0]["method"], "agent.list");
    }

    #[cfg(unix)]
    #[test]
    fn worktrees_are_listed_when_herdr_fails() {
        let (_tmp, repo, _wt) = repo_with_worktree();
        let mut app = App::with_dir(Picker::halfblocks(), repo.clone()).unwrap();
        app.agent.ade = Ade::Herdr(crate::ade::HerdrEnv {
            socket: PathBuf::from("/nonexistent/kura-test.sock"),
            pane_id: None,
            workspace_id: None,
            tab_id: None,
            send_confirm_always: false,
        });
        let _ = app.apply(Cmd::ToggleWorktrees);
        assert!(matches!(&app.mode, Mode::Worktrees { items, .. } if items.len() == 2));
        settle(&mut app);
        assert!(app
            .message
            .as_ref()
            .unwrap()
            .text
            .starts_with("Cannot list agents: herdr: "));
    }

    #[cfg(unix)]
    #[test]
    fn run_with_timeout_gives_up_on_a_stuck_command() {
        let start = Instant::now();
        let err = run_with_timeout(
            Command::new("sh").args(["-c", "sleep 5"]),
            Duration::from_millis(200),
        )
        .unwrap_err();
        assert_eq!(err, "sh did not respond");
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(
            run_with_timeout(Command::new("sh").args(["-c", "echo hi"]), HC_TIMEOUT).unwrap(),
            "hi\n"
        );
        assert!(run_with_timeout(Command::new("sh").args(["-c", "exit 3"]), HC_TIMEOUT).is_err());
    }
}
