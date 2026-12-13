//! The log of what the user did with files in kura (`kura log`), so that
//! a coding agent can learn that a file it works on was moved, renamed,
//! copied or thrown away, instead of carrying on with the old path. It is
//! the other way round from Agent changes ([`crate::agent_changes`]).
//!
//! - What is written: every operation [`crate::undo`] remembers (copies,
//!   moves, renames, bulk renames, new folders, moves to the Trash, plans
//!   from AI that the user approved), plus deleting for good and undo.
//!   One line of JSON per file ([`Entry`]); the files one key moved share
//!   a `group`, and an undo names the group it took back (`undoes`).
//!   Paths are real paths (`host:/path` on an ssh host); contents and the
//!   text shown in the status line are never written.
//! - One file for every kura ([`log_path`]): each line says which kura
//!   wrote it ([`Instance`]). Each write opens the file, takes a lock
//!   (`flock` on a lock file of its own, never replaced), writes, and
//!   closes, so that lines never mix and none is lost when another kura
//!   trims the file meanwhile ([`append`]: it writes a new file and
//!   renames it over the old one, under the same lock).
//! - Private places ([`crate::guard::Sensitive`]) are never written, not
//!   even hashed ([`redact`]): an operation inside them is left out, and
//!   one that crosses the border shows the private side as `<private>`.
//! - Private mode (`kura --private`, `KURA_LOG=off`, or a start folder
//!   that is private) writes nothing at all.
//!
//! Readers ([`read`], `kura log`, the `G` list) keep the lines whose
//! `from` or `to` lies under the folders they ask about.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::guard::Sensitive;
use crate::undo::Action;
use crate::vfs::Location;

/// The log file's name, in kura's state folder.
pub const FILE_NAME: &str = "human-changes.log";

/// What a private place is written as.
pub const PRIVATE: &str = "<private>";

/// Environment variable: `off` starts kura in private mode.
pub const LOG_ENV: &str = "KURA_LOG";

/// Default of `[log] keep_days`.
pub const KEEP_DAYS: u64 = 7;

/// Default of `[log] keep_lines`.
pub const KEEP_LINES: usize = 10_000;

/// How often (in writes of one kura) the log is trimmed; the first write
/// of each kura trims it too.
const TRIM_EVERY: u64 = 50;

/// `$XDG_STATE_HOME/kura/human-changes.log`, else
/// `~/.local/state/kura/human-changes.log`.
pub fn log_path(
    xdg_state_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    crate::guard::state_file(xdg_state_home, home, FILE_NAME)
}

/// [`log_path`] for this environment.
pub fn log_path_from_env() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    log_path(
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        home.as_deref(),
    )
}

/// Whether `KURA_LOG` asks for private mode (`off`, `false`, `0`, `no`).
pub fn env_says_off(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "off" | "false" | "0" | "no"
        )
    })
}

/// Milliseconds since the epoch.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The operation a line is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// `c`, or `p` of copied entries.
    Copy,
    /// `m`, or `p` of moved entries.
    Move,
    /// `r`.
    Rename,
    /// `E`.
    BulkRename,
    /// `F`.
    Mkdir,
    /// `x`.
    Trash,
    /// `X`.
    Delete,
    /// A plan from AI that the user approved: each line says what the
    /// step did (`plan_move`, `plan_copy`, ...).
    Plan,
}

impl Op {
    pub fn name(self) -> &'static str {
        match self {
            Op::Copy => "copy",
            Op::Move => "move",
            Op::Rename => "rename",
            Op::BulkRename => "bulk_rename",
            Op::Mkdir => "mkdir",
            Op::Trash => "trash",
            Op::Delete => "delete",
            Op::Plan => "plan",
        }
    }
}

/// Which kura wrote a line: for people reading `kura log`, never for
/// choosing lines.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Instance {
    pub pid: u32,
    /// When it started (UTC).
    pub started: String,
    /// The folder it was started in (`<private>` if that is private).
    #[serde(default)]
    pub dir: String,
    /// herdr's workspace / tab / pane, inside TUI herdr.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub herdr_workspace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub herdr_tab: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub herdr_pane: Option<String>,
    /// The hc (Herdr.app) terminal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hc_terminal: Option<String>,
}

impl Instance {
    /// This kura: `pid`, started at `started_ms`, in `dir` (already made
    /// safe to write), in the terminal `vars` tell. As in
    /// [`crate::ipc::Info::new`]: the herdr ids only inside herdr
    /// (`HERDR_ENV=1`), and neither they nor the hc terminal inside the
    /// terminal of Orca or T3 Code ([`crate::ade::app_terminal`]), where
    /// they came down from where the app was started.
    pub fn new(pid: u32, started_ms: u64, dir: String, vars: &crate::ade::AdeVars) -> Instance {
        let set = |v: &Option<String>| {
            v.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        };
        let in_app = crate::ade::app_terminal(vars.term_program.as_deref()).is_some();
        let herdr = !in_app && set(&vars.herdr_env).as_deref() == Some("1");
        Instance {
            pid,
            started: crate::guard::utc_timestamp_ms(started_ms),
            dir,
            herdr_workspace: set(&vars.herdr_workspace_id).filter(|_| herdr),
            herdr_tab: set(&vars.herdr_tab_id).filter(|_| herdr),
            herdr_pane: set(&vars.herdr_pane_id).filter(|_| herdr),
            hc_terminal: set(&vars.hc_terminal_id).filter(|_| !in_app),
        }
    }

    /// `pid-started`: unique among the kuras of this machine.
    pub fn id(&self) -> String {
        format!("{}-{}", self.pid, self.started)
    }

    /// Where it ran, for people: `herdr w1 t2 p3`, `hc t5`, or `pid 123`.
    pub fn label(&self) -> String {
        if let Some(p) = &self.herdr_pane {
            let w = self.herdr_workspace.as_deref().unwrap_or("?");
            let t = self.herdr_tab.as_deref().unwrap_or("?");
            return format!("herdr {w} {t} {p}");
        }
        if let Some(t) = &self.hc_terminal {
            return format!("hc {t}");
        }
        format!("pid {}", self.pid)
    }
}

/// One line of the log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// UTC with milliseconds, always as long (it sorts as text).
    pub time: String,
    /// Line number within the kura that wrote it.
    pub seq: u64,
    pub op: String,
    /// What it was (`None` for a new folder), or `<private>`.
    pub from: Option<String>,
    /// What it became (`None` for a removal), or `<private>`.
    pub to: Option<String>,
    /// `ok`, `failed`, or `undone` (an undo that worked).
    pub result: String,
    /// The operation (one key) the line belongs to.
    pub group: String,
    /// For an undo: the group it took back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undoes: Option<String>,
    /// `user`, or `agent` for what an AI asked kura to do (`kura msg`).
    #[serde(default = "user")]
    pub by: String,
    pub instance: Instance,
}

fn user() -> String {
    "user".into()
}

/// One file that changed, before the private places are taken out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub op: String,
    pub from: Option<Location>,
    pub to: Option<Location>,
    pub ok: bool,
}

impl Change {
    pub fn new(op: &str, from: Option<Location>, to: Option<Location>, ok: bool) -> Change {
        Change {
            op: op.to_string(),
            from,
            to,
            ok,
        }
    }
}

/// The hosts of the two sides of an operation (`None`: local).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hosts {
    /// Where entries came from (and where a rename, a new folder or a
    /// removal took place).
    pub src: Option<String>,
    /// Where entries went (copies and moves).
    pub dst: Option<String>,
}

impl Hosts {
    /// Both sides in the same place.
    pub fn same(host: Option<&str>) -> Hosts {
        Hosts {
            src: host.map(str::to_string),
            dst: host.map(str::to_string),
        }
    }
}

/// What the log knows of an undo record: its group, the hosts, and
/// whether it was written (one done in private mode is not, and neither
/// is its undo).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    /// `None` when nothing was written (all of it private).
    pub group: Option<String>,
    pub hosts: Hosts,
    pub logged: bool,
}

fn place(host: &Option<String>, path: &Path) -> Location {
    match host {
        Some(h) => Location::Remote {
            host: h.clone(),
            path: path.to_path_buf(),
        },
        None => Location::Local(path.to_path_buf()),
    }
}

/// The changes `actions` made, as the operation `op` did them. A bulk
/// rename moves each entry through a temporary name: only where it
/// started and where it ended are written ([`join_moves`]).
pub fn changes_of(op: Op, actions: &[Action], hosts: &Hosts) -> Vec<Change> {
    let changes = changes_of_each(op, actions, hosts);
    if op == Op::BulkRename {
        join_moves(changes)
    } else {
        changes
    }
}

/// Moves that go on from where an earlier one ended (`a → tmp`, then
/// `tmp → b`) as one (`a → b`); one that ends where it started is
/// dropped. Only moves that worked are joined.
pub fn join_moves(changes: Vec<Change>) -> Vec<Change> {
    let mut out: Vec<Change> = Vec::new();
    for c in changes {
        if let (Some(from), Some(_), true) = (&c.from, &c.to, c.ok) {
            if let Some(prev) = out
                .iter_mut()
                .rev()
                .find(|p| p.ok && p.from.is_some() && p.to.as_ref() == Some(from))
            {
                prev.to = c.to;
                continue;
            }
        }
        out.push(c);
    }
    out.retain(|c| c.from.is_none() || c.from != c.to);
    out
}

fn changes_of_each(op: Op, actions: &[Action], hosts: &Hosts) -> Vec<Change> {
    actions
        .iter()
        .map(|a| {
            let (kind, from, to) = match a {
                Action::Moved { from, to, .. } => (
                    Op::Move,
                    Some(place(&hosts.src, from)),
                    Some(place(&hosts.dst, to)),
                ),
                Action::Created {
                    path,
                    source: Some(src),
                    ..
                } => (
                    Op::Copy,
                    Some(place(&hosts.src, src)),
                    Some(place(&hosts.dst, path)),
                ),
                Action::Created { path, .. } => (Op::Mkdir, None, Some(place(&hosts.dst, path))),
                // The Trash is always local.
                Action::Trashed { path, .. } => (Op::Trash, Some(place(&None, path)), None),
            };
            let name = match (op, kind) {
                (Op::Plan, kind) => format!("plan_{}", kind.name()),
                // A paste that replaced an entry trashes nothing itself.
                (op, _) => op.name().to_string(),
            };
            Change {
                op: name,
                from,
                to,
                ok: true,
            }
        })
        .collect()
}

/// The changes taking `actions` back made (`each`: which were taken back),
/// moves through temporary names joined ([`join_moves`]).
pub fn undo_changes(actions: &[Action], each: &[bool], hosts: &Hosts) -> Vec<Change> {
    let changes = actions
        .iter()
        .zip(each)
        .rev()
        .map(|(a, &ok)| {
            let (from, to) = match a {
                Action::Moved { from, to, .. } => {
                    (Some(place(&hosts.dst, to)), Some(place(&hosts.src, from)))
                }
                // A copy or new folder went to the Trash.
                Action::Created { path, .. } => (Some(place(&hosts.dst, path)), None),
                Action::Trashed { path, .. } => (None, Some(place(&None, path))),
            };
            Change {
                op: "undo".into(),
                from,
                to,
                ok,
            }
        })
        .collect();
    join_moves(changes)
}

/// How `place` is written: its real path (`host:/path` on an ssh host,
/// `..` removed by the text).
pub fn place_text(place: &Location) -> String {
    match place {
        // The path goes on through the archive (`/a/b.zip/c`).
        Location::Archive { outer, path } => place_text(&outer.with_path(path.clone())),
        Location::Local(p) => crate::guard::real_path(p)
            .unwrap_or_else(|_| p.clone())
            .display()
            .to_string(),
        Location::Remote { host, path } => {
            let mut out = PathBuf::from("/");
            for c in path.components() {
                match c {
                    std::path::Component::Normal(n) => out.push(n),
                    std::path::Component::ParentDir => {
                        out.pop();
                    }
                    _ => {}
                }
            }
            format!("{host}:{}", out.display())
        }
    }
}

/// What to write of a change whose sides are `(text, private)`: `None`
/// when nothing may be written (it happened inside private places, or
/// removed or made a private entry); otherwise `from` / `to`, the private
/// side as [`PRIVATE`].
pub fn redact(
    from: Option<(String, bool)>,
    to: Option<(String, bool)>,
) -> Option<(Option<String>, Option<String>)> {
    let public = |side: &Option<(String, bool)>| side.as_ref().is_some_and(|(_, p)| !p);
    if !public(&from) && !public(&to) {
        return None;
    }
    let show = |side: Option<(String, bool)>| {
        side.map(|(text, private)| if private { PRIVATE.to_string() } else { text })
    };
    Some((show(from), show(to)))
}

/// How long lines are kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keep {
    pub days: u64,
    pub lines: usize,
}

impl Default for Keep {
    fn default() -> Keep {
        Keep {
            days: KEEP_DAYS,
            lines: KEEP_LINES,
        }
    }
}

/// The lines of `text` to keep at `now_ms`: those not older than
/// `keep.days`, at most the last `keep.lines`. Lines that are not
/// entries (a line cut short) are dropped.
pub fn trim_text(text: &str, now_ms: u64, keep: Keep) -> String {
    let oldest = now_ms.saturating_sub(keep.days.saturating_mul(86_400_000));
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| {
            serde_json::from_str::<Entry>(l)
                .ok()
                .and_then(|e| parse_time(&e.time))
                .is_some_and(|t| t >= oldest)
        })
        .collect();
    let start = lines.len().saturating_sub(keep.lines);
    let mut out = lines[start..].join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

fn private_dir(dir: &Path) -> io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700)
    };
    b.create(dir)
}

fn private_file(path: &Path, append: bool) -> io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    if append {
        o.create(true).append(true);
    } else {
        o.create(true).write(true).truncate(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600)
    };
    o.open(path)
}

/// An exclusive lock on the lock file next to the log, held until
/// dropped. `flock` locks belong to the open file, so two threads of one
/// process exclude each other too.
struct Lock(#[expect(dead_code, reason = "held for its lock")] std::fs::File);

impl Lock {
    fn take(log: &Path) -> io::Result<Lock> {
        let mut name = log.file_name().unwrap_or_default().to_os_string();
        name.push(".lock");
        let file = private_file(&log.with_file_name(name), true)?;
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            loop {
                // SAFETY: flock on a descriptor we own; released on close.
                if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } == 0 {
                    break;
                }
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
        }
        Ok(Lock(file))
    }
}

/// Append `lines` (whole lines) to the log at `path` with one write,
/// under the lock; with `trim`, then trim the log ([`trim_text`]) by
/// writing the kept lines to a new file and renaming it over the log.
pub fn append(path: &Path, lines: &str, trim: Option<(u64, Keep)>) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        private_dir(dir)?;
    }
    let _lock = Lock::take(path)?;
    if !lines.is_empty() {
        private_file(path, true)?.write_all(lines.as_bytes())?;
    }
    if let Some((now, keep)) = trim {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let kept = trim_text(&text, now, keep);
        if kept != text {
            let mut name = path.file_name().unwrap_or_default().to_os_string();
            name.push(format!(".{}.tmp", std::process::id()));
            let tmp = path.with_file_name(name);
            let res = private_file(&tmp, false)
                .and_then(|mut f| f.write_all(kept.as_bytes()).and_then(|()| f.sync_all()))
                .and_then(|()| std::fs::rename(&tmp, path));
            if res.is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
            res?;
        }
    }
    Ok(())
}

/// The private places of `settings` (`[log] private`, with `policy`'s
/// `[ai] deny` and Claude Code rules), under `home`.
pub fn sensitive(
    policy: &crate::guard::Policy,
    settings: &crate::config::Settings,
    home: Option<&Path>,
) -> Sensitive {
    Sensitive::new(
        policy,
        &settings.list("log", "private"),
        home,
        settings.ai_claude_settings(),
    )
}

/// Whether this kura writes the log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recording {
    On,
    /// Private mode: nothing is written. `auto`: because the start folder
    /// is private.
    Private {
        auto: bool,
    },
    /// `[log] human_changes = false`, or no place for the log.
    Off,
}

/// The log as one kura writes it.
pub struct Journal {
    pub path: Option<PathBuf>,
    pub recording: Recording,
    pub sensitive: Sensitive,
    pub instance: Instance,
    pub keep: Keep,
    seq: u64,
    groups: u64,
    writes: u64,
    /// Who the operations being done come from (`user` / `agent`).
    pub by: &'static str,
    /// Why the last write failed (shown in the status line's mark).
    pub error: Option<String>,
}

impl Default for Journal {
    fn default() -> Journal {
        Journal::off()
    }
}

impl Journal {
    /// A journal that writes nothing (tests, and before startup).
    pub fn off() -> Journal {
        Journal {
            path: None,
            recording: Recording::Off,
            sensitive: Sensitive::default(),
            instance: Instance::default(),
            keep: Keep::default(),
            seq: 0,
            groups: 0,
            writes: 0,
            by: "user",
            error: None,
        }
    }

    /// The journal of the kura started in `launch_dir`: `enabled` is
    /// `[log] human_changes`, `private` asks for private mode (`--private`
    /// or `KURA_LOG=off`); a private start folder asks for it too.
    pub fn start(
        path: Option<PathBuf>,
        launch_dir: &Path,
        enabled: bool,
        private: bool,
        sensitive: Sensitive,
        instance: Instance,
        keep: Keep,
    ) -> Journal {
        let start_private = sensitive.is_private_local(launch_dir);
        let recording = if !enabled || path.is_none() {
            Recording::Off
        } else if private {
            Recording::Private { auto: false }
        } else if start_private {
            Recording::Private { auto: true }
        } else {
            Recording::On
        };
        let mut instance = instance;
        instance.dir = if start_private {
            PRIVATE.into()
        } else {
            place_text(&Location::Local(launch_dir.to_path_buf()))
        };
        Journal {
            path,
            recording,
            sensitive,
            instance,
            keep,
            ..Journal::off()
        }
    }

    /// Take a reloaded config file (`Ctrl-r`): `enabled` is `[log]
    /// human_changes`. Private mode stays as it is.
    pub fn reconfigure(&mut self, enabled: bool, sensitive: Sensitive, keep: Keep) {
        self.sensitive = sensitive;
        self.keep = keep;
        self.recording = match self.recording {
            _ if !enabled || self.path.is_none() => Recording::Off,
            Recording::Off => Recording::On,
            other => other,
        };
    }

    /// Whether private mode is on.
    pub fn is_private(&self) -> bool {
        matches!(self.recording, Recording::Private { .. })
    }

    /// Switch private mode (only for this kura). Returns whether it is on
    /// now, or `None` when the log is off anyway.
    pub fn toggle_private(&mut self) -> Option<bool> {
        self.recording = match self.recording {
            Recording::On => Recording::Private { auto: false },
            Recording::Private { .. } => Recording::On,
            Recording::Off => return None,
        };
        Some(self.is_private())
    }

    /// A new group ID.
    fn next_group(&mut self) -> String {
        self.groups += 1;
        format!("{}-{}", self.instance.id(), self.groups)
    }

    /// The lines to write for `changes` at `time` (private places taken
    /// out), numbering them, and their group. A group is given only when
    /// there is a line: its numbers never tell that something private
    /// happened.
    fn lines(
        &mut self,
        time: &str,
        undoes: Option<&str>,
        changes: &[Change],
    ) -> (String, Option<String>) {
        let side = |p: &Option<Location>| {
            p.as_ref()
                .map(|p| (place_text(p), self.sensitive.is_private(p)))
        };
        let shown: Vec<(&Change, Option<String>, Option<String>)> = changes
            .iter()
            .filter_map(|c| redact(side(&c.from), side(&c.to)).map(|(f, t)| (c, f, t)))
            .collect();
        if shown.is_empty() {
            return (String::new(), None);
        }
        let group = self.next_group();
        let mut out = String::new();
        for (c, from, to) in shown {
            self.seq += 1;
            let result = match (c.ok, undoes.is_some()) {
                (false, _) => "failed",
                (true, true) => "undone",
                (true, false) => "ok",
            };
            let entry = Entry {
                time: time.to_string(),
                seq: self.seq,
                op: c.op.clone(),
                from,
                to,
                result: result.into(),
                group: group.clone(),
                undoes: undoes.map(str::to_string),
                by: self.by.to_string(),
                instance: self.instance.clone(),
            };
            if let Ok(line) = serde_json::to_string(&entry) {
                out.push_str(&line);
                out.push('\n');
            }
        }
        (out, Some(group))
    }

    /// Write `changes` (taking back the group `undoes`). Returns whether
    /// the kura is recording (nothing is written otherwise) and the group
    /// of the lines written, if any. A failure is kept in
    /// [`Journal::error`].
    pub fn write(&mut self, undoes: Option<&str>, changes: &[Change]) -> (bool, Option<String>) {
        if self.recording != Recording::On {
            return (false, None);
        }
        let Some(path) = self.path.clone() else {
            return (false, None);
        };
        let now = now_ms();
        let (lines, group) = self.lines(&crate::guard::utc_timestamp_ms(now), undoes, changes);
        let trim = self
            .writes
            .is_multiple_of(TRIM_EVERY)
            .then_some((now, self.keep));
        if lines.is_empty() && trim.is_none() {
            return (true, group);
        }
        self.writes += 1;
        self.error = append(&path, &lines, trim)
            .err()
            .map(|e| crate::app::fs_error_message(&e, &path));
        (true, group)
    }
}

/// Parse `2026-11-30T12:34:56Z` or `2026-11-30T12:34:56.789Z` (UTC), or a
/// date `2026-11-30`, into milliseconds since the epoch.
pub fn parse_time(text: &str) -> Option<u64> {
    let t = text.trim();
    let (date, rest) = match t.split_once('T') {
        Some((d, r)) => (d, Some(r)),
        None => (t, None),
    };
    let mut d = date.split('-');
    let y: i64 = d.next()?.parse().ok()?;
    let m: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    if d.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    let mut ms = 0u64;
    if let Some(rest) = rest {
        let rest = rest.strip_suffix('Z')?;
        let (hms, frac) = match rest.split_once('.') {
            Some((a, b)) => (a, Some(b)),
            None => (rest, None),
        };
        let mut p = hms.split(':');
        let h: u64 = p.next()?.parse().ok()?;
        let mi: u64 = p.next()?.parse().ok()?;
        let s: u64 = p.next().unwrap_or("0").parse().ok()?;
        if p.next().is_some() || h > 23 || mi > 59 || s > 60 {
            return None;
        }
        ms = (h * 3600 + mi * 60 + s) * 1000;
        if let Some(f) = frac {
            if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let f3: String = f.chars().chain("000".chars()).take(3).collect();
            ms += f3.parse::<u64>().ok()?;
        }
    }
    // Howard Hinnant's days_from_civil.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days).ok().map(|d| d * 86_400_000 + ms)
}

/// `--since`: `30s`, `10m`, `2h`, `3d` before `now_ms`, or a time
/// [`parse_time`] reads.
pub fn parse_since(text: &str, now_ms: u64) -> Result<u64, String> {
    let t = text.trim();
    let unit = |c: char| match c {
        's' => Some(1_000u64),
        'm' => Some(60_000),
        'h' => Some(3_600_000),
        'd' => Some(86_400_000),
        _ => None,
    };
    if let Some(last) = t.chars().last() {
        if let (Some(per), Ok(n)) = (unit(last), t[..t.len() - 1].parse::<u64>()) {
            return Ok(now_ms.saturating_sub(n.saturating_mul(per)));
        }
    }
    parse_time(t)
        .ok_or_else(|| format!("not a time: {t} (use e.g. 10m, 2h, 3d or 2026-11-30T12:00:00Z)"))
}

/// A folder lines are asked about: the texts paths under it start with
/// (its real path, and as written).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Under(Vec<String>);

impl Under {
    /// `dir` (local, absolute) or `host:/path`.
    pub fn new(dir: &Location) -> Under {
        let mut texts = vec![place_text(dir)];
        if let Location::Local(p) = dir {
            let given = p.display().to_string();
            if !texts.contains(&given) {
                texts.push(given);
            }
        }
        Under(texts)
    }

    /// Whether `path` (as written in the log) lies in the folder.
    pub fn contains(&self, path: &str) -> bool {
        self.0.iter().any(|dir| {
            let base = dir.trim_end_matches('/');
            path == dir || path.strip_prefix(base).is_some_and(|r| r.starts_with('/'))
        })
    }
}

/// The entries of the log text `text` from `since` (ms) on whose `from`
/// or `to` lies under one of `under` (all when empty), oldest first
/// (by time, then by the line number within each kura).
pub fn select(text: &str, since: Option<u64>, under: &[Under]) -> Vec<Entry> {
    let mut entries: Vec<Entry> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<Entry>(l).ok())
        .filter(|e| match since {
            Some(s) => parse_time(&e.time).is_some_and(|t| t >= s),
            None => true,
        })
        .filter(|e| {
            under.is_empty()
                || [&e.from, &e.to]
                    .into_iter()
                    .flatten()
                    .any(|p| under.iter().any(|u| u.contains(p)))
        })
        .collect();
    entries
        .sort_by(|a, b| (&a.time, a.instance.id(), a.seq).cmp(&(&b.time, b.instance.id(), b.seq)));
    entries
}

/// Read the log at `log` and [`select`] from it: what `kura log` and the
/// tools for AI (`human_changes`, #28) return. A missing log has no
/// entries.
pub fn read(log: &Path, since: Option<u64>, under: &[Under]) -> io::Result<Vec<Entry>> {
    let text = match std::fs::read_to_string(log) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    Ok(select(&text, since, under))
}

/// `path` relative to the first of `under`'s folders it lies under.
fn short<'a>(path: &'a str, under: &[Under]) -> &'a str {
    under
        .iter()
        .flat_map(|u| u.0.iter())
        .find_map(|dir| {
            let base = dir.trim_end_matches('/');
            path.strip_prefix(base)
                .and_then(|r| r.strip_prefix('/'))
                .filter(|r| !r.is_empty())
        })
        .unwrap_or(path)
}

/// How far local time is ahead of UTC (seconds) at `utc_ms`, from the
/// system's time zone (`TZ`, `/etc/localtime`); 0 where it is not known.
pub fn local_offset(utc_ms: u64) -> i64 {
    #[cfg(unix)]
    {
        let t = libc::time_t::try_from(utc_ms / 1000).unwrap_or(libc::time_t::MAX);
        // SAFETY: localtime_r writes only into `tm`, which we own.
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        // SAFETY: `t` and `tm` are locals that outlive the call; the reentrant
        // `localtime_r` reads `t`, writes only into `tm` and keeps neither pointer.
        if unsafe { libc::localtime_r(&raw const t, &raw mut tm) }.is_null() {
            return 0;
        }
        tm.tm_gmtoff
    }
    #[cfg(not(unix))]
    {
        let _ = utc_ms;
        0
    }
}

/// The log's UTC `time` in local time (`offset`: seconds ahead of UTC
/// at a moment): `2026-11-30 21:34:56.789`. As written if it cannot be
/// read.
pub fn local_time(time: &str, offset: &dyn Fn(u64) -> i64) -> String {
    let Some(ms) = parse_time(time) else {
        return time.to_string();
    };
    let local = ms.saturating_add_signed(offset(ms).saturating_mul(1000));
    crate::guard::utc_timestamp_ms(local)
        .trim_end_matches('Z')
        .replacen('T', " ", 1)
}

/// One entry for people: `time  op  from -> to  [result] (where)`, the
/// time in local time ([`local_time`]).
pub fn format_entry(e: &Entry, under: &[Under], offset: &dyn Fn(u64) -> i64) -> String {
    let side = |p: &Option<String>| p.as_deref().map(|p| short(p, under).to_string());
    let what = match (side(&e.from), side(&e.to)) {
        (Some(f), Some(t)) => format!("{f} -> {t}"),
        (Some(f), None) => format!("{f} -> (gone)"),
        (None, Some(t)) => format!("(new) {t}"),
        (None, None) => String::new(),
    };
    let result = if e.result == "ok" {
        String::new()
    } else {
        format!(" [{}]", e.result)
    };
    let by = if e.by == "user" {
        String::new()
    } else {
        format!(" by {}", e.by)
    };
    format!(
        "{}  {:<11} {what}{result}  ({}{by})",
        local_time(&e.time, offset),
        e.op,
        e.instance.label()
    )
}

/// One entry for the list in kura: the local time of day (with the date
/// when it is not today), the operation and the paths (relative to
/// `under`).
pub fn format_row(e: &Entry, under: &[Under], today: &str, offset: &dyn Fn(u64) -> i64) -> String {
    let full = format_entry(e, under, offset);
    let time = local_time(&e.time, offset);
    // `2026-11-30 21:34:56.789  ...` → `21:34:56  ...` today.
    match (time.get(..10), time.get(11..19), full.get(time.len()..)) {
        (Some(day), Some(hms), Some(rest)) if day == today => format!("{hms}{rest}"),
        (Some(day), Some(hms), Some(rest)) => format!("{day} {hms}{rest}"),
        _ => full,
    }
}

/// Today's date in local time, `2026-11-30`, as [`format_row`] takes it.
pub fn local_today(offset: &dyn Fn(u64) -> i64) -> String {
    let now = crate::guard::utc_timestamp_ms(now_ms());
    local_time(&now, offset).chars().take(10).collect()
}

/// `kura log`: the text to print and the exit status.
pub fn run_cli(
    since: Option<&str>,
    under: Option<&str>,
    json: bool,
    cwd: &Path,
    log: Option<&Path>,
) -> (String, i32) {
    let Some(log) = log else {
        return ("kura: no place for the log (set HOME)\n".into(), 1);
    };
    let since = match since.map(|s| parse_since(s, now_ms())).transpose() {
        Ok(s) => s,
        Err(e) => return (format!("kura: --since: {e}\n"), 2),
    };
    let under: Vec<Under> = match under {
        None => Vec::new(),
        Some(dir) => vec![Under::new(&under_place(dir, cwd))],
    };
    let entries = match read(log, since, &under) {
        Ok(e) => e,
        Err(e) => return (format!("kura: {}: {e}\n", log.display()), 1),
    };
    let mut out = String::new();
    for e in &entries {
        let line = if json {
            serde_json::to_string(e).unwrap_or_default()
        } else {
            format_entry(e, &under, &local_offset)
        };
        out.push_str(&line);
        out.push('\n');
    }
    (out, 0)
}

/// `--under DIR`: `host:/path`, or a local folder (relative to `cwd`).
pub fn under_place(dir: &str, cwd: &Path) -> Location {
    let colon = dir.find(':');
    let slash = dir.find('/').unwrap_or(dir.len());
    if let Some(c) = colon.filter(|&c| c > 0 && c < slash) {
        return Location::Remote {
            host: dir[..c].to_string(),
            path: PathBuf::from(&dir[c + 1..]),
        };
    }
    let p = Path::new(dir);
    Location::Local(if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    })
}

impl crate::app::App {
    /// Remember what an operation did: for undo ([`crate::undo`]) and in
    /// the log. `extra` is what undo does not know of (deleting for good,
    /// what failed). The only place operations are logged from.
    pub fn record_done(
        &mut self,
        op: Op,
        what: String,
        actions: Vec<Action>,
        hosts: Hosts,
        extra: Vec<Change>,
    ) {
        let mut changes = changes_of(op, &actions, &hosts);
        changes.extend(extra);
        let (logged, group) = if changes.is_empty() {
            (false, None)
        } else {
            self.journal.write(None, &changes)
        };
        let tag = Tag {
            group,
            hosts,
            logged,
        };
        self.undo.push_tagged(what, actions, Some(tag));
    }

    /// Take back the newest record (`y` to the undo question) and log what
    /// that did, when the record itself was logged. Returns the status
    /// line: `(success, text)`.
    pub fn undo_last(&mut self) -> Option<(bool, String)> {
        let (record, tag) = self.undo.pop_tagged()?;
        let (said, each) = record.undo_each(&*self.bin);
        // What it put back may be deep in a folder added up (`I`).
        self.background.sizes.clear();
        // An operation of which nothing was written (private mode, or
        // only private places) is not written when taken back either.
        if let Some(tag) = tag.filter(|t| t.logged) {
            if let Some(group) = &tag.group {
                let changes = undo_changes(&record.actions, &each, &tag.hosts);
                self.journal.write(Some(group), &changes);
            }
        }
        Some(said)
    }
}

impl crate::app::App {
    /// The folders the list of what the user did shows (the start folder).
    fn my_change_roots(&self) -> Vec<Under> {
        vec![Under::new(&Location::Local(self.launch_dir.clone()))]
    }

    /// Read the log again, newest first. `None` (after reporting why) if
    /// it cannot be read.
    fn read_my_changes(&mut self) -> Option<Vec<Entry>> {
        let Some(log) = self.journal.path.clone() else {
            self.notify_error(crate::i18n::Tr::new(
                "kura has no place for its log (set HOME)",
                "kura のログの置き場所がない (HOME を設定する)",
            ));
            return None;
        };
        match read(&log, None, &self.my_change_roots()) {
            Ok(mut items) => {
                items.reverse();
                Some(items)
            }
            Err(e) => {
                self.notify_error(crate::app::fs_error_message(&e, &log));
                None
            }
        }
    }

    /// `Tab` in the agent changes list: list what the user did under the
    /// start folder (what AI reads with `kura log`).
    pub fn open_my_changes(&mut self) {
        let Some(items) = self.read_my_changes() else {
            return;
        };
        self.mode = crate::mode::Mode::MyChanges { items, selected: 0 };
        self.say_recording();
    }

    /// `R` in the list.
    pub fn reload_my_changes(&mut self) {
        let Some(new_items) = self.read_my_changes() else {
            return;
        };
        if let crate::mode::Mode::MyChanges { items, selected } = &mut self.mode {
            *selected = (*selected).min(new_items.len().saturating_sub(1));
            *items = new_items;
        }
    }

    /// Say in the status line whether this kura logs what the user does.
    fn say_recording(&mut self) {
        use crate::i18n::Tr;
        let text = match self.journal.recording {
            Recording::On => match &self.journal.error {
                Some(e) => {
                    let e = e.clone();
                    self.notify_error(crate::i18n::tt!(
                        "The log could not be written: {e}",
                        "記録を書けなかった: {e}"
                    ));
                    return;
                }
                None => Tr::new(
                    "What you do is logged for AI (p: private mode)",
                    "操作は AI 向けに記録している (p: プライベートモード)",
                ),
            },
            Recording::Private { auto: true } => Tr::new(
                "Private mode: kura was started in a private place; nothing is logged (p: log again)",
                "プライベートモード: 機密の場所で起動したので記録しない (p: 記録に戻す)",
            ),
            Recording::Private { auto: false } => Tr::new(
                "Private mode: nothing is logged (p: log again)",
                "プライベートモード: 記録しない (p: 記録に戻す)",
            ),
            Recording::Off => Tr::new(
                "Logging is off ([log] human_changes = false)",
                "記録は切ってある ([log] human_changes = false)",
            ),
        };
        self.notify_info(text);
    }

    /// `p` in the list: private mode on / off, for this kura only.
    pub fn toggle_private(&mut self) {
        let _ = self.journal.toggle_private();
        self.say_recording();
    }

    /// `Enter` in the list: show where the file went (or was).
    pub fn jump_to_my_change(&mut self) {
        let crate::mode::Mode::MyChanges { items, selected } = &self.mode else {
            return;
        };
        let Some(e) = items.get(*selected) else {
            return;
        };
        let local = |p: &Option<String>| {
            p.as_deref()
                .filter(|p| p.starts_with('/'))
                .map(PathBuf::from)
        };
        match local(&e.to).or_else(|| local(&e.from)) {
            Some(path) => self.jump_to_path(&path),
            None => self.notify_info(crate::i18n::Tr::new(
                "Not a place kura can show",
                "kura で表示できる場所ではない",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::App;
    use crate::command::Command;
    use crate::guard::{claude_files, Policy, Sources};
    use crate::mode::Mode;
    use crate::undo::tests::FakeBin;
    use ratatui_image::picker::Picker;
    use std::fs;
    use std::sync::Arc;

    /// A temporary HOME (its real path) with a project in it, and the log
    /// in a temporary XDG_STATE_HOME under it.
    struct World {
        _tmp: tempfile::TempDir,
        home: PathBuf,
        proj: PathBuf,
        log: PathBuf,
    }

    fn world() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let home = crate::guard::real_path(tmp.path()).unwrap();
        let proj = home.join("proj");
        fs::create_dir_all(&proj).unwrap();
        let state = home.join("state");
        let log = log_path(Some(state.as_os_str()), Some(home.as_os_str())).unwrap();
        World {
            _tmp: tmp,
            home,
            proj,
            log,
        }
    }

    fn sensitive_in(w: &World, launch: &Path, deny: &[&str], private: &[&str]) -> Sensitive {
        let src = Sources {
            launch_dir: launch.to_path_buf(),
            home: Some(w.home.clone()),
            deny: deny.iter().map(std::string::ToString::to_string).collect(),
            claude_settings: true,
            claude_files: claude_files(Some(&w.home), launch),
            ..Sources::default()
        };
        let policy = Policy::build(&src).0;
        let private: Vec<String> = private
            .iter()
            .map(std::string::ToString::to_string)
            .collect();
        Sensitive::new(&policy, &private, Some(&w.home), true)
    }

    #[test]
    fn the_instance_names_only_the_terminal_kura_is_in() {
        let vars = |program: Option<&str>, herdr_env: &str| crate::ade::AdeVars {
            term_program: program.map(String::from),
            herdr_env: Some(herdr_env.into()),
            herdr_pane_id: Some("p3".into()),
            herdr_workspace_id: Some("w1".into()),
            herdr_tab_id: Some("t2".into()),
            hc_terminal_id: Some("t5".into()),
            ..Default::default()
        };
        let new =
            |program, herdr_env| Instance::new(7, 1_000, String::new(), &vars(program, herdr_env));
        let herdr = new(None, "1");
        assert_eq!(herdr.label(), "herdr w1 t2 p3");
        assert_eq!(herdr.hc_terminal.as_deref(), Some("t5"));
        // Only `HERDR_ENV=1` is herdr, as everywhere else.
        let off = new(None, "0");
        assert_eq!(
            (off.herdr_workspace, off.herdr_tab, off.herdr_pane),
            (None, None, None)
        );
        // Orca and T3 Code hand these down from where they were started.
        for program in ["Orca", "t3code"] {
            let inside = new(Some(program), "1");
            assert_eq!(inside.herdr_workspace, None, "{program}");
            assert_eq!(inside.herdr_tab, None, "{program}");
            assert_eq!(inside.herdr_pane, None, "{program}");
            assert_eq!(inside.hc_terminal, None, "{program}");
            assert_eq!(inside.label(), "pid 7", "{program}");
        }
    }

    fn journal_in(w: &World, launch: &Path, private: &[&str], private_mode: bool) -> Journal {
        let instance = Instance::new(7, 1_000, String::new(), &crate::ade::AdeVars::default());
        Journal::start(
            Some(w.log.clone()),
            launch,
            true,
            private_mode,
            sensitive_in(w, launch, &[], private),
            instance,
            Keep::default(),
        )
    }

    fn app_in(w: &World, private: &[&str]) -> App {
        let mut app = App::with_dir(Picker::halfblocks(), w.proj.clone()).unwrap();
        app.bin = Arc::new(FakeBin::new(&w.home.join(".bin")));
        app.journal = journal_in(w, &w.proj, private, false);
        app
    }

    fn raw(log: &Path) -> String {
        String::from_utf8_lossy(&fs::read(log).unwrap_or_default()).into_owned()
    }

    fn entries(log: &Path) -> Vec<Entry> {
        read(log, None, &[]).unwrap()
    }

    fn local(p: &Path) -> Option<Location> {
        Some(Location::Local(p.to_path_buf()))
    }

    fn line(i: usize) -> String {
        line_at(now_ms(), i)
    }

    fn line_at(ms: u64, i: usize) -> String {
        let e = Entry {
            time: crate::guard::utc_timestamp_ms(ms),
            seq: i as u64,
            op: "move".into(),
            from: Some(format!("/p/a{i}")),
            to: Some(format!("/p/b{i}")),
            result: "ok".into(),
            group: format!("g{i}"),
            undoes: None,
            by: "user".into(),
            instance: Instance::default(),
        };
        serde_json::to_string(&e).unwrap() + "\n"
    }

    #[test]
    fn the_log_lives_in_the_state_folder() {
        let os = |s: &str| Some(std::ffi::OsString::from(s));
        assert_eq!(
            log_path(os("/s").as_deref(), os("/h").as_deref()),
            Some(PathBuf::from("/s/kura/human-changes.log"))
        );
        assert_eq!(
            log_path(os("").as_deref(), os("/h").as_deref()),
            Some(PathBuf::from("/h/.local/state/kura/human-changes.log"))
        );
        assert!(env_says_off(Some("off")));
        assert!(env_says_off(Some("FALSE")));
        assert!(!env_says_off(Some("on")));
        assert!(!env_says_off(None));
    }

    #[test]
    fn the_private_side_is_never_written() {
        let s = |t: &str, p: bool| Some((t.to_string(), p));
        // Both public.
        assert_eq!(
            redact(s("/a", false), s("/b", false)),
            Some((Some("/a".into()), Some("/b".into())))
        );
        // Inside private places only: nothing.
        assert_eq!(redact(s("/h/a", true), s("/h/b", true)), None);
        // Out of a private place: only where it went.
        assert_eq!(
            redact(s("/h/a", true), s("/p/a", false)),
            Some((Some(PRIVATE.into()), Some("/p/a".into())))
        );
        // Into one: only where it came from.
        assert_eq!(
            redact(s("/p/b", false), s("/h/b", true)),
            Some((Some("/p/b".into()), Some(PRIVATE.into())))
        );
        // Removing or making a private entry: nothing.
        assert_eq!(redact(s("/h/a", true), None), None);
        assert_eq!(redact(None, s("/h/a", true)), None);
        assert_eq!(
            redact(s("/p/a", false), None),
            Some((Some("/p/a".into()), None))
        );
    }

    #[test]
    fn times_parse_and_sort_as_text() {
        assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_time("1970-01-01T00:00:01.5Z"), Some(1_500));
        assert_eq!(parse_time("1970-01-02"), Some(86_400_000));
        let ms = 1_764_506_096_789;
        let text = crate::guard::utc_timestamp_ms(ms);
        assert_eq!(text, "2025-11-30T12:34:56.789Z");
        assert_eq!(parse_time(&text), Some(ms));
        assert_eq!(parse_time("2025-13-01"), None);
        assert_eq!(parse_time("yesterday"), None);
        assert!(crate::guard::utc_timestamp_ms(5) < crate::guard::utc_timestamp_ms(1_000));
        assert_eq!(parse_since("10m", 3_600_000), Ok(3_000_000));
        assert_eq!(parse_since("2d", 0), Ok(0));
        assert_eq!(parse_since("1970-01-01T00:01:00Z", 0), Ok(60_000));
        assert!(parse_since("10x", 0).is_err());
    }

    #[test]
    fn people_read_local_time_and_the_file_keeps_utc() {
        let jst = |_: u64| 9 * 3600;
        assert_eq!(
            local_time("2026-11-30T20:34:56.789Z", &jst),
            "2026-12-01 05:34:56.789"
        );
        assert_eq!(local_time("odd", &jst), "odd");
        let mut e: Entry = serde_json::from_str(&line_at(0, 1)).unwrap();
        e.time = "2026-11-30T20:34:56.789Z".into();
        let row = format_row(&e, &[], "2026-12-01", &jst);
        assert!(row.starts_with("05:34:56  move"), "{row}");
        let row = format_row(&e, &[], "2026-12-02", &jst);
        assert!(row.starts_with("2026-12-01 05:34:56  move"), "{row}");
        assert!(format_entry(&e, &[], &jst).starts_with("2026-12-01 05:34:56.789  move"));
        // `--json` keeps the time as written (UTC).
        let w = world();
        append(&w.log, &(serde_json::to_string(&e).unwrap() + "\n"), None).unwrap();
        let (out, _) = run_cli(None, None, true, &w.proj, Some(&w.log));
        assert!(
            out.contains("\"time\":\"2026-11-30T20:34:56.789Z\""),
            "{out}"
        );
    }

    #[test]
    fn a_group_is_numbered_only_when_something_is_written() {
        let w = world();
        let secret = w.home.join(".aws");
        fs::create_dir_all(&secret).unwrap();
        let mut j = journal_in(&w, &w.proj, &[], false);
        let public = |n: &str| {
            Change::new(
                "move",
                local(&w.proj.join(n)),
                local(&w.proj.join(format!("{n}2"))),
                true,
            )
        };
        let hidden = Change::new(
            "move",
            local(&secret.join("a")),
            local(&secret.join("b")),
            true,
        );
        let (on, g1) = j.write(None, &[public("x")]);
        assert!(on);
        // Only private places: recording, but no group and no line.
        assert_eq!(j.write(None, std::slice::from_ref(&hidden)), (true, None));
        let (_, g2) = j.write(None, &[hidden, public("y")]);
        let id = j.instance.id();
        assert_eq!(g1, Some(format!("{id}-1")));
        assert_eq!(g2, Some(format!("{id}-2")));
        let got = entries(&w.log);
        assert_eq!(got.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(got[1].group, format!("{id}-2"));
    }

    #[test]
    fn trimming_keeps_the_newest_lines_of_the_last_days() {
        let day = 86_400_000;
        let at = line_at;
        let now = 30 * day;
        let text = [
            at(now - 10 * day, 0),
            "cut sh\n".into(),
            at(now - day, 1),
            at(now - 1, 2),
            at(now, 3),
        ]
        .concat();
        let kept = trim_text(&text, now, Keep { days: 7, lines: 2 });
        let kept: Vec<Entry> = select(&kept, None, &[]);
        let seqs: Vec<u64> = kept.iter().map(|e| e.seq).collect();
        assert_eq!(seqs, [2, 3]);
        let kept = trim_text(
            &text,
            now,
            Keep {
                days: 7,
                lines: 100,
            },
        );
        assert_eq!(select(&kept, None, &[]).len(), 3);
    }

    #[test]
    fn under_keeps_only_the_lines_of_that_folder() {
        let w = world();
        let other = w.home.join("other");
        fs::create_dir_all(&other).unwrap();
        let mut j = journal_in(&w, &w.proj, &[], false);
        j.write(
            None,
            &[
                Change::new(
                    "move",
                    local(&w.proj.join("a")),
                    local(&w.proj.join("b")),
                    true,
                ),
                Change::new(
                    "move",
                    local(&other.join("x")),
                    local(&other.join("y")),
                    true,
                ),
                // Out of the project: still about it.
                Change::new(
                    "move",
                    local(&w.proj.join("c")),
                    local(&other.join("c")),
                    true,
                ),
            ],
        );
        let under = [Under::new(&Location::Local(w.proj.clone()))];
        let got = read(&w.log, None, &under).unwrap();
        assert_eq!(got.len(), 2);
        assert!(got.iter().all(|e| !raw_has(e, "/other/x")));
        // `projX` is not under `proj`.
        assert!(!Under::new(&Location::Local("/p".into())).contains("/pX/a"));
        assert!(Under::new(&Location::Local("/".into())).contains("/a"));
        let remote = Under::new(&Location::Remote {
            host: "web".into(),
            path: "/srv".into(),
        });
        assert!(remote.contains("web:/srv/a"));
        assert!(!remote.contains("/srv/a"));
        // `kura log --under` with a relative folder, and as JSON.
        let (out, status) = run_cli(None, Some("."), true, &w.proj, Some(&w.log));
        assert_eq!(status, 0);
        assert_eq!(out.lines().count(), 2);
        let (out, _) = run_cli(Some("1h"), Some("../other"), false, &w.proj, Some(&w.log));
        assert_eq!(out.lines().count(), 2, "{out}");
        assert!(out.contains("x -> y"), "{out}");
        let (_, status) = run_cli(Some("soon"), None, false, &w.proj, Some(&w.log));
        assert_eq!(status, 2);
    }

    fn raw_has(e: &Entry, s: &str) -> bool {
        serde_json::to_string(e).unwrap().contains(s)
    }

    #[test]
    fn many_writers_lose_no_line_and_mix_none() {
        let w = world();
        let (threads, each) = (8, 50);
        std::thread::scope(|s| {
            for t in 0..threads {
                let log = w.log.clone();
                s.spawn(move || {
                    for i in 0..each {
                        append(&log, &line(t * 1000 + i), None).unwrap();
                    }
                });
            }
        });
        let text = raw(&w.log);
        assert_eq!(text.lines().count(), threads * each);
        assert_eq!(entries(&w.log).len(), threads * each);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&w.log), 0o600);
            assert_eq!(mode(w.log.parent().unwrap()), 0o700);
        }
    }

    #[test]
    fn writing_while_another_kura_trims_loses_nothing() {
        let w = world();
        let (threads, each) = (4, 40);
        let keep = Keep {
            days: 7,
            lines: 100_000,
        };
        let renames = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for t in 0..threads {
                let log = w.log.clone();
                s.spawn(move || {
                    for i in 0..each {
                        append(&log, &line(t * 1000 + i), None).unwrap();
                    }
                });
            }
            // Another kura: a broken line, then a trim that drops it, so
            // that every trim writes a new file and renames it.
            let log = w.log.clone();
            let renames = &renames;
            s.spawn(move || {
                for _ in 0..60 {
                    append(&log, "broken\n", Some((now_ms(), keep))).unwrap();
                    renames.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            });
        });
        let text = raw(&w.log);
        assert!(!text.contains("broken"));
        assert_eq!(text.lines().count(), threads * each, "{text}");
        assert_eq!(renames.into_inner(), 60);
    }

    #[test]
    fn private_places_never_reach_the_file() {
        let w = world();
        let secret = w.home.join("Documents/人事");
        fs::create_dir_all(secret.join("old")).unwrap();
        fs::write(secret.join("給与.xlsx"), "x").unwrap();
        fs::write(w.proj.join("b.md"), "x").unwrap();
        let mut j = journal_in(&w, &w.proj, &["~/Documents/人事"], false);
        let ssh = w.home.join(".ssh");
        fs::create_dir_all(&ssh).unwrap();
        let changes = [
            // Inside only.
            Change::new(
                "move",
                local(&secret.join("給与.xlsx")),
                local(&secret.join("old/給与.xlsx")),
                true,
            ),
            Change::new("trash", local(&secret.join("評価.pdf")), None, true),
            Change::new("mkdir", None, local(&ssh.join("keys")), true),
            // Out of it, and into it.
            Change::new(
                "copy",
                local(&secret.join("old/給与.xlsx")),
                local(&w.proj.join("a.xlsx")),
                true,
            ),
            Change::new(
                "move",
                local(&w.proj.join("b.md")),
                local(&secret.join("b.md")),
                true,
            ),
        ];
        j.write(None, &changes);
        let text = raw(&w.log);
        for word in ["人事", "Documents", "給与", "評価", ".ssh", "keys", "old/"] {
            assert!(!text.contains(word), "{word} in {text}");
        }
        let got = entries(&w.log);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].from.as_deref(), Some(PRIVATE));
        assert!(got[0].to.as_deref().unwrap().ends_with("/proj/a.xlsx"));
        assert!(got[1].from.as_deref().unwrap().ends_with("/proj/b.md"));
        assert_eq!(got[1].to.as_deref(), Some(PRIVATE));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_into_a_private_place_is_judged_by_its_target() {
        let w = world();
        let secret = w.home.join("secret");
        fs::create_dir_all(&secret).unwrap();
        std::os::unix::fs::symlink(&secret, w.proj.join("the_link")).unwrap();
        let mut j = journal_in(&w, &w.proj, &["~/secret"], false);
        let via = w.proj.join("the_link");
        j.write(
            None,
            &[
                Change::new(
                    "rename",
                    local(&via.join("x_1")),
                    local(&via.join("y_1")),
                    true,
                ),
                Change::new(
                    "move",
                    local(&via.join("z_1")),
                    local(&w.proj.join("z_1")),
                    true,
                ),
            ],
        );
        // Names with `_`: the random part of a temporary folder's name is
        // alphanumeric, so it never holds them by chance.
        let text = raw(&w.log);
        assert!(!text.contains("x_1") && !text.contains("y_1") && !text.contains("secret"));
        assert!(!text.contains("the_link"), "{text}");
        let got = entries(&w.log);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].from.as_deref(), Some(PRIVATE));
    }

    #[test]
    fn a_project_claude_setting_covers_that_project() {
        let w = world();
        // Another project than the one kura was started in.
        let other = w.home.join("other");
        fs::create_dir_all(other.join(".claude")).unwrap();
        fs::write(
            other.join(".claude/settings.json"),
            r#"{"permissions":{"deny":["Read(./confidential/**)"]}}"#,
        )
        .unwrap();
        let s = sensitive_in(&w, &w.proj, &[], &[]);
        assert!(s.is_private_local(&other.join("confidential/plan.md")));
        assert!(!s.is_private_local(&other.join("public/plan.md")));
        // The rule is about that project only.
        assert!(!s.is_private_local(&w.proj.join("confidential/plan.md")));
        // A settings file that cannot be read keeps its project out.
        fs::write(other.join(".claude/settings.local.json"), "{").unwrap();
        let s = sensitive_in(&w, &w.proj, &[], &[]);
        assert!(s.is_private_local(&other.join("public/plan.md")));
        // Defaults, `[ai] deny`, and ssh hosts.
        assert!(s.is_private_local(&w.home.join(".aws/credentials")));
        let s = sensitive_in(&w, &w.proj, &["*.pem", "web:/etc/secret"], &["db:/var"]);
        assert!(s.is_private_local(&w.proj.join("k.pem")));
        assert!(s.is_private_remote("web", Path::new("/etc/secret/x")));
        assert!(!s.is_private_remote("web", Path::new("/etc/other")));
        assert!(s.is_private_remote("db", Path::new("/var/lib/../x")));
        assert!(!s.is_private_remote("db2", Path::new("/var/x")));
    }

    #[test]
    fn private_mode_writes_nothing_at_all() {
        let w = world();
        let change = [Change::new(
            "move",
            local(&w.proj.join("a")),
            local(&w.proj.join("b")),
            true,
        )];
        // `--private`.
        let mut j = journal_in(&w, &w.proj, &[], true);
        assert!(j.is_private());
        assert!(!j.write(None, &change).0);
        // Started in a private place.
        let secret = w.home.join(".gnupg");
        fs::create_dir_all(&secret).unwrap();
        let mut j = journal_in(&w, &secret, &[], false);
        assert_eq!(j.recording, Recording::Private { auto: true });
        assert!(!j.write(None, &change).0);
        assert!(!w.log.exists());
        assert!(!w.log.parent().unwrap().exists());
        // Logging again there still keeps the private side (and the start
        // folder) out.
        assert_eq!(j.toggle_private(), Some(false));
        let into = Change::new(
            "copy",
            local(&secret.join("pubring.kbx")),
            local(&w.proj.join("pubring.kbx")),
            true,
        );
        assert!(j.write(None, &[into]).0);
        let text = raw(&w.log);
        assert!(!text.contains(".gnupg"), "{text}");
        assert!(text.contains(PRIVATE));
        // Off in the config file: no private mode to switch.
        let mut off = journal_in(&w, &w.proj, &[], false);
        off.reconfigure(false, Sensitive::default(), Keep::default());
        assert_eq!(off.toggle_private(), None);
    }

    #[test]
    fn operations_and_their_undo_are_logged_in_groups() {
        let w = world();
        for name in ["a", "b"] {
            fs::write(w.proj.join(name), name).unwrap();
        }
        let mut app = app_in(&w, &[]);
        // `r`: a → z.
        let _ = app.apply(Command::RenameStart);
        let _ = app.apply(Command::DeleteChar);
        let _ = app.apply(Command::InsertChar('z'));
        let _ = app.apply(Command::RenameCommit);
        assert!(w.proj.join("z").exists());
        // `F`.
        let _ = app.apply(Command::MakeDirStart);
        let _ = app.apply(Command::InsertChar('d'));
        let _ = app.apply(Command::MakeDirCommit);
        // `u`: the folder goes.
        let _ = app.apply(Command::Undo);
        let _ = app.apply(Command::ConfirmUndo);
        assert!(!w.proj.join("d").exists());
        let got = entries(&w.log);
        let ops: Vec<(&str, &str)> = got
            .iter()
            .map(|e| (e.op.as_str(), e.result.as_str()))
            .collect();
        assert_eq!(ops, [("rename", "ok"), ("mkdir", "ok"), ("undo", "undone")]);
        let proj = w.proj.display().to_string();
        assert_eq!(got[0].from, Some(format!("{proj}/a")));
        assert_eq!(got[0].to, Some(format!("{proj}/z")));
        assert_eq!(got[1].from, None);
        assert_eq!(got[2].undoes.as_deref(), Some(got[1].group.as_str()));
        assert_eq!(got[2].from, Some(format!("{proj}/d")));
        assert_ne!(got[0].group, got[1].group);
        assert_eq!(got.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(got[0].by, "user");
        assert_eq!(got[0].instance.pid, 7);
        // Nothing of what the status line said.
        assert!(!raw(&w.log).contains("Renamed"));
    }

    #[test]
    fn copies_name_their_source_and_ssh_hosts_are_written_as_host_path() {
        let w = world();
        let other = w.home.join("other");
        fs::create_dir_all(&other).unwrap();
        fs::write(w.proj.join("a"), "a").unwrap();
        let mut app = app_in(&w, &[]);
        app.right = crate::app::Pane::new(other.clone()).unwrap();
        // `c` from the left pane to the right one.
        let _ = app.apply(Command::CopyToOther);
        assert!(other.join("a").exists());
        // A rename on an ssh host, in the left pane.
        let mem = crate::vfs::mem::MemFs::with(&["/r"], &[("/r/x", "x")]);
        app.left = crate::app::Pane::with_fs(
            mem,
            Location::Remote {
                host: "web".into(),
                path: "/r".into(),
            },
        )
        .unwrap();
        let _ = app.apply(Command::RenameStart);
        let _ = app.apply(Command::InsertChar('y'));
        let _ = app.apply(Command::RenameCommit);
        let got = entries(&w.log);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].op, "copy");
        assert_eq!(got[0].from, Some(format!("{}/a", w.proj.display())));
        assert_eq!(got[0].to, Some(format!("{}/a", other.display())));
        assert_eq!(got[1].op, "rename");
        assert_eq!(got[1].from.as_deref(), Some("web:/r/x"));
        assert_eq!(got[1].to.as_deref(), Some("web:/r/xy"));
    }

    #[test]
    fn a_deletion_on_a_host_stopped_midway_logs_what_happened_to_each_entry() {
        /// Stops at the `stop_at`-th report.
        struct StopAt(usize);
        impl crate::progress::Progress for StopAt {
            fn update(&mut self, _: &crate::progress::Status) -> bool {
                self.0 -= 1;
                self.0 > 0
            }
        }
        let w = world();
        let mut app = app_in(&w, &[]);
        let mem = crate::vfs::mem::MemFs::with(
            &["/r/d1", "/r/d2"],
            &[
                ("/r/d1/a", "a"),
                ("/r/d2/b", "b"),
                ("/r/d2/c", "c"),
                ("/r/f", "f"),
            ],
        );
        app.left = crate::app::Pane::with_fs(
            Arc::<crate::vfs::mem::MemFs>::clone(&mem),
            Location::Remote {
                host: "web".into(),
                path: "/r".into(),
            },
        )
        .unwrap();
        // Count d1 (2), d2 (3), f (1); remove d1 (2) and one entry of d2.
        app.progress = Box::new(StopAt(6 + 3 + 1));
        for _ in 0..3 {
            let _ = app.apply(Command::ToggleMark);
            let _ = app.apply(Command::MoveDown(1));
        }
        let _ = app.apply(Command::Delete(
            crate::delete_confirm::DeleteKind::Permanent,
        ));
        let _ = app.apply(Command::ConfirmDelete);
        assert!(!mem.exists("/r/d1") && !mem.exists("/r/d2/b"));
        assert!(mem.exists("/r/d2/c") && mem.exists("/r/f"));
        let got: Vec<(String, Option<String>, String)> = entries(&w.log)
            .into_iter()
            .map(|e| (e.op, e.from, e.result))
            .collect();
        // d1 went whole; d2 only partly (not a success); f was not reached.
        assert_eq!(
            got,
            [
                ("delete".into(), Some("web:/r/d1".into()), "ok".into()),
                ("delete".into(), Some("web:/r/d2".into()), "failed".into()),
            ]
        );
    }

    #[test]
    fn a_bulk_rename_is_logged_without_its_temporary_names() {
        let w = world();
        for name in ["a", "b", "c"] {
            fs::write(w.proj.join(name), name).unwrap();
        }
        let fsys: Arc<dyn crate::vfs::Fs> = Arc::new(crate::vfs::LocalFs);
        // a ↔ b swap, c → d.
        let renames = [
            ("a".to_string(), "b".to_string()),
            ("b".to_string(), "a".to_string()),
            ("c".to_string(), "d".to_string()),
        ];
        let out = crate::bulk_rename::execute(&*fsys, &w.proj, &renames);
        assert_eq!(out.done.len(), 3);
        let actions: Vec<Action> = out
            .steps
            .iter()
            .map(|(f, t)| Action::moved(f, t, &fsys, &fsys, true))
            .collect();
        let shown = |cs: &[Change]| -> Vec<(String, String)> {
            let name = |p: &Option<Location>| {
                p.as_ref()
                    .and_then(|p| p.path().file_name())
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            };
            let mut v: Vec<_> = cs.iter().map(|c| (name(&c.from), name(&c.to))).collect();
            v.sort();
            v
        };
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        let done = changes_of(Op::BulkRename, &actions, &Hosts::default());
        assert_eq!(
            shown(&done),
            [pair("a", "b"), pair("b", "a"), pair("c", "d")]
        );
        let undone = undo_changes(&actions, &vec![true; actions.len()], &Hosts::default());
        assert_eq!(
            shown(&undone),
            [pair("a", "b"), pair("b", "a"), pair("d", "c")]
        );
        // A move back to where it was is no change.
        let a = local(Path::new("/p/a"));
        let t = local(Path::new("/p/.t"));
        let back = join_moves(vec![
            Change::new("m", a.clone(), t.clone(), true),
            Change::new("m", t, a, true),
        ]);
        assert!(back.is_empty());
    }

    #[test]
    fn what_private_mode_did_is_not_logged_when_undone_later() {
        let w = world();
        fs::write(w.proj.join("a"), "a").unwrap();
        let mut app = app_in(&w, &[]);
        let _ = app.apply(Command::ToggleAgentChanges);
        let _ = app.apply(Command::ToggleMyChanges);
        let _ = app.apply(Command::TogglePrivate);
        assert!(app.journal.is_private());
        let _ = app.apply(Command::Back);
        let _ = app.apply(Command::RenameStart);
        let _ = app.apply(Command::InsertChar('2'));
        let _ = app.apply(Command::RenameCommit);
        assert!(w.proj.join("a2").exists());
        let _ = app.apply(Command::ToggleAgentChanges);
        let _ = app.apply(Command::ToggleMyChanges);
        let _ = app.apply(Command::TogglePrivate);
        assert!(!app.journal.is_private());
        let _ = app.apply(Command::Back);
        let _ = app.apply(Command::Undo);
        let _ = app.apply(Command::ConfirmUndo);
        assert!(w.proj.join("a").exists());
        assert!(!raw(&w.log).contains("a2"));
    }

    #[test]
    fn the_list_shows_what_was_done_newest_first_and_jumps_there() {
        let w = world();
        fs::create_dir_all(w.proj.join("sub")).unwrap();
        fs::write(w.proj.join("sub/a"), "a").unwrap();
        let mut app = app_in(&w, &[]);
        let mut j = journal_in(&w, &w.proj, &[], false);
        let from = w.proj.join("a");
        j.write(
            None,
            &[Change::new(
                "move",
                local(&from),
                local(&w.proj.join("sub/a")),
                true,
            )],
        );
        j.write(
            None,
            &[Change::new(
                "trash",
                local(&w.proj.join("gone")),
                None,
                true,
            )],
        );
        // Agent changes → mine (Tab) → back.
        let _ = app.apply(Command::ToggleAgentChanges);
        assert!(matches!(app.mode, Mode::Changes { .. }));
        let _ = app.apply(Command::ToggleMyChanges);
        let Mode::MyChanges { items, selected } = &app.mode else {
            panic!("not the list")
        };
        assert_eq!((items.len(), *selected), (2, 0));
        assert_eq!(items[0].op, "trash");
        let _ = app.apply(Command::MoveDown(1));
        let _ = app.apply(Command::Open);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(app.current_pane().current_dir(), w.proj.join("sub"));
        let _ = app.apply(Command::ToggleAgentChanges);
        let _ = app.apply(Command::ToggleMyChanges);
        let _ = app.apply(Command::ToggleMyChanges);
        assert!(matches!(app.mode, Mode::Changes { .. }));
        let _ = app.apply(Command::ToggleMyChanges);
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
    }
}
