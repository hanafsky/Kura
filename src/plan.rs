//! Plans from an AI (`kura msg plan`): file operations an agent proposes,
//! which the user checks in kura and carries out (or not).
//!
//! A plan is JSON:
//!
//! ```json
//! {"version": 1, "title": "Sort the photos by month",
//!  "steps": [{"op": "mkdir", "path": "photos/2024-05"},
//!            {"op": "move", "from": "photos/a.jpg", "to": "photos/2024-05/"},
//!            {"op": "rename", "path": "notes.txt", "to_name": "notes.md"},
//!            {"op": "copy", "from": "a.txt", "to": "backup/a.txt"},
//!            {"op": "trash", "path": "tmp.log"}]}
//! ```
//!
//! `to` is the new path of the entry; ending in `/` it is the folder it
//! goes into (keeping its name). Paths are absolute or relative to the
//! folder kura was started in, without `..`. Deleting for good is not an
//! operation of a plan; ssh hosts are not either.
//!
//! The steps are checked by the AI guard ([`crate::guard`], as
//! [`crate::guard::Origin::Agent`]) when the plan comes, and again right
//! before each one runs. A refused step cannot be chosen. A step whose
//! source is missing, whose destination is taken (it would be replaced:
//! the old entry goes to the Trash first) or whose folder is missing is
//! shown with a warning and left out unless the user takes it. What exists
//! is worked out with the earlier chosen steps in mind ([`World`]).
//!
//! The approval screen ([`Review`], `Mode::Plan`) lists the steps; the
//! other half of the screen shows what the folder of the step under the
//! cursor will hold afterwards ([`after_listing`]). `y` runs the chosen
//! steps one by one (one per turn of the event loop, so the progress is
//! drawn), `n` rejects the plan. The sender, if it waits, gets the result
//! of every step. What ran can be undone with `u` as one operation.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::app::{fs_error_message, App};
use crate::guard::{Policy, Refusal};
use crate::i18n::{tf, tt, Text, Tr};
use crate::ipc::{Failure, Outcome, Responder};
use crate::mode::Mode;
use crate::undo::Action;
use crate::vfs::{Fs, LocalFs};

/// The most steps a plan may have.
pub const MAX_STEPS: usize = 1000;

/// The largest plan `kura msg plan` sends (it must fit in one request
/// line).
pub const MAX_PLAN_BYTES: usize = 900 * 1024;

/// The longest title shown (in characters).
const MAX_TITLE: usize = 200;

/// Operation names that would delete for good: refused with a hint.
const DELETING: &[&str] = &[
    "delete",
    "remove",
    "rm",
    "unlink",
    "delete_permanent",
    "rmdir",
];

/// What a step does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Move,
    Copy,
    Rename,
    Mkdir,
    Trash,
}

impl Op {
    pub fn name(self) -> &'static str {
        match self {
            Op::Move => "move",
            Op::Copy => "copy",
            Op::Rename => "rename",
            Op::Mkdir => "mkdir",
            Op::Trash => "trash",
        }
    }
}

/// One step, its paths resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub op: Op,
    /// The entry it acts on (none for `mkdir`).
    pub src: Option<PathBuf>,
    /// Where an entry appears (none for `trash`).
    pub dst: Option<PathBuf>,
}

/// A plan as received.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub title: String,
    pub steps: Vec<Step>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPlan {
    version: u64,
    #[serde(default)]
    title: Option<String>,
    steps: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum RawStep {
    Move { from: String, to: String },
    Copy { from: String, to: String },
    Rename { path: String, to_name: String },
    Mkdir { path: String },
    Trash { path: String },
}

/// Text from an AI made safe for the screen: control characters (which
/// could move the cursor or change colours) and writing-direction
/// characters become `?` ([`crate::archive::shown`]).
pub fn clean(text: &str) -> String {
    crate::archive::shown(text)
}

/// A path of a plan: absolute, or relative to `base`; no `..`.
fn plan_path(text: &str, base: &Path) -> Result<PathBuf, String> {
    if text.is_empty() {
        return Err("empty path".into());
    }
    if text.contains('\0') {
        return Err("path with a NUL character".into());
    }
    let given = Path::new(text);
    let mut path = if given.is_absolute() {
        PathBuf::from("/")
    } else {
        base.to_path_buf()
    };
    for c in given.components() {
        match c {
            Component::Normal(n) => path.push(n),
            Component::CurDir | Component::RootDir => {}
            Component::ParentDir => return Err(format!("`..` is not allowed: {}", clean(text))),
            Component::Prefix(_) => return Err(format!("bad path: {}", clean(text))),
        }
    }
    if path.parent().is_none() {
        return Err("the root folder cannot be used".into());
    }
    Ok(path)
}

/// `to` of a move or copy: the new path, or with a trailing `/` the folder
/// the entry goes into.
fn plan_dest(to: &str, src: &Path, base: &Path) -> Result<PathBuf, String> {
    let path = plan_path(to, base)?;
    if to.ends_with('/') {
        let name = src.file_name().ok_or("no name to keep")?;
        return Ok(path.join(name));
    }
    Ok(path)
}

/// Parse a plan; relative paths are taken from `base` (the folder kura
/// was started in). The error names the step (`step 3: ...`).
pub fn parse(value: Value, base: &Path) -> Result<Plan, String> {
    let raw: RawPlan = serde_json::from_value(value).map_err(|e| format!("invalid plan: {e}"))?;
    if raw.version != 1 {
        return Err(format!("unknown plan version {} (only 1)", raw.version));
    }
    if raw.steps.is_empty() {
        return Err("the plan has no steps".into());
    }
    if raw.steps.len() > MAX_STEPS {
        return Err(format!("too many steps (at most {MAX_STEPS})"));
    }
    let mut steps = Vec::with_capacity(raw.steps.len());
    for (i, v) in raw.steps.into_iter().enumerate() {
        let at = |e: String| format!("step {}: {e}", i + 1);
        if let Some(op) = v.get("op").and_then(Value::as_str) {
            if DELETING.contains(&op) {
                return Err(at(
                    "deleting for good is not allowed in a plan; use \"trash\"".into(),
                ));
            }
        }
        let raw: RawStep = serde_json::from_value(v).map_err(|e| at(e.to_string()))?;
        let step = match raw {
            RawStep::Move { from, to } => {
                let src = plan_path(&from, base).map_err(at)?;
                let dst = plan_dest(&to, &src, base).map_err(at)?;
                Step {
                    op: Op::Move,
                    src: Some(src),
                    dst: Some(dst),
                }
            }
            RawStep::Copy { from, to } => {
                let src = plan_path(&from, base).map_err(at)?;
                let dst = plan_dest(&to, &src, base).map_err(at)?;
                Step {
                    op: Op::Copy,
                    src: Some(src),
                    dst: Some(dst),
                }
            }
            RawStep::Rename { path, to_name } => {
                if to_name.is_empty()
                    || to_name == "."
                    || to_name == ".."
                    || to_name.contains('/')
                    || to_name.contains('\0')
                {
                    return Err(at(format!("bad to_name: {}", clean(&to_name))));
                }
                let src = plan_path(&path, base).map_err(at)?;
                let dst = src.with_file_name(&to_name);
                Step {
                    op: Op::Rename,
                    src: Some(src),
                    dst: Some(dst),
                }
            }
            RawStep::Mkdir { path } => Step {
                op: Op::Mkdir,
                src: None,
                dst: Some(plan_path(&path, base).map_err(at)?),
            },
            RawStep::Trash { path } => Step {
                op: Op::Trash,
                src: Some(plan_path(&path, base).map_err(at)?),
                dst: None,
            },
        };
        steps.push(step);
    }
    let title = clean(raw.title.as_deref().unwrap_or("").trim());
    let title = title.chars().take(MAX_TITLE).collect();
    Ok(Plan { title, steps })
}

/// Check a step with the AI guard: its source (and everything in it) and
/// its destination.
pub fn guard_check(policy: &Policy, step: &Step) -> Result<(), Refusal> {
    if let Some(src) = &step.src {
        policy.check_local(src)?;
        match policy.denied_inside(src) {
            Ok(None) => {}
            Ok(Some(rule)) => return Err(Refusal::Denied(rule.clone())),
            Err(()) => return Err(Refusal::Unresolvable),
        }
    }
    if let Some(dst) = &step.dst {
        policy.check_local(dst)?;
    }
    Ok(())
}

/// Why a step may not go as planned (shown as a warning; the step is left
/// out unless the user takes it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The entry to act on does not exist (then).
    MissingSource,
    /// The folder the entry would go into does not exist (then).
    MissingFolder,
    /// The destination is taken: that entry goes to the Trash first.
    Overwrite,
    /// The folder to make exists already.
    Exists,
}

impl Problem {
    pub fn text(self) -> crate::i18n::Tr {
        match self {
            Problem::MissingSource => Tr::new("source missing", "元がない"),
            Problem::MissingFolder => Tr::new("folder missing", "フォルダがない"),
            Problem::Overwrite => {
                Tr::new("replaces an entry (to Trash)", "既存を置き換え (ゴミ箱へ)")
            }
            Problem::Exists => Tr::new("already exists", "すでにある"),
        }
    }
}

/// What the chosen steps before one do to the files, for working out
/// what exists when it runs.
#[derive(Default)]
pub struct World {
    events: Vec<Event>,
}

enum Event {
    /// Gone, with everything in it.
    Gone(PathBuf),
    /// Made: a new folder (`None`), or what was at that path then.
    Made(PathBuf, Option<PathBuf>),
}

/// Whether an entry exists, and whether it is a folder.
type Exists = Option<bool>;

impl World {
    /// Whether `path` exists after the events so far; `disk` tells what
    /// exists now.
    pub fn exists(&self, path: &Path, disk: &dyn Fn(&Path) -> Exists) -> Exists {
        exists_in(&self.events, path, disk)
    }

    /// Take a step as done.
    fn apply(&mut self, step: &Step) {
        match (step.op, &step.src, &step.dst) {
            (Op::Move | Op::Rename, Some(src), Some(dst)) => {
                self.events
                    .push(Event::Made(dst.clone(), Some(src.clone())));
                self.events.push(Event::Gone(src.clone()));
            }
            (Op::Copy, Some(src), Some(dst)) => self
                .events
                .push(Event::Made(dst.clone(), Some(src.clone()))),
            (Op::Mkdir, _, Some(dst)) => self.events.push(Event::Made(dst.clone(), None)),
            (Op::Trash, Some(src), _) => self.events.push(Event::Gone(src.clone())),
            _ => {}
        }
    }

    /// Whether `path` is made by one of the events.
    fn made(&self, path: &Path) -> bool {
        self.events
            .iter()
            .any(|e| matches!(e, Event::Made(m, _) if m == path))
    }

    /// The names the events make directly in `dir`.
    fn made_in(&self, dir: &Path) -> Vec<String> {
        self.events
            .iter()
            .filter_map(|e| match e {
                Event::Made(m, _) if m.parent() == Some(dir) => {
                    m.file_name().map(|n| n.to_string_lossy().into_owned())
                }
                _ => None,
            })
            .collect()
    }
}

fn exists_in(events: &[Event], path: &Path, disk: &dyn Fn(&Path) -> Exists) -> Exists {
    for (i, e) in events.iter().enumerate().rev() {
        match e {
            Event::Gone(g) if path.starts_with(g) => return None,
            Event::Made(m, None) if path == m => return Some(true),
            // A new folder holds only what later events put in it.
            Event::Made(m, None) if path.starts_with(m) => return None,
            Event::Made(m, Some(from)) if path.starts_with(m) => {
                let rest = path.strip_prefix(m).unwrap_or(Path::new(""));
                let was = if rest.as_os_str().is_empty() {
                    from.clone()
                } else {
                    from.join(rest)
                };
                return exists_in(&events[..i], &was, disk);
            }
            _ => {}
        }
    }
    disk(path)
}

/// What exists on the local disk now.
pub fn on_disk(path: &Path) -> Exists {
    path.symlink_metadata()
        .ok()
        .map(|m| m.is_dir() || (m.file_type().is_symlink() && path.is_dir()))
}

/// The problem of `step` in `world`.
fn problem(step: &Step, world: &World, disk: &dyn Fn(&Path) -> Exists) -> Option<Problem> {
    if let Some(src) = &step.src {
        if world.exists(src, disk).is_none() {
            return Some(Problem::MissingSource);
        }
    }
    let Some(dst) = &step.dst else {
        return None;
    };
    let parent_ok = dst
        .parent()
        .is_some_and(|p| world.exists(p, disk) == Some(true));
    if !parent_ok {
        return Some(Problem::MissingFolder);
    }
    if world.exists(dst, disk).is_some() && step.src.as_ref() != Some(dst) {
        return Some(if step.op == Op::Mkdir {
            Problem::Exists
        } else {
            Problem::Overwrite
        });
    }
    None
}

/// What happened to a step.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome2 {
    Done,
    Failed(String),
    /// Not chosen.
    Skipped,
    /// Refused by the AI guard (the reason word and the message: the
    /// English for the sender, both for the screen).
    Refused(&'static str, Text),
    /// Stopped before it ran.
    Cancelled,
}

/// One row of the approval screen.
pub struct Row {
    pub step: Step,
    /// Refused by the AI guard: cannot be chosen.
    pub refusal: Option<Refusal>,
    pub problem: Option<Problem>,
    pub chosen: bool,
    pub outcome: Option<Outcome2>,
}

/// A plan waiting for the user, or running.
pub struct Review {
    pub title: String,
    /// Who sent it, as the sender says (`herdr pane w1:p2`).
    pub sender: Option<String>,
    pub rows: Vec<Row>,
    pub selected: usize,
    /// The next step to run, once the user said yes.
    pub running: Option<usize>,
    /// Where to send the result (the sender waits).
    pub reply: Option<Responder>,
    /// What ran, for undo.
    done: Vec<Action>,
}

impl Review {
    /// The approval screen for `plan`: every step checked by `policy`;
    /// the others chosen unless they have a problem.
    pub fn new(plan: Plan, sender: Option<String>, policy: &Policy) -> Review {
        let rows = plan
            .steps
            .into_iter()
            .map(|step| Row {
                refusal: guard_check(policy, &step).err(),
                step,
                problem: None,
                chosen: false,
                outcome: None,
            })
            .collect();
        let mut review = Review {
            title: plan.title,
            sender: sender.map(|s| clean(&s)),
            rows,
            selected: 0,
            running: None,
            reply: None,
            done: Vec::new(),
        };
        review.settle(&on_disk, true);
        review
    }

    /// Work out the problems again, step by step with the chosen ones
    /// before it in mind. With `choose`, a step is chosen when it is
    /// allowed and has no problem (when the plan comes).
    pub fn settle(&mut self, disk: &dyn Fn(&Path) -> Exists, choose: bool) {
        let mut world = World::default();
        for row in &mut self.rows {
            row.problem = problem(&row.step, &world, disk);
            if choose {
                row.chosen = row.refusal.is_none() && row.problem.is_none();
            }
            if row.refusal.is_some() {
                row.chosen = false;
            }
            let fails = matches!(
                row.problem,
                Some(Problem::MissingSource | Problem::MissingFolder | Problem::Exists)
            );
            if row.chosen && !fails {
                world.apply(&row.step);
            }
        }
    }

    /// The world after every chosen step that should succeed.
    pub fn world(&self) -> World {
        let mut world = World::default();
        for row in &self.rows {
            let fails = matches!(
                row.problem,
                Some(Problem::MissingSource | Problem::MissingFolder | Problem::Exists)
            );
            if row.chosen && row.refusal.is_none() && !fails {
                world.apply(&row.step);
            }
        }
        world
    }

    /// Space: choose or leave out the step under the cursor (a refused
    /// one stays out).
    pub fn toggle(&mut self, disk: &dyn Fn(&Path) -> Exists) {
        if self.running.is_some() {
            return;
        }
        if let Some(row) = self.rows.get_mut(self.selected) {
            if row.refusal.is_none() {
                row.chosen = !row.chosen;
            }
        }
        self.settle(disk, false);
    }

    /// Steps chosen, refused and with a problem.
    pub fn counts(&self) -> (usize, usize, usize) {
        let chosen = self.rows.iter().filter(|r| r.chosen).count();
        let refused = self.rows.iter().filter(|r| r.refusal.is_some()).count();
        let warned = self.rows.iter().filter(|r| r.problem.is_some()).count();
        (chosen, refused, warned)
    }

    /// The folder whose future is shown for the step under the cursor:
    /// where it puts an entry, or (trash) where it takes one from. `None`
    /// for a refused step (its folder is not shown on the screen, which an
    /// agent in the same terminal could read).
    pub fn shown_dir(&self) -> Option<&Path> {
        let row = self.rows.get(self.selected)?;
        if row.refusal.is_some() {
            return None;
        }
        row.step
            .dst
            .as_deref()
            .or(row.step.src.as_deref())
            .and_then(Path::parent)
    }

    /// The result for the sender.
    pub fn result(&self) -> Map<String, Value> {
        let steps: Vec<Value> = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let mut v = json!({ "step": i + 1, "op": row.step.op.name() });
                let status = match row.outcome.as_ref().unwrap_or(&Outcome2::Skipped) {
                    Outcome2::Done => "done",
                    Outcome2::Skipped => "skipped",
                    Outcome2::Cancelled => "cancelled",
                    Outcome2::Failed(e) => {
                        v["error"] = Value::String(e.clone());
                        "failed"
                    }
                    Outcome2::Refused(reason, e) => {
                        v["error"] = Value::String(e.en.clone());
                        v["reason"] = Value::String((*reason).into());
                        "refused"
                    }
                };
                v["status"] = Value::String(status.into());
                v
            })
            .collect();
        let count = |s: &str| steps.iter().filter(|v| v["status"] == s).count();
        let summary = json!({
            "done": count("done"),
            "failed": count("failed"),
            "skipped": count("skipped"),
            "refused": count("refused"),
            "cancelled": count("cancelled"),
        });
        let mut data = Map::new();
        data.insert("approved".into(), Value::Bool(true));
        data.insert("summary".into(), summary);
        data.insert("steps".into(), Value::Array(steps));
        data
    }
}

/// How an entry in the folder shown changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    Same,
    New,
    Gone,
    /// Replaced by another entry (the old one goes to the Trash).
    Replaced,
}

/// What `dir` holds now (`names`, with whether each is a folder) and
/// after the chosen steps, sorted by name.
pub fn after_listing(
    dir: &Path,
    names: &[(String, bool)],
    world: &World,
    disk: &dyn Fn(&Path) -> Exists,
) -> Vec<(String, bool, Change)> {
    let mut all: BTreeMap<String, (bool, Option<bool>)> = BTreeMap::new();
    for (name, is_dir) in names {
        all.insert(name.clone(), (true, Some(*is_dir)));
    }
    for name in world.made_in(dir) {
        all.entry(name).or_insert((false, None));
    }
    all.into_iter()
        .map(|(name, (before, was_dir))| {
            let path = dir.join(&name);
            let after = world.exists(&path, disk);
            let change = match (before, after) {
                (true, Some(_)) if world.made(&path) => Change::Replaced,
                (true, Some(_)) => Change::Same,
                (false, Some(_)) => Change::New,
                (_, None) => Change::Gone,
            };
            let is_dir = after.or(was_dir).unwrap_or(false);
            (name, is_dir, change)
        })
        .collect()
}

/// Run one step on the local disk with `bin` as the Trash. On success,
/// what to record for undo (in order).
pub fn run_step(step: &Step, bin: &dyn crate::undo::Bin) -> Result<Vec<Action>, String> {
    let fs: Arc<dyn Fs> = Arc::new(LocalFs);
    let mut actions = Vec::new();
    let replace = |dst: &Path, actions: &mut Vec<Action>| -> Result<(), String> {
        if dst.symlink_metadata().is_ok() {
            let at = std::time::SystemTime::now();
            bin.trash(dst)?;
            actions.push(Action::Trashed {
                path: dst.to_path_buf(),
                at,
            });
        }
        Ok(())
    };
    match (step.op, &step.src, &step.dst) {
        (Op::Move | Op::Rename, Some(src), Some(dst)) => {
            src.symlink_metadata()
                .map_err(|e| fs_error_message(&e, src))?;
            if src != dst {
                replace(dst, &mut actions)?;
            }
            let mut copier = local_copier(&*fs, true);
            crate::paste::move_to_free(&mut copier, src, dst)
                .map_err(|e| fs_error_message(&e, src))?;
            actions.push(Action::moved(src, dst, &fs, &fs, true));
        }
        (Op::Copy, Some(src), Some(dst)) => {
            src.symlink_metadata()
                .map_err(|e| fs_error_message(&e, src))?;
            replace(dst, &mut actions)?;
            let mut copier = local_copier(&*fs, false);
            copier.copy(src, dst).map_err(|e| {
                // A copy that failed half way leaves nothing behind.
                fs_error_message(&e, src)
            })?;
            actions.extend(Action::created(dst, &fs, true).map(|a| a.copied_from(src)));
        }
        (Op::Mkdir, _, Some(dst)) => {
            std::fs::create_dir(dst).map_err(|e| fs_error_message(&e, dst))?;
            actions.extend(Action::created(dst, &fs, true));
        }
        (Op::Trash, Some(src), _) => {
            let at = std::time::SystemTime::now();
            bin.trash(src)?;
            actions.push(Action::Trashed {
                path: src.clone(),
                at,
            });
        }
        _ => return Err("bad step".into()),
    }
    Ok(actions)
}

fn local_copier(fs: &dyn Fs, moving: bool) -> crate::fs_utils::Copier<'_> {
    crate::fs_utils::Copier {
        moving,
        ..crate::fs_utils::Copier::new(fs, fs, true, true)
    }
}

impl App {
    /// `kura msg plan`: check the plan and open the approval screen. The
    /// answer says how many steps the guard refused.
    pub(crate) fn open_plan(&mut self, plan: Value, sender: Option<String>) -> Outcome {
        let plan = parse(plan, &self.launch_dir).map_err(|e| Failure::new(e, "invalid"))?;
        let review = Review::new(plan, sender, &self.guard.policy);
        // Every step is logged; a log that cannot be written refuses it all.
        for row in &review.rows {
            let op = format!("plan {}", row.step.op.name());
            for path in row.step.src.iter().chain(row.step.dst.iter()) {
                let result = match &row.refusal {
                    Some(r) => Err(r.clone()),
                    None => Ok(()),
                };
                if let Err(e) = self.guard.record(&op, path, &result) {
                    let text = tt!(
                        "AI guard refused the plan: cannot write the AI log ({e})",
                        "AI ガードが計画を拒否: AI のログを書けない ({e})"
                    );
                    let en = text.en.clone();
                    self.notify_error(text);
                    return Err(Failure::new(en, "log"));
                }
            }
        }
        let (chosen, refused, warned) = review.counts();
        let steps = review.rows.len();
        self.plan = Some(Box::new(review));
        self.draw_cache.clear();
        self.mode = Mode::Plan;
        self.notify_info(tt!(
            "Plan from AI: {steps} step(s); y: run the chosen, n: reject",
            "AI からの計画: 手順 {steps}; y: 選んだ手順を実行, n: 却下"
        ));
        let mut data = Map::new();
        data.insert("accepted".into(), Value::Bool(true));
        data.insert(
            "summary".into(),
            json!({ "steps": steps, "chosen": chosen, "refused": refused, "warnings": warned }),
        );
        Ok(data)
    }

    /// A key in the approval screen.
    pub(crate) fn apply_plan(&mut self, cmd: crate::command::Command) {
        use crate::command::Command;
        let Some(review) = self.plan.as_mut() else {
            self.mode = Mode::Filer;
            return;
        };
        let last = review.rows.len().saturating_sub(1);
        match cmd {
            Command::MoveDown(n) => review.selected = review.selected.saturating_add(n).min(last),
            Command::MoveUp(n) => review.selected = review.selected.saturating_sub(n),
            Command::PageDown(n) => {
                let page = self.layout.list_height.unwrap_or(10).max(1) as usize;
                review.selected = review.selected.saturating_add(n * page).min(last);
            }
            Command::PageUp(n) => {
                let page = self.layout.list_height.unwrap_or(10).max(1) as usize;
                review.selected = review.selected.saturating_sub(n * page);
            }
            Command::GoTop => review.selected = 0,
            Command::GoBottom => review.selected = last,
            Command::SelectRow(row) => review.selected = row.min(last),
            Command::ToggleMark => review.toggle(&on_disk),
            // A plan is checked against the disk, which a copy may be
            // changing meanwhile.
            Command::ConfirmPlan if review.running.is_none() && self.background.tasks.active() => {
                self.notify_error(self.background.tasks.wait_text());
            }
            Command::ConfirmPlan if review.running.is_none() => {
                // Settled against the disk as it is now.
                review.settle(&on_disk, false);
                review.running = Some(0);
                self.notify_info(Tr::new(
                    "Running the plan... (Esc: stop)",
                    "計画を実行中... (Esc: 止める)",
                ));
            }
            Command::Back if review.running.is_some() => {
                for row in &mut review.rows {
                    if row.outcome.is_none() {
                        row.outcome = Some(if row.chosen {
                            Outcome2::Cancelled
                        } else {
                            Outcome2::Skipped
                        });
                    }
                }
                self.finish_plan();
            }
            Command::Back => self.reject_plan(),
            _ => {}
        }
    }

    /// `n`: tell the sender and close the screen.
    fn reject_plan(&mut self) {
        let Some(mut review) = self.plan.take() else {
            return;
        };
        self.mode = Mode::Filer;
        if let Some(reply) = review.reply.take() {
            reply.send(Err(Failure::new("The user rejected the plan", "rejected")));
        }
        self.notify_info(Tr::new("Plan rejected", "計画を却下"));
    }

    /// Whether a plan is running (the event loop then calls
    /// [`App::step_plan`] without waiting for a key).
    pub fn plan_running(&self) -> bool {
        self.plan.as_ref().is_some_and(|r| r.running.is_some())
    }

    /// Run the next step of the running plan, checked by the AI guard
    /// again and logged. Returns whether something changed.
    pub fn step_plan(&mut self) -> bool {
        let Some(review) = self.plan.as_mut() else {
            return false;
        };
        let Some(i) = review.running else {
            return false;
        };
        // A step changes what the "After" column shows.
        self.draw_cache.clear();
        let Some(row) = review.rows.get(i) else {
            self.finish_plan();
            return true;
        };
        let step = row.step.clone();
        let chosen = row.chosen && row.refusal.is_none();
        let outcome = if chosen {
            let op = format!("plan {}", step.op.name());
            let checked = guard_check(&self.guard.policy, &step);
            let mut logged = Ok(());
            for path in step.src.iter().chain(step.dst.iter()) {
                logged = logged.and(self.guard.record(&op, path, &checked));
            }
            match (checked, logged) {
                (Err(r), _) => Outcome2::Refused(r.reason(), r.message(&op)),
                (Ok(()), Err(e)) => Outcome2::Refused(
                    "log",
                    tt!(
                        "AI guard refused {op}: cannot write the AI log ({e})",
                        "AI ガードが {op} を拒否: AI のログを書けない ({e})"
                    ),
                ),
                (Ok(()), Ok(())) => match crate::i18n::in_english(|| run_step(&step, &*self.bin)) {
                    Ok(actions) => {
                        if let Some(review) = self.plan.as_mut() {
                            review.done.extend(actions);
                        }
                        Outcome2::Done
                    }
                    Err(e) => Outcome2::Failed(e),
                },
            }
        } else {
            match &row.refusal {
                Some(r) => {
                    Outcome2::Refused(r.reason(), r.message(&format!("plan {}", step.op.name())))
                }
                None => Outcome2::Skipped,
            }
        };
        let Some(review) = self.plan.as_mut() else {
            return true;
        };
        review.rows[i].outcome = Some(outcome);
        review.running = Some(i + 1);
        review.selected = i.min(review.rows.len().saturating_sub(1));
        if i + 1 >= review.rows.len() {
            self.finish_plan();
        }
        true
    }

    /// Run the plan to the end (tests; the event loop runs it step by step).
    #[cfg(test)]
    pub fn run_plan(&mut self) {
        while self.plan_running() {
            self.step_plan();
        }
    }

    /// The plan has run: remember it for undo, answer the sender, close
    /// the screen.
    fn finish_plan(&mut self) {
        let Some(mut review) = self.plan.take() else {
            return;
        };
        self.mode = Mode::Filer;
        let result = review.result();
        let title = &review.title;
        let what = if title.is_empty() {
            Tr::new("Ran the plan from AI", "AI からの計画を実行")
                .get()
                .to_string()
        } else {
            tf!("Ran the plan \"{title}\"", "計画 \"{title}\" を実行")
        };
        let done = std::mem::take(&mut review.done);
        self.record_done(
            crate::human_log::Op::Plan,
            what,
            done,
            crate::human_log::Hosts::default(),
            Vec::new(),
        );
        if let Some(reply) = review.reply.take() {
            reply.send(Ok(result.clone()));
        }
        let _ = self.refresh_panes(true, true);
        let s = &result["summary"];
        let key = crate::hints::filer_key(&self.keymap, "undo", 'u');
        let (done, failed, skipped) = (&s["done"], &s["failed"], &s["skipped"]);
        let (refused, cancelled) = (&s["refused"], &s["cancelled"]);
        let text = crate::i18n::both(|| {
            let undo = key
                .as_ref()
                .map(|key| tf!(" ({key}: undo)", " ({key}: 取り消し)"))
                .unwrap_or_default();
            tf!(
                "Plan: done {done}, failed {failed}, skipped {skipped}, refused {refused}, cancelled {cancelled}{undo}",
                "計画: 完了 {done}・失敗 {failed}・飛ばした {skipped}・拒否 {refused}・中止 {cancelled}{undo}"
            )
        });
        if s["failed"] == 0 && s["cancelled"] == 0 {
            self.notify_info(text);
        } else {
            self.notify_error(text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Request;
    use crate::undo::tests::FakeBin;
    use ratatui_image::picker::Picker;
    use std::fs;

    fn plan(steps: Value) -> Value {
        json!({ "version": 1, "title": "Test", "steps": steps })
    }

    #[test]
    fn clean_makes_controls_and_writing_direction_harmless() {
        assert_eq!(clean("a\u{1b}[2Jb\u{202e}c\u{2068}d"), "a?[2Jb?c?d");
    }

    #[test]
    fn plans_parse_with_relative_and_absolute_paths() {
        let base = Path::new("/home/u/proj");
        let p = parse(
            plan(json!([
                {"op": "mkdir", "path": "photos/2024"},
                {"op": "move", "from": "a.jpg", "to": "photos/2024/"},
                {"op": "copy", "from": "/tmp/x", "to": "./y"},
                {"op": "rename", "path": "n.txt", "to_name": "n.md"},
                {"op": "trash", "path": "old"},
            ])),
            base,
        )
        .unwrap();
        assert_eq!(p.title, "Test");
        let paths: Vec<(Op, Option<PathBuf>, Option<PathBuf>)> =
            p.steps.into_iter().map(|s| (s.op, s.src, s.dst)).collect();
        let b = |s: &str| Some(base.join(s));
        assert_eq!(
            paths,
            [
                (Op::Mkdir, None, b("photos/2024")),
                (Op::Move, b("a.jpg"), b("photos/2024/a.jpg")),
                (Op::Copy, Some("/tmp/x".into()), b("y")),
                (Op::Rename, b("n.txt"), b("n.md")),
                (Op::Trash, b("old"), None),
            ]
        );
    }

    #[test]
    fn mistakes_in_plans_are_named() {
        let base = Path::new("/p");
        let err = |v: Value| parse(v, base).unwrap_err();
        assert!(err(json!({"version": 2, "steps": []})).contains("version"));
        assert!(err(plan(json!([]))).contains("no steps"));
        assert!(err(json!({"version": 1, "steps": [], "x": 1})).contains("unknown field"));
        let e = err(plan(
            json!([{"op": "mkdir", "path": "a"}, {"op": "delete", "path": "a"}]),
        ));
        assert!(e.starts_with("step 2: deleting for good"), "{e}");
        let e = err(plan(json!([{"op": "chmod", "path": "a"}])));
        assert!(e.starts_with("step 1: unknown variant"), "{e}");
        let e = err(plan(json!([{"op": "move", "from": "../a", "to": "b"}])));
        assert!(e.contains("`..` is not allowed"), "{e}");
        let e = err(plan(
            json!([{"op": "rename", "path": "a", "to_name": "x/y"}]),
        ));
        assert!(e.contains("bad to_name"), "{e}");
        let e = err(plan(json!([{"op": "trash", "path": ""}])));
        assert!(e.contains("empty path"), "{e}");
        let e = err(plan(json!([{"op": "trash", "path": "/"}])));
        assert!(e.contains("root"), "{e}");
        let e = err(plan(json!([{"op": "move", "from": "a"}])));
        assert!(e.contains("missing field `to`"), "{e}");
        let e = err(plan(json!([{"op": "trash", "path": "a", "host": "h"}])));
        assert!(e.contains("unknown field `host`"), "{e}");
        let many: Vec<Value> = (0..=MAX_STEPS)
            .map(|i| json!({"op": "mkdir", "path": format!("d{i}")}))
            .collect();
        assert!(err(plan(Value::Array(many))).contains("too many steps"));
    }

    #[test]
    fn titles_lose_control_characters() {
        let v = json!({"version": 1, "title": "a\u{1b}[31mb\n", "steps": [{"op": "mkdir", "path": "d"}]});
        assert_eq!(parse(v, Path::new("/p")).unwrap().title, "a?[31mb");
    }

    /// A disk of `dirs` and `files`.
    fn disk<'a>(dirs: &'a [&str], files: &'a [&str]) -> impl Fn(&Path) -> Exists + 'a {
        move |p: &Path| {
            let s = p.to_str().unwrap();
            if dirs.contains(&s) {
                Some(true)
            } else if files.contains(&s) {
                Some(false)
            } else {
                None
            }
        }
    }

    fn review(steps: Value, base: &Path, policy: &Policy, d: &dyn Fn(&Path) -> Exists) -> Review {
        let plan = parse(plan(steps), base).unwrap();
        let mut r = Review::new(plan, None, policy);
        r.settle(d, true);
        r
    }

    #[test]
    fn problems_take_the_earlier_chosen_steps_into_account() {
        let base = Path::new("/p");
        let d = disk(&["/", "/p", "/p/old"], &["/p/a", "/p/b", "/p/old/x"]);
        let policy = Policy::only(Path::new("/"));
        let mut r = review(
            json!([
                {"op": "mkdir", "path": "new"},
                {"op": "move", "from": "a", "to": "new/"},
                {"op": "rename", "path": "new/a", "to_name": "c"},
                {"op": "move", "from": "old", "to": "new/old"},
                {"op": "copy", "from": "new/old/x", "to": "b"},
                {"op": "trash", "path": "a"},
                {"op": "mkdir", "path": "old"},
            ]),
            base,
            &policy,
            &d,
        );
        let problems: Vec<Option<Problem>> = r.rows.iter().map(|r| r.problem).collect();
        assert_eq!(
            problems,
            [
                None,
                None,
                None,
                None,
                Some(Problem::Overwrite),
                Some(Problem::MissingSource),
                None,
            ]
        );
        let chosen: Vec<bool> = r.rows.iter().map(|r| r.chosen).collect();
        assert_eq!(chosen, [true, true, true, true, false, false, true]);
        // Leaving out the mkdir: the move into it has no folder.
        r.selected = 0;
        r.toggle(&d);
        assert_eq!(r.rows[1].problem, Some(Problem::MissingFolder));
        assert_eq!(r.rows[2].problem, Some(Problem::MissingSource));
        // The user's choices stay.
        assert!(r.rows[1].chosen);
    }

    #[test]
    fn refused_steps_cannot_be_chosen() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let proj = root.join("proj");
        fs::create_dir_all(proj.join("box")).unwrap();
        fs::write(proj.join("box/.env"), "s").unwrap();
        fs::write(proj.join("a"), "a").unwrap();
        fs::write(root.join("out"), "o").unwrap();
        std::os::unix::fs::symlink(root.join("out"), proj.join("link")).unwrap();
        let src = crate::guard::Sources {
            launch_dir: proj.clone(),
            deny: vec![".env".into()],
            ..Default::default()
        };
        let policy = Policy::build(&src).0;
        let mut r = review(
            json!([
                {"op": "move", "from": "a", "to": root.join("a").to_str().unwrap()},
                {"op": "copy", "from": "box", "to": "box2"},
                {"op": "trash", "path": "box/.env"},
                {"op": "copy", "from": "link", "to": "inside"},
                {"op": "copy", "from": "a", "to": "b"},
            ]),
            &proj,
            &policy,
            &on_disk,
        );
        let reasons: Vec<Option<&str>> = r
            .rows
            .iter()
            .map(|r| r.refusal.as_ref().map(Refusal::reason))
            .collect();
        assert_eq!(
            reasons,
            [
                Some("outside"),
                Some("denied"),
                Some("denied"),
                Some("outside"),
                None
            ]
        );
        r.selected = 0;
        r.toggle(&on_disk);
        assert!(!r.rows[0].chosen);
        assert!(r.rows[4].chosen);
        // The folder of a refused step is not shown.
        assert_eq!(r.shown_dir(), None);
        r.selected = 4;
        assert_eq!(r.shown_dir(), Some(proj.as_path()));
    }

    #[test]
    fn the_folder_is_shown_as_it_will_be() {
        let base = Path::new("/p");
        let d = disk(&["/", "/p", "/p/d"], &["/p/a", "/p/b", "/p/c"]);
        let policy = Policy::only(Path::new("/"));
        let r = review(
            json!([
                {"op": "mkdir", "path": "new"},
                {"op": "move", "from": "a", "to": "new/"},
                {"op": "copy", "from": "c", "to": "b"},
                {"op": "trash", "path": "d"},
            ]),
            base,
            &policy,
            &d,
        );
        // The copy onto `b` is left out until chosen.
        let names = [
            ("a".to_string(), false),
            ("b".to_string(), false),
            ("c".to_string(), false),
            ("d".to_string(), true),
        ];
        let after = after_listing(base, &names, &r.world(), &d);
        assert_eq!(
            after,
            [
                ("a".to_string(), false, Change::Gone),
                ("b".to_string(), false, Change::Same),
                ("c".to_string(), false, Change::Same),
                ("d".to_string(), true, Change::Gone),
                ("new".to_string(), true, Change::New),
            ]
        );
        let mut r = r;
        r.selected = 2;
        r.toggle(&d);
        let after = after_listing(base, &names, &r.world(), &d);
        assert_eq!(after[1], ("b".to_string(), false, Change::Replaced));
        // Inside the new folder.
        let inside = after_listing(&base.join("new"), &[], &r.world(), &d);
        assert_eq!(inside, [("a".to_string(), false, Change::New)]);
    }

    /// `proj` (the start folder, with `a.txt`, `b.txt`, `sub/` and
    /// `.env`) and an app there whose Trash is a fake.
    struct Setup {
        _tmp: tempfile::TempDir,
        proj: PathBuf,
        bin: Arc<FakeBin>,
        app: App,
    }

    fn setup() -> Setup {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let proj = root.join("proj");
        fs::create_dir_all(proj.join("sub")).unwrap();
        for f in ["a.txt", "b.txt", ".env"] {
            fs::write(proj.join(f), f).unwrap();
        }
        let mut app = App::with_panes(
            Picker::halfblocks(),
            proj.clone(),
            proj.join("sub"),
            proj.clone(),
        )
        .unwrap();
        let src = crate::guard::Sources {
            launch_dir: proj.clone(),
            deny: vec![".env".into()],
            ..Default::default()
        };
        app.guard.policy = Policy::build(&src).0;
        app.guard.log = Some(root.join("state/ai-actions.log"));
        let bin = Arc::new(FakeBin::new(&root.join("bin")));
        app.bin = Arc::<FakeBin>::clone(&bin);
        Setup {
            _tmp: tmp,
            proj,
            bin,
            app,
        }
    }

    fn send(app: &mut App, steps: Value) -> Outcome {
        app.handle_request(Request::Plan {
            plan: plan(steps),
            wait: false,
            sender: Some("herdr pane w1:p2".into()),
        })
    }

    fn keys(app: &mut App, cmds: &[crate::command::Command]) {
        for c in cmds {
            let _ = app.apply(c.clone());
        }
    }

    #[test]
    fn a_plan_is_not_carried_out_while_a_copy_runs() {
        use crate::command::Command;
        let mut s = setup();
        send(&mut s.app, json!([{"op": "trash", "path": "a.txt"}])).unwrap();
        s.app.background.tasks.hold_for_tests(Vec::new());
        keys(&mut s.app, &[Command::ConfirmPlan]);
        assert!(s.app.plan.as_ref().unwrap().running.is_none());
        let text = s.app.message.as_ref().map(|m| m.text.clone());
        assert_eq!(
            text.as_deref(),
            Some("Wait until the copy, move or deletion finishes")
        );
        assert!(s.proj.join("a.txt").exists());
    }

    #[test]
    fn the_plan_result_names_the_undo_key_in_effect() {
        use crate::command::Command;
        use crate::keymap::{Key, KeyMode};
        for (binds, tail) in [
            (
                vec![("u", None), ("U", Some(Command::Undo))],
                "cancelled 0 (U: undo)",
            ),
            (vec![("u", None)], "cancelled 0"),
        ] {
            let mut s = setup();
            for (key, cmd) in binds {
                s.app
                    .keymap
                    .bind(KeyMode::Filer, Key::parse(key).unwrap(), cmd);
            }
            send(&mut s.app, json!([{"op": "mkdir", "path": "docs"}])).unwrap();
            keys(&mut s.app, &[Command::ConfirmPlan]);
            s.app.run_plan();
            let text = &s.app.message.as_ref().unwrap().text;
            assert!(text.ends_with(tail), "{text}");
        }
    }

    #[test]
    fn a_plan_opens_the_screen_runs_on_y_and_undoes_with_u() {
        use crate::command::Command;
        let mut s = setup();
        let data = send(
            &mut s.app,
            json!([
                {"op": "mkdir", "path": "docs"},
                {"op": "move", "from": "a.txt", "to": "docs/"},
                {"op": "rename", "path": "b.txt", "to_name": "c.txt"},
                {"op": "copy", "from": ".env", "to": "docs/env"},
            ]),
        )
        .unwrap();
        assert_eq!(data["summary"]["refused"], 1);
        assert_eq!(data["summary"]["chosen"], 3);
        assert!(matches!(s.app.mode, Mode::Plan));
        assert_eq!(
            s.app.plan.as_ref().unwrap().sender.as_deref(),
            Some("herdr pane w1:p2")
        );
        // Nothing happens before `y`.
        assert!(s.proj.join("a.txt").exists());
        // A second plan, `do` and `cd` wait for this one.
        let again = send(&mut s.app, json!([{"op": "mkdir", "path": "x"}]));
        assert_eq!(again.unwrap_err().reason, "prompt");
        let r#do = s.app.handle_request(Request::Do {
            action: "move_down".into(),
            count: 1,
        });
        assert_eq!(r#do.unwrap_err().reason, "prompt");
        let cd = s.app.handle_request(Request::Cd {
            path: s.proj.join("sub"),
        });
        assert!(cd.is_err());
        assert_eq!(s.app.left.current_dir(), s.proj);
        keys(&mut s.app, &[Command::ConfirmPlan]);
        s.app.run_plan();
        assert!(matches!(s.app.mode, Mode::Filer));
        assert!(s.app.plan.is_none());
        assert!(s.proj.join("docs/a.txt").exists());
        assert!(s.proj.join("c.txt").exists());
        assert!(!s.proj.join("docs/env").exists());
        let text = &s.app.message.as_ref().unwrap().text;
        assert!(
            text.starts_with("Plan: done 3, failed 0, skipped 0, refused 1"),
            "{text}"
        );
        assert!(text.ends_with(" (u: undo)"), "{text}");
        // `u` asks, `y` undoes the whole plan.
        keys(&mut s.app, &[Command::Undo]);
        let Mode::ConfirmUndo { question } = &s.app.mode else {
            panic!("no question");
        };
        assert_eq!(question, "Undo: Ran the plan \"Test\"? (y/n)");
        keys(&mut s.app, &[Command::ConfirmUndo]);
        assert!(s.proj.join("a.txt").exists());
        assert!(s.proj.join("b.txt").exists());
        assert!(!s.proj.join("docs").exists());
        assert_eq!(s.bin.trashed(), [s.proj.join("docs")]);
        assert_eq!(s.app.undo.len(), 0);
    }

    #[test]
    fn the_sender_waits_for_the_result_of_each_step() {
        use crate::command::Command;
        let mut s = setup();
        let (responder, answer) = Responder::channel();
        let request = Request::Plan {
            plan: plan(json!([
                {"op": "trash", "path": "a.txt"},
                {"op": "move", "from": "gone", "to": "x"},
                {"op": "trash", "path": ".env"},
                {"op": "copy", "from": "b.txt", "to": "sub/b.txt"},
            ])),
            wait: true,
            sender: None,
        };
        s.app.handle_incoming(request, responder);
        assert!(answer.try_recv().is_err());
        // Leave out the copy, take the missing source anyway.
        keys(
            &mut s.app,
            &[
                Command::GoBottom,
                Command::ToggleMark,
                Command::MoveUp(2),
                Command::ToggleMark,
                Command::ConfirmPlan,
            ],
        );
        s.app.run_plan();
        let data = answer.try_recv().unwrap().unwrap();
        let statuses: Vec<&str> = data["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["status"].as_str().unwrap())
            .collect();
        assert_eq!(statuses, ["done", "failed", "refused", "skipped"]);
        assert_eq!(data["steps"][2]["reason"], "denied");
        assert_eq!(data["summary"]["done"], 1);
        assert!(!s.proj.join("a.txt").exists());
        assert!(s.proj.join(".env").exists());
        assert!(!s.proj.join("sub/b.txt").exists());
    }

    #[test]
    fn a_click_on_a_step_only_chooses_it() {
        use crate::command::Command;
        let mut s = setup();
        let (responder, _answer) = Responder::channel();
        let request = Request::Plan {
            plan: plan(json!([
                {"op": "trash", "path": "a.txt"},
                {"op": "trash", "path": "b.txt"},
            ])),
            wait: true,
            sender: None,
        };
        s.app.handle_incoming(request, responder);
        keys(&mut s.app, &[Command::SelectRow(1)]);
        assert_eq!(s.app.plan.as_ref().unwrap().selected, 1);
        keys(&mut s.app, &[Command::SelectRow(9)]);
        assert_eq!(s.app.plan.as_ref().unwrap().selected, 1);
        assert!(s.app.plan.as_ref().unwrap().running.is_none());
        assert!(s.proj.join("a.txt").exists());
    }

    #[test]
    fn refused_steps_are_shown_in_the_language_of_the_screen() {
        use crate::command::Command;
        let _ja = crate::i18n::use_lang(crate::i18n::Lang::Ja);
        let mut s = setup();
        let (responder, answer) = Responder::channel();
        let request = Request::Plan {
            plan: plan(json!([
                {"op": "trash", "path": ".env"},
                {"op": "mkdir", "path": "docs"},
            ])),
            wait: true,
            sender: None,
        };
        s.app.handle_incoming(request, responder);
        let review = s.app.plan.as_mut().unwrap();
        let label = review.rows[0].refusal.as_ref().unwrap().label();
        assert_eq!((label.en, label.get()), ("denied", "禁止の場所"));
        // Chosen anyway (as if the guard changed after the screen
        // opened): the step is checked again when it runs.
        review.rows[0].refusal = None;
        review.rows[0].chosen = true;
        keys(&mut s.app, &[Command::ConfirmPlan]);
        s.app.step_plan();
        let outcome = s.app.plan.as_ref().unwrap().rows[0].outcome.clone();
        let Some(Outcome2::Refused("denied", text)) = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(
            text.get(),
            "AI ガードが plan trash を拒否: [ai] deny で禁じられた場所"
        );
        s.app.run_plan();
        // The sender is answered in English.
        let data = answer.try_recv().unwrap().unwrap();
        let step = &data["steps"][0];
        assert_eq!(step["status"], "refused");
        assert_eq!(
            step["error"],
            "AI guard refused plan trash: the path is denied by [ai] deny"
        );
        assert!(s.proj.join(".env").exists());
    }

    #[test]
    fn rejecting_tells_the_sender() {
        use crate::command::Command;
        let mut s = setup();
        let (responder, answer) = Responder::channel();
        let request = Request::Plan {
            plan: plan(json!([{"op": "trash", "path": "a.txt"}])),
            wait: true,
            sender: None,
        };
        s.app.handle_incoming(request, responder);
        keys(&mut s.app, &[Command::Back]);
        assert_eq!(answer.try_recv().unwrap().unwrap_err().reason, "rejected");
        assert!(s.proj.join("a.txt").exists());
        assert!(matches!(s.app.mode, Mode::Filer));
        // A plan that does not parse is answered at once.
        let (responder, answer) = Responder::channel();
        let request = Request::Plan {
            plan: json!({"version": 1}),
            wait: true,
            sender: None,
        };
        s.app.handle_incoming(request, responder);
        assert_eq!(answer.try_recv().unwrap().unwrap_err().reason, "invalid");
        assert!(matches!(s.app.mode, Mode::Filer));
    }

    #[test]
    fn stopping_cancels_the_rest_and_overwrites_go_to_the_trash() {
        use crate::command::Command;
        let mut s = setup();
        send(
            &mut s.app,
            json!([
                {"op": "copy", "from": "a.txt", "to": "b.txt"},
                {"op": "mkdir", "path": "d1"},
                {"op": "mkdir", "path": "d2"},
            ]),
        )
        .unwrap();
        // Take the overwrite too.
        keys(&mut s.app, &[Command::ToggleMark, Command::ConfirmPlan]);
        s.app.step_plan();
        s.app.step_plan();
        keys(&mut s.app, &[Command::Back]);
        assert!(s.app.plan.is_none());
        assert_eq!(fs::read_to_string(s.proj.join("b.txt")).unwrap(), "a.txt");
        assert_eq!(s.bin.trashed(), [s.proj.join("b.txt")]);
        assert!(s.proj.join("d1").exists() && !s.proj.join("d2").exists());
        let text = &s.app.message.as_ref().unwrap().text;
        assert!(text.contains("cancelled 1"), "{text}");
        // Undo: d1 goes, the copy goes, the old b.txt comes back.
        keys(&mut s.app, &[Command::Undo, Command::ConfirmUndo]);
        assert!(!s.proj.join("d1").exists());
        assert_eq!(fs::read_to_string(s.proj.join("b.txt")).unwrap(), "b.txt");
    }

    #[test]
    fn steps_are_checked_again_when_they_run() {
        use crate::command::Command;
        let mut s = setup();
        send(&mut s.app, json!([{"op": "trash", "path": "a.txt"}])).unwrap();
        // The rules change before `y` (here: nothing allowed any more).
        s.app.guard.policy = Policy::only(Path::new("/nowhere"));
        keys(&mut s.app, &[Command::ConfirmPlan]);
        s.app.run_plan();
        assert!(s.proj.join("a.txt").exists());
        let log = fs::read_to_string(s.app.guard.log.as_ref().unwrap()).unwrap();
        let last: Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
        assert_eq!(last["op"], "plan trash");
        assert_eq!(last["result"], "refused");
    }
}
