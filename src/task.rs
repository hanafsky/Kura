//! Long file operations run in the background (#27): copies and moves
//! (`c`, `m`, `p`, dropped files), on the local disk or to and from an ssh
//! host.
//!
//! Once the dialogs are answered on the event loop (name collisions, the
//! AI guard), the work itself is queued as a [`Task`]. One task runs at a
//! time, on a thread of its own; the others wait in line. The worker only
//! touches files: it reports where it is to a shared [`Snapshot`] (drawn
//! in the status line by the event loop) and stops once its cancel flag is
//! set (`Esc`, [`crate::command::Command::CancelTask`]). It never reads
//! the terminal and makes no text: when it is done, the event loop
//! ([`crate::app::App::collect_tasks`]) records what was done (undo, the
//! log of what the user did), re-reads the panes and says how it went.
//!
//! Meanwhile kura keeps working, `kura msg` / `kura mcp` included. What a
//! task reads or writes is busy ([`Tasks::busy`]): deleting, renaming or
//! moving it is refused until the task is done, and so are undo and
//! carrying out a plan.
//!
//! Tests run tasks on the spot instead ([`Tasks::threaded`] off), with
//! [`crate::app::App::progress`], so that a copy is done when the command
//! that started it returns.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::app::{App, MessageLevel};
use crate::i18n::{tf, Tr};
use crate::ipc::Responder;
use crate::progress::{Job, Progress, Status};
use crate::vfs::Location;

/// Tasks that may wait in line behind the running one.
pub const MAX_QUEUED: usize = 16;

/// Finished tasks `kura msg state` tells of.
const MAX_FINISHED: usize = 8;

/// How long the answer to an AI that started a copy waits for it to end
/// (shorter than the time the sender waits for any answer).
pub const REPLY_AFTER: Duration = Duration::from_secs(2);

/// How long quitting waits for a cancelled task to stop. A wait on a
/// stuck ssh host gives up after [`crate::sftp`]'s `CANCEL_AFTER`.
const QUIT_WAIT: Duration = Duration::from_secs(6);

/// The event loop wakes at least this often while a task runs, to redraw
/// its progress and answer on time.
pub const TICK: Duration = Duration::from_millis(100);

/// Refused while a task runs or waits: undo, carrying out a plan.
pub const WAIT_FOR_TASKS: Tr = Tr::new(
    "Wait until the copy, move or deletion finishes",
    "コピー・移動・削除が終わるまで待つ",
);
/// [`WAIT_FOR_TASKS`] when only comparisons (`=`) run or wait.
pub const WAIT_FOR_COMPARE: Tr = Tr::new(
    "Wait until the comparison (=) finishes",
    "比較（=）が終わるまで待つ",
);

/// Where a running task is, as its worker last reported.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// `None` until the first report.
    pub job: Option<Job>,
    pub item: usize,
    pub items: usize,
    pub name: String,
    pub done: u64,
    pub total: u64,
    pub sized: bool,
    /// The part file being written ([`Progress::writing`]).
    pub partial: Option<PathBuf>,
}

impl Snapshot {
    fn status(&self) -> Option<Status<'_>> {
        Some(Status {
            item: self.item,
            items: self.items,
            name: &self.name,
            done: self.done,
            total: self.total,
            sized: self.sized,
            job: self.job?,
        })
    }
}

/// The [`Progress`] of a worker: writes each report to the [`Snapshot`]
/// and stops once the cancel flag is set.
pub struct SharedProgress {
    now: Arc<Mutex<Snapshot>>,
    cancel: Arc<AtomicBool>,
}

impl Progress for SharedProgress {
    fn update(&mut self, status: &Status) -> bool {
        if let Ok(mut now) = self.now.lock() {
            now.job = Some(status.job);
            now.item = status.item;
            now.items = status.items;
            now.done = status.done;
            now.total = status.total;
            now.sized = status.sized;
            if now.name != status.name {
                now.name = status.name.to_string();
            }
        }
        !self.cancel.load(Ordering::SeqCst)
    }

    fn writing(&mut self, part: Option<&std::path::Path>) {
        if let Ok(mut now) = self.now.lock() {
            now.partial = part.map(std::path::Path::to_path_buf);
        }
    }
}

/// What a worker gives back.
pub enum Outcome {
    /// Done (cancelled or failed too): what the event loop does with what
    /// the worker found (record it, re-read the panes, say how it went).
    Done(Finish),
    /// The worker panicked: nothing is known of what it did.
    Panicked,
}

/// See [`Outcome::Done`].
pub type Finish = Box<dyn FnOnce(&mut App) -> Ended + Send>;

/// How a task ended, for `finished_tasks` of `kura msg state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ended {
    /// `ok`, `failed` or `cancelled`.
    pub result: &'static str,
    /// Items done, failed, skipped.
    pub done: usize,
    pub failed: usize,
    pub skipped: usize,
}

impl Ended {
    /// `cancelled` if so, else `failed` if any failed, else `ok`.
    pub fn new(cancelled: bool, done: usize, failed: usize, skipped: usize) -> Self {
        let result = match () {
            () if cancelled => "cancelled",
            () if failed > 0 => "failed",
            () => "ok",
        };
        Ended {
            result,
            done,
            failed,
            skipped,
        }
    }
}

/// The work of a task, run on its thread with the progress to report to.
pub type Work = Box<dyn FnOnce(&mut dyn Progress) -> Outcome + Send>;

/// `job` of `kura msg state`.
fn job_name(job: Job) -> &'static str {
    match job {
        Job::Copy => "copy",
        Job::Move => "move",
        Job::Compare => "compare",
        Job::Count | Job::Delete => "delete",
        Job::Trash => "trash",
    }
}

/// The status line of a task before its first report.
fn starting(job: Job, n: usize) -> String {
    match job {
        Job::Copy => tf!(
            "Copying {n} item(s)…  Esc: cancel",
            "{n} 件をコピー中…  Esc: 止める"
        ),
        Job::Move => tf!(
            "Moving {n} item(s)…  Esc: cancel",
            "{n} 件を移動中…  Esc: 止める"
        ),
        Job::Compare => tf!(
            "Comparing {n} file(s)…  Esc: cancel",
            "{n} 件を比較中…  Esc: 止める"
        ),
        Job::Count | Job::Delete => tf!(
            "Deleting {n} item(s)…  Esc: cancel",
            "{n} 件を削除中…  Esc: 止める"
        ),
        Job::Trash => tf!(
            "Moving {n} item(s) to Trash…  Esc: cancel",
            "{n} 件をゴミ箱へ移動中…  Esc: 止める"
        ),
    }
}

/// The status line of a task being cancelled.
fn cancelling(job: Job) -> Tr {
    match job {
        Job::Copy => Tr::new("Cancelling the copy…", "コピーを止めている…"),
        Job::Move => Tr::new("Cancelling the move…", "移動を止めている…"),
        Job::Compare => Tr::new("Cancelling the comparison…", "比較を止めている…"),
        Job::Count | Job::Delete => Tr::new("Cancelling the deletion…", "削除を止めている…"),
        Job::Trash => Tr::new(
            "Cancelling the move to Trash…",
            "ゴミ箱への移動を止めている…",
        ),
    }
}

/// What an AI is told of a task still running after [`REPLY_AFTER`].
fn in_background(job: Job, n: usize) -> String {
    match job {
        Job::Copy => format!("Copying {n} item(s) in the background"),
        Job::Move => format!("Moving {n} item(s) in the background"),
        Job::Compare => format!("Comparing {n} file(s) in the background"),
        Job::Count | Job::Delete => format!("Deleting {n} item(s) in the background"),
        Job::Trash => format!("Moving {n} item(s) to Trash in the background"),
    }
}

/// The places a task reads and writes.
#[derive(Clone, Debug, Default)]
pub struct Touches {
    /// Read only (what is copied).
    pub reads: Vec<Location>,
    /// Written or removed (where copies go, what is moved).
    pub writes: Vec<Location>,
}

/// The ways to name `place` that a busy check compares: as given, with
/// the folders above it resolved (the entry itself, which may be a link,
/// kept), and wholly resolved (where a link leads). On this machine only.
/// A folder reached two ways is then one place, and a link is busy both
/// in its folder and where it leads.
pub fn forms(place: &Location) -> Vec<Location> {
    let mut all = vec![place.clone(), normal(place)];
    if let (Location::Local(path), Some(name)) = (place, place.path().file_name()) {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            if let Location::Local(dir) = normal(&Location::Local(parent.to_path_buf())) {
                all.push(Location::Local(dir.join(name)));
            }
        }
    }
    all.sort_by(|a, b| a.path().cmp(b.path()));
    all.dedup();
    all
}

/// `place` with its links resolved (on this machine; as far as it exists,
/// the rest as it is).
pub fn normal(place: &Location) -> Location {
    let Location::Local(path) = place else {
        return place.clone();
    };
    let mut rest = Vec::new();
    let mut p = path.as_path();
    loop {
        if let Ok(mut real) = std::fs::canonicalize(p) {
            real.extend(rest.iter().rev());
            return Location::Local(real);
        }
        match (p.parent(), p.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                p = parent;
            }
            _ => return place.clone(),
        }
    }
}

impl Touches {
    /// Each place in all its [`forms`].
    fn normal(self) -> Touches {
        Touches {
            reads: self.reads.iter().flat_map(forms).collect(),
            writes: self.writes.iter().flat_map(forms).collect(),
        }
    }
}

/// Whether one place is the other or contains it (on the same host).
pub fn overlaps(a: &Location, b: &Location) -> bool {
    a.host() == b.host() && (a.path().starts_with(b.path()) || b.path().starts_with(a.path()))
}

/// A copy, move, deletion or comparison, queued or running.
pub struct Task {
    pub id: u64,
    /// What it does: [`Job::Copy`], [`Job::Move`], [`Job::Delete`],
    /// [`Job::Trash`] or [`Job::Compare`].
    pub job: Job,
    /// The entries it works on.
    pub items: usize,
    pub touches: Touches,
    /// The ssh host it writes to (for saying where a part file was left).
    pub dst_host: Option<String>,
    work: Option<Work>,
    /// An AI waiting for the result: answered when the task is done, or
    /// by a timer thread after [`Tasks::reply_after`], whichever is first.
    reply: Option<Arc<Mutex<Option<Responder>>>>,
    /// Set once the task runs (for the timer's answer).
    started: Arc<AtomicBool>,
}

struct Running {
    task: Task,
    now: Arc<Mutex<Snapshot>>,
    cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

/// The running task and those waiting ([`crate::app::Background::tasks`]).
pub struct Tasks {
    queue: VecDeque<Task>,
    running: Option<Running>,
    next_id: u64,
    /// Run each task on a thread of its own (off in tests unless they turn
    /// it on: a task then runs on the spot).
    pub threaded: bool,
    tx: Sender<(u64, Outcome)>,
    rx: Receiver<(u64, Outcome)>,
    /// How the last task went, shown after the progress while more run
    /// (the message itself is hidden by it).
    last_done: Option<String>,
    /// How the last tasks ended, newest last, for `kura msg state`.
    finished: VecDeque<Value>,
    /// How long an AI that started a copy waits for its result
    /// ([`REPLY_AFTER`]; shorter in tests).
    pub reply_after: Duration,
}

impl Default for Tasks {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Tasks {
            queue: VecDeque::new(),
            running: None,
            next_id: 0,
            threaded: !cfg!(test),
            tx,
            rx,
            last_done: None,
            finished: VecDeque::new(),
            reply_after: REPLY_AFTER,
        }
    }
}

impl Tasks {
    /// A task to queue with [`App::queue_task`].
    pub fn task(&mut self, job: Job, items: usize, touches: Touches, work: Work) -> Task {
        self.next_id += 1;
        Task {
            id: self.next_id,
            job,
            items,
            touches: touches.normal(),
            dst_host: None,
            work: Some(work),
            reply: None,
            started: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Make a task wait that never starts (tests of what is refused
    /// meanwhile).
    #[cfg(test)]
    pub fn hold_for_tests(&mut self, writes: Vec<Location>) {
        let task = self.task(
            Job::Copy,
            1,
            Touches {
                reads: Vec::new(),
                writes,
            },
            Box::new(|_| Outcome::Panicked),
        );
        self.queue.push_back(task);
    }

    /// The id the next task gets is above this one.
    pub fn last_id(&self) -> u64 {
        self.next_id
    }

    /// Why undo or a plan waits now ([`WAIT_FOR_TASKS`]): only
    /// comparisons running or waiting say so.
    pub fn wait_text(&self) -> Tr {
        if self.active() && self.all().all(|t| t.job == Job::Compare) {
            WAIT_FOR_COMPARE
        } else {
            WAIT_FOR_TASKS
        }
    }

    /// Tasks running or waiting.
    pub fn count(&self) -> usize {
        self.queue.len() + usize::from(self.running.is_some())
    }

    /// Whether a task runs or waits.
    pub fn active(&self) -> bool {
        self.count() > 0
    }

    fn all(&self) -> impl Iterator<Item = &Task> {
        self.running.iter().map(|r| &r.task).chain(&self.queue)
    }

    /// Whether `place` is in use by a task: written by one (with
    /// `writing`, also read by one), or the other way round, a folder
    /// holding such a place.
    pub fn busy(&self, place: &Location, writing: bool) -> bool {
        self.busy_with(place, writing).is_some()
    }

    /// What makes `place` busy ([`Tasks::busy`]): the job of such a task,
    /// a copy, move or deletion rather than a comparison when both use it
    /// (the message then says what to wait for).
    pub fn busy_with(&self, place: &Location, writing: bool) -> Option<Job> {
        if !self.active() {
            return None;
        }
        let places = forms(place);
        let mut jobs = self.all().filter_map(|t| {
            let reads = t.touches.reads.iter().filter(|_| writing);
            t.touches
                .writes
                .iter()
                .chain(reads)
                .any(|p| places.iter().any(|place| overlaps(p, place)))
                .then_some(t.job)
        });
        let first = jobs.next()?;
        if first != Job::Compare {
            return Some(first);
        }
        Some(jobs.find(|j| *j != Job::Compare).unwrap_or(first))
    }

    /// Whether `place` is inside what a task writes (a folder being copied
    /// or moved, or that place itself): what is put there could go with
    /// that task's clean-up.
    pub fn inside_writes(&self, place: &Location) -> bool {
        if !self.active() {
            return false;
        }
        let places = forms(place);
        self.all().any(|t| {
            t.touches.writes.iter().any(|w| {
                places
                    .iter()
                    .any(|place| w.host() == place.host() && place.path().starts_with(w.path()))
            })
        })
    }

    /// Whether the running task uses the ssh host `host` (its only
    /// connection, which the event loop then leaves alone where it can).
    pub fn uses_host(&self, host: &str) -> bool {
        self.running.as_ref().is_some_and(|r| {
            let t = &r.task.touches;
            t.reads
                .iter()
                .chain(&t.writes)
                .any(|p| p.host() == Some(host))
        })
    }

    /// Whether a task is to write exactly `place` (a name that is taken,
    /// for planning another copy into the same folder).
    pub fn writes(&self, place: &Location) -> bool {
        if !self.active() {
            return false;
        }
        let places = forms(place);
        self.all()
            .any(|t| places.iter().any(|p| t.touches.writes.contains(p)))
    }

    /// Set the running task's cancel flag; whether one runs.
    pub fn cancel(&self) -> bool {
        match &self.running {
            Some(r) => {
                r.cancel.store(true, Ordering::SeqCst);
                true
            }
            None => false,
        }
    }

    /// The status line while a task runs: its progress (`Copying 3/10
    /// big.iso 12.3/80.0 MiB  Esc: cancel`), the tasks waiting and how
    /// the last one went.
    pub fn line(&self) -> Option<String> {
        let running = self.running.as_ref()?;
        let task = &running.task;
        let mut line = if running.cancel.load(Ordering::SeqCst) {
            cancelling(task.job).get().to_string()
        } else {
            let now = running.now.lock().map(|s| s.clone()).unwrap_or_default();
            match now.status() {
                Some(status) => crate::progress::text(&status),
                None => starting(task.job, task.items),
            }
        };
        let queued = self.queue.len();
        if queued > 0 {
            line += &tf!("  (+{queued} queued)", "（ほか {queued} 件待ち）");
        }
        if let Some(last) = &self.last_done {
            line += &tf!("  · done: {last}", "・済: {last}");
        }
        Some(line)
    }

    /// `tasks` of `kura msg state`: each running or waiting task. The
    /// name of the file being copied is left out unless every place of
    /// the task is `visible` to AI.
    pub fn state(&self, visible: &dyn Fn(&Location) -> bool) -> Value {
        let mut list = Vec::new();
        let running = self.running.as_ref().map(|r| (&r.task, Some(&r.now)));
        let queued = self.queue.iter().map(|t| (t, None));
        for (task, now) in running.into_iter().chain(queued) {
            let job = job_name(task.job);
            let mut entry = Map::new();
            entry.insert("id".into(), json!(task.id));
            entry.insert("job".into(), json!(job));
            entry.insert("items".into(), json!(task.items));
            let Some(now) = now else {
                entry.insert("state".into(), json!("queued"));
                list.push(Value::Object(entry));
                continue;
            };
            entry.insert("state".into(), json!("running"));
            let now = now.lock().map(|s| s.clone()).unwrap_or_default();
            entry.insert("item".into(), json!(now.item));
            if now.sized {
                entry.insert("done".into(), json!(now.done));
                entry.insert("total".into(), json!(now.total));
            }
            let t = &task.touches;
            let shown = t.reads.iter().chain(&t.writes).all(visible);
            if shown && !now.name.is_empty() {
                entry.insert("name".into(), json!(now.name));
            }
            list.push(Value::Object(entry));
        }
        Value::Array(list)
    }

    /// `finished_tasks` of `kura msg state`: how the last tasks ended
    /// (`ok`, `failed` or `cancelled`), newest last.
    pub fn finished(&self) -> Value {
        Value::Array(self.finished.iter().cloned().collect())
    }

    fn remember(&mut self, entry: Value) {
        if self.finished.len() >= MAX_FINISHED {
            self.finished.pop_front();
        }
        self.finished.push_back(entry);
    }

    /// Keep `responder` with the first task queued after `since` (by the
    /// request being answered), to answer once it is done or after
    /// [`Tasks::reply_after`] (by a thread of its own, also while the
    /// event loop is held up); given back when there is none.
    pub fn hold_reply(&mut self, since: u64, responder: Responder) -> Option<Responder> {
        let after = self.reply_after;
        let task = match &mut self.running {
            Some(r) if r.task.id > since => Some(&mut r.task),
            _ => None,
        };
        let Some(task) = task.or_else(|| self.queue.iter_mut().find(|t| t.id > since)) else {
            return Some(responder);
        };
        let slot = Arc::new(Mutex::new(Some(responder)));
        task.reply = Some(Arc::clone(&slot));
        let (id, items, job, started) = (task.id, task.items, task.job, Arc::clone(&task.started));
        let _ = std::thread::Builder::new()
            .name(format!("kura-task-reply-{id}"))
            .spawn(move || {
                std::thread::sleep(after);
                let Some(responder) = slot.lock().ok().and_then(|mut s| s.take()) else {
                    return;
                };
                let state = match started.load(Ordering::SeqCst) {
                    true => "running",
                    false => "queued",
                };
                let mut data = Map::new();
                data.insert("task".into(), json!({ "id": id, "state": state }));
                let text = format!(
                    "{} (task {id}); `kura msg state` lists it under tasks, then under finished_tasks with how it ended",
                    in_background(job, items)
                );
                data.insert("message".into(), Value::String(text));
                responder.send(Ok(data));
            });
        None
    }
}

impl App {
    /// Queue `task` and start it if none runs. Refused (with a message)
    /// when too many wait; whether it was queued.
    pub fn queue_task(&mut self, task: Task) -> bool {
        if self.background.tasks.queue.len() >= MAX_QUEUED {
            self.notify_error(Tr::new(
                "Too many copies waiting; try again when some are done",
                "待っているコピーが多すぎる。いくつか終わってからもう一度",
            ));
            return false;
        }
        self.background.tasks.queue.push_back(task);
        self.start_tasks();
        true
    }

    /// Start the next waiting task while none runs. Without threads (tests)
    /// each runs to its end at once.
    fn start_tasks(&mut self) {
        while self.background.tasks.running.is_none() {
            let Some(mut task) = self.background.tasks.queue.pop_front() else {
                return;
            };
            let Some(work) = task.work.take() else {
                continue;
            };
            task.started.store(true, Ordering::SeqCst);
            if !self.background.tasks.threaded {
                let outcome = work(&mut *self.progress);
                self.finish_task(task, outcome);
                continue;
            }
            let now = Arc::new(Mutex::new(Snapshot::default()));
            let cancel = Arc::new(AtomicBool::new(false));
            let mut progress = SharedProgress {
                now: Arc::clone(&now),
                cancel: Arc::clone(&cancel),
            };
            let (tx, id, flag) = (
                self.background.tasks.tx.clone(),
                task.id,
                Arc::clone(&cancel),
            );
            let spawned = std::thread::Builder::new()
                .name(format!("kura-task-{id}"))
                .spawn(move || {
                    // A wait on a stuck ssh host gives up on the flag.
                    let _flag = crate::progress::watch_flag(flag);
                    let run = std::panic::AssertUnwindSafe(|| work(&mut progress));
                    let outcome = std::panic::catch_unwind(run).unwrap_or(Outcome::Panicked);
                    let _ = tx.send((id, outcome));
                });
            match spawned {
                Ok(handle) => {
                    self.background.tasks.running = Some(Running {
                        task,
                        now,
                        cancel,
                        handle: Some(handle),
                    });
                }
                Err(e) => {
                    // The work went with the closure that could not start.
                    let text = tf!("Cannot start the copy: {e}", "コピーを始められない: {e}");
                    self.notify_error(crate::i18n::Text::from(text));
                }
            }
        }
    }

    /// Finish the tasks that are done and start the next; answer the AIs
    /// whose time is up. Whether the screen needs drawing (always while a
    /// task runs: its progress).
    pub fn collect_tasks(&mut self) -> bool {
        let mut changed = self.background.tasks.running.is_some();
        while let Ok((id, outcome)) = self.background.tasks.rx.try_recv() {
            self.end_running(id, outcome);
            changed = true;
        }
        changed
    }

    /// The running task `id` gave `outcome`: finish it, start the next.
    fn end_running(&mut self, id: u64, outcome: Outcome) {
        let running = match self.background.tasks.running.take() {
            Some(r) if r.task.id == id => r,
            other => {
                self.background.tasks.running = other;
                return;
            }
        };
        if let Some(handle) = running.handle {
            let _ = handle.join();
        }
        self.finish_task(running.task, outcome);
        self.start_tasks();
    }

    /// Record and report a task that is done, and answer the AI that
    /// started it.
    fn finish_task(&mut self, mut task: Task, outcome: Outcome) {
        // The folder totals (`I`) holding what it wrote are out of date.
        for place in &task.touches.writes {
            self.background.sizes.invalidate(place);
        }
        // And the free space of the disks.
        self.background.free_space.forget();
        let mut entry = json!({ "id": task.id, "job": job_name(task.job), "items": task.items });
        match outcome {
            Outcome::Done(finish) => {
                let ended = finish(self);
                entry["result"] = json!(ended.result);
                entry["done"] = json!(ended.done);
                entry["failed"] = json!(ended.failed);
                entry["skipped"] = json!(ended.skipped);
            }
            Outcome::Panicked => {
                entry["result"] = json!("failed");
                // What it did is not known: re-read.
                let _ = self.left.refresh();
                let _ = self.right.refresh();
                self.notify_error(Tr::new(
                    "The task stopped unexpectedly; re-read the folders (R) to see what was done",
                    "作業が予期せず止まった。何が済んだかはフォルダを読み直して（R）確かめる",
                ));
            }
        }
        self.background.tasks.remember(entry);
        let responder = task
            .reply
            .take()
            .and_then(|slot| slot.lock().ok().and_then(|mut s| s.take()));
        if let Some(responder) = responder {
            // A refusal of another request meanwhile is not this one's.
            self.guard.last_refusal = None;
            responder.send(self.message_outcome());
        }
        // A preview held while the copy used its host.
        self.sync_text_preview();
        // Hidden by the progress of the next task, so shown after it.
        let more = !self.background.tasks.queue.is_empty();
        self.background.tasks.last_done = self
            .message
            .as_ref()
            .filter(|m| more && m.level == MessageLevel::Info)
            .map(|m| m.text.clone());
    }

    /// `Esc` in the file list: stop reading an archive to enter it (or a
    /// folder to go there), or adding up folders (`I`) if that runs, else
    /// cancel the running task. What was copied stays (and is recorded);
    /// the tasks waiting go on.
    pub fn cancel_task(&mut self) {
        if self.cancel_archive() || self.cancel_dir_open() {
            return;
        }
        if self.background.sizes.cancel() {
            self.notify_info(crate::dir_size::STOPPED);
            return;
        }
        // A copy or the like first: its line comes first.
        if !self.background.tasks.active() && self.cancel_slow_git() {
            return;
        }
        self.background.tasks.cancel();
    }

    /// kura quits: drop the tasks waiting, cancel the running one and
    /// wait a little for it to stop, so that what it did is recorded.
    /// `None` when it stopped (or none ran); else what to tell the user.
    pub fn shutdown_tasks(&mut self) -> Option<String> {
        self.shutdown_within(QUIT_WAIT)
    }

    fn shutdown_within(&mut self, wait: Duration) -> Option<String> {
        self.background.tasks.queue.clear();
        let running = self.background.tasks.running.as_ref()?;
        running.cancel.store(true, Ordering::SeqCst);
        let id = running.task.id;
        if let Ok((done, outcome)) = self.background.tasks.rx.recv_timeout(wait) {
            if done == id {
                self.end_running(id, outcome);
                return None;
            }
        }
        // Still in a file (a large local one cannot be cut short): its
        // part file is left under its own name, never the real one.
        let running = self.background.tasks.running.as_ref()?;
        let partial = running.now.lock().ok().and_then(|s| s.partial.clone());
        let dst_host = running.task.dst_host.as_deref();
        Some(left_over(
            &running.task.touches,
            dst_host,
            partial.as_deref(),
        ))
    }
}

/// What kura says after quitting when a task did not stop in time:
/// `partial`, the part file being written, and the entry it is part of
/// (one of `touches.writes`), which is then only partly copied.
fn left_over(touches: &Touches, dst_host: Option<&str>, partial: Option<&Path>) -> String {
    let mut text =
        "kura: a task (copy, move or deletion) did not stop in time; what it did is not in the log of what you did"
            .to_string();
    let Some(part) = partial else {
        return text;
    };
    let at = |host: Option<&str>, path: &Path| match host {
        Some(host) => format!("{host}:{}", path.display()),
        None => path.display().to_string(),
    };
    // A move writes its sources too: the entry is the one holding the
    // part file (an overwrite writes it next to the entry instead).
    let item = touches
        .writes
        .iter()
        .find(|w| part.starts_with(w.path()) && part != w.path());
    let host = item.map_or(dst_host, Location::host);
    text += &format!(
        "; the file it was writing is left unfinished as {} (delete it)",
        at(host, part)
    );
    if let Some(item) = item {
        text += &format!("; {} was copied only in part", at(item.host(), item.path()));
    }
    text
}

/// A local filesystem whose file copies wait for a gate, so that tests can
/// hold a task in the middle of its work.
#[cfg(test)]
pub mod gate {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use crate::vfs::{Entry, Fs, LocalFs, Metadata};

    /// [`LocalFs`], but [`Fs::copy_file`] and [`Fs::open_read`] wait
    /// until the file `open` exists (at most 20 s).
    pub struct Gated {
        pub open: PathBuf,
        /// Below it, looking an entry up is [`crate::sftp::BUSY`] (a host
        /// in use by a copy).
        pub busy: Option<PathBuf>,
    }

    impl Gated {
        fn wait(&self) -> io::Result<()> {
            let start = Instant::now();
            while !self.open.exists() {
                if start.elapsed() > Duration::from_secs(20) {
                    return Err(io::Error::other("the gate never opened"));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(())
        }
    }

    impl Fs for Gated {
        fn read_dir_all(&self, dir: &Path) -> io::Result<Vec<io::Result<Entry>>> {
            LocalFs.read_dir_all(dir)
        }
        fn metadata(&self, p: &Path) -> io::Result<Metadata> {
            LocalFs.metadata(p)
        }
        fn symlink_metadata(&self, p: &Path) -> io::Result<Metadata> {
            if self.busy.as_ref().is_some_and(|b| p.starts_with(b)) {
                return Err(crate::sftp::busy());
            }
            LocalFs.symlink_metadata(p)
        }
        fn canonicalize(&self, p: &Path) -> io::Result<PathBuf> {
            LocalFs.canonicalize(p)
        }
        fn read_link(&self, p: &Path) -> io::Result<PathBuf> {
            LocalFs.read_link(p)
        }
        fn symlink(&self, t: &Path, l: &Path) -> io::Result<()> {
            LocalFs.symlink(t, l)
        }
        fn create_dir(&self, p: &Path) -> io::Result<()> {
            LocalFs.create_dir(p)
        }
        /// A file named `slow` is removed once the gate opens.
        fn remove_file(&self, p: &Path) -> io::Result<()> {
            if p.file_name().is_some_and(|n| n == "slow") {
                self.wait()?;
            }
            LocalFs.remove_file(p)
        }
        fn remove_dir(&self, p: &Path) -> io::Result<()> {
            LocalFs.remove_dir(p)
        }
        fn remove_dir_all(&self, p: &Path) -> io::Result<()> {
            LocalFs.remove_dir_all(p)
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            LocalFs.rename(from, to)
        }
        fn open_read(&self, p: &Path) -> io::Result<Box<dyn io::Read + Send>> {
            self.wait()?;
            LocalFs.open_read(p)
        }
        fn open_write(&self, p: &Path) -> io::Result<Box<dyn io::Write + Send>> {
            LocalFs.open_write(p)
        }
        fn copy_file(&self, src: &Path, dst: &Path) -> io::Result<()> {
            self.wait()?;
            LocalFs.copy_file(src, dst)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(p: &str) -> Location {
        Location::Local(PathBuf::from(p))
    }

    fn remote(host: &str, p: &str) -> Location {
        Location::Remote {
            host: host.into(),
            path: PathBuf::from(p),
        }
    }

    fn queued(tasks: &mut Tasks, job: Job, reads: Vec<Location>, writes: Vec<Location>) {
        let touches = Touches { reads, writes };
        let task = tasks.task(job, 1, touches, Box::new(|_| Outcome::Panicked));
        tasks.queue.push_back(task);
    }

    #[test]
    fn places_overlap_when_one_holds_the_other_on_the_same_host() {
        assert!(overlaps(&local("/a/b"), &local("/a/b")));
        assert!(overlaps(&local("/a"), &local("/a/b/c")));
        assert!(overlaps(&local("/a/b/c"), &local("/a")));
        assert!(!overlaps(&local("/a/b"), &local("/a/bc")));
        assert!(!overlaps(&local("/a/b"), &local("/a/c")));
        assert!(!overlaps(&local("/a"), &remote("web", "/a")));
        assert!(!overlaps(&remote("db", "/a"), &remote("web", "/a/b")));
        assert!(overlaps(&remote("web", "/a"), &remote("web", "/a/b")));
    }

    #[test]
    fn what_a_task_writes_is_busy_and_what_it_reads_only_for_writing() {
        let mut tasks = Tasks::default();
        assert!(!tasks.active());
        queued(
            &mut tasks,
            Job::Copy,
            vec![local("/src/photos")],
            vec![local("/dst/photos")],
        );
        assert!(tasks.active());
        assert_eq!(tasks.count(), 1);
        // Copying from what is being copied is fine; deleting it is not.
        assert!(!tasks.busy(&local("/src/photos"), false));
        assert!(tasks.busy(&local("/src/photos"), true));
        assert!(tasks.busy(&local("/src/photos/a.jpg"), true));
        // Where the copy goes is busy either way, and so are its folders.
        assert!(tasks.busy(&local("/dst/photos/a.jpg"), false));
        assert!(tasks.busy(&local("/dst"), false));
        assert!(!tasks.busy(&local("/dst/other"), true));
        assert!(!tasks.busy(&remote("web", "/dst/photos"), true));
        // A name taken by the copy, for planning another into `/dst`.
        assert!(tasks.writes(&local("/dst/photos")));
        assert!(!tasks.writes(&local("/dst")));
    }

    #[test]
    fn the_status_line_shows_the_progress_the_tasks_waiting_and_the_last_result() {
        let mut tasks = Tasks::default();
        queued(&mut tasks, Job::Copy, vec![], vec![]);
        assert_eq!(tasks.line(), None, "nothing runs yet");
        let mut task = tasks.queue.pop_front().unwrap();
        task.items = 5;
        let now = Arc::new(Mutex::new(Snapshot::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        tasks.running = Some(Running {
            task,
            now: Arc::clone(&now),
            cancel: Arc::clone(&cancel),
            handle: None,
        });
        assert_eq!(
            tasks.line().unwrap(),
            "Copying 5 item(s)…  Esc: cancel",
            "before the first report"
        );
        let mut progress = SharedProgress {
            now: Arc::clone(&now),
            cancel: Arc::clone(&cancel),
        };
        // A local copy: whole files, no sizes.
        assert!(progress.update(&Status {
            item: 2,
            items: 5,
            name: "IMG_0123.jpg",
            done: 0,
            total: 0,
            sized: false,
            job: Job::Copy,
        }));
        assert_eq!(
            tasks.line().unwrap(),
            "Copying 2/5 IMG_0123.jpg  Esc: cancel"
        );
        queued(&mut tasks, Job::Move, vec![], vec![]);
        queued(&mut tasks, Job::Copy, vec![], vec![]);
        tasks.last_done = Some("Copied 3 item(s) to ~/b".into());
        assert_eq!(
            tasks.line().unwrap(),
            "Copying 2/5 IMG_0123.jpg  Esc: cancel  (+2 queued)  · done: Copied 3 item(s) to ~/b"
        );
        {
            let _ja = crate::i18n::use_lang(crate::i18n::Lang::Ja);
            tasks.last_done = Some("2 件を ~/b へコピー".into());
            assert_eq!(
                tasks.line().unwrap(),
                "コピー中 2/5 IMG_0123.jpg  Esc: 止める（ほか 2 件待ち）・済: 2 件を ~/b へコピー"
            );
        };
        // Cancelled: the next report stops the worker.
        assert!(tasks.cancel());
        assert!(!progress.update(&Status {
            item: 3,
            items: 5,
            name: "IMG_0124.jpg",
            done: 0,
            total: 0,
            sized: false,
            job: Job::Copy,
        }));
        assert!(tasks.line().unwrap().starts_with("Cancelling the copy…"));
    }

    #[test]
    fn state_lists_the_tasks_and_hides_names_in_places_ai_may_not_see() {
        let mut tasks = Tasks::default();
        queued(
            &mut tasks,
            Job::Copy,
            vec![local("/src/secret")],
            vec![local("/dst/secret")],
        );
        queued(&mut tasks, Job::Move, vec![], vec![local("/x")]);
        let task = tasks.queue.pop_front().unwrap();
        let now = Arc::new(Mutex::new(Snapshot {
            job: Some(Job::Copy),
            item: 1,
            items: 1,
            name: "key.pem".into(),
            done: 10,
            total: 20,
            sized: true,
            partial: None,
        }));
        tasks.running = Some(Running {
            task,
            now,
            cancel: Arc::new(AtomicBool::new(false)),
            handle: None,
        });
        let all = tasks.state(&|_| true);
        assert_eq!(
            all,
            json!([
                {"id": 1, "job": "copy", "items": 1, "state": "running",
                 "item": 1, "done": 10, "total": 20, "name": "key.pem"},
                {"id": 2, "job": "move", "items": 1, "state": "queued"},
            ])
        );
        let hidden = tasks.state(&|p| !p.path().starts_with("/src"));
        assert_eq!(hidden[0].get("name"), None);
        assert_eq!(hidden[0]["done"], 10);
        // Only the running task holds a host's connection.
        assert!(!tasks.uses_host("web"));
        let remote_copy = tasks.running.as_mut().unwrap();
        remote_copy.task.touches.reads.push(remote("web", "/r/a"));
        assert!(tasks.uses_host("web"));
        assert!(!tasks.uses_host("db"));
    }

    #[test]
    fn what_is_left_after_quitting_is_named_on_its_host() {
        // A move from here to `web`: the source is written (removed) too.
        let touches = Touches {
            reads: vec![],
            writes: vec![local("/src/d"), remote("web", "/r/dst/d")],
        };
        let part = Path::new("/r/dst/d/.f.kura-part-1-0");
        let text = left_over(&touches, Some("web"), Some(part));
        assert!(
            text.ends_with(
                "left unfinished as web:/r/dst/d/.f.kura-part-1-0 (delete it); web:/r/dst/d was copied only in part"
            ),
            "{text}"
        );
        // A file copied here from `web`: its part file sits next to it.
        let touches = Touches {
            reads: vec![remote("web", "/r/f")],
            writes: vec![local("/dst/f")],
        };
        let part = Path::new("/dst/.f.kura-part-1-0");
        let text = left_over(&touches, None, Some(part));
        assert!(
            text.ends_with("left unfinished as /dst/.f.kura-part-1-0 (delete it)"),
            "{text}"
        );
        assert!(!left_over(&touches, None, None).contains("unfinished"));
    }

    #[test]
    fn an_ai_is_answered_when_its_time_is_up_without_the_event_loop() {
        let mut tasks = Tasks {
            reply_after: Duration::from_millis(200),
            ..Tasks::default()
        };
        let before = tasks.last_id();
        let (responder, answer) = Responder::channel();
        // No task was queued by the request: the responder comes back.
        let responder = tasks.hold_reply(before, responder).unwrap();
        queued(&mut tasks, Job::Copy, vec![], vec![]);
        assert!(tasks.hold_reply(before, responder).is_none());
        assert!(answer.try_recv().is_err(), "not yet");
        // Nothing here runs the event loop: the timer answers.
        let data = answer
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap();
        assert_eq!(data["task"], json!({"id": 1, "state": "queued"}));
        assert!(data["message"].as_str().unwrap().contains("kura msg state"));
    }
}

/// Tasks on their threads, held in the middle of a copy by a
/// [`gate::Gated`] filesystem.
#[cfg(test)]
mod threaded {
    use super::*;
    use crate::app::Pane;
    use crate::command::Command;
    use crate::ipc::Request;
    use std::fs;
    use std::time::Instant;

    struct World {
        _tmp: tempfile::TempDir,
        src: PathBuf,
        dst: PathBuf,
        gate: PathBuf,
        app: App,
    }

    /// `src` with `a`, `b`, `c` and an empty `dst`, both panes on a gated
    /// filesystem; the AI may use them; tasks run on threads.
    fn world() -> World {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (src, dst) = (root.join("src"), root.join("dst"));
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        for name in ["a", "b", "c"] {
            fs::write(src.join(name), name).unwrap();
        }
        let gate = root.join("go");
        let fs: Arc<dyn crate::vfs::Fs> = Arc::new(gate::Gated {
            open: gate.clone(),
            busy: None,
        });
        let picker = ratatui_image::picker::Picker::halfblocks();
        let mut app = App::with_panes(picker, src.clone(), dst.clone(), root.clone()).unwrap();
        app.left = Pane::with_fs(Arc::clone(&fs), Location::Local(src.clone())).unwrap();
        app.right = Pane::with_fs(fs, Location::Local(dst.clone())).unwrap();
        app.background.tasks.threaded = true;
        World {
            _tmp: tmp,
            src,
            dst,
            gate,
            app,
        }
    }

    fn select(app: &mut App, name: &str) {
        let pane = app.current_pane_mut();
        pane.selected = pane
            .items
            .iter()
            .position(|e| e.file_name() == name)
            .unwrap();
    }

    fn text(app: &App) -> &str {
        app.message.as_ref().map_or("", |m| m.text.as_str())
    }

    /// Collect until no task runs or waits (at most 10 s).
    fn finish(app: &mut App) {
        let start = Instant::now();
        while app.background.tasks.active() {
            assert!(start.elapsed() < Duration::from_secs(10), "still running");
            app.collect_tasks();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Wait until the worker reported (and is held at the gate).
    fn reported(app: &App) {
        let start = Instant::now();
        loop {
            let now = app
                .background
                .tasks
                .running
                .as_ref()
                .unwrap()
                .now
                .lock()
                .unwrap()
                .clone();
            if now.job.is_some() {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "no report");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_copy_runs_in_the_background_and_esc_keeps_what_was_copied() {
        let mut w = world();
        let app = &mut w.app;
        for name in ["a", "b"] {
            select(app, name);
            let _ = app.apply(Command::ToggleMark);
        }
        let _ = app.apply(Command::CopyToOther);
        // Queued: the marks are gone at once, the copy is held at `a`.
        assert!(app.left.marked.is_empty());
        assert!(app.background.tasks.active());
        reported(app);
        assert_eq!(
            app.background.tasks.line().unwrap(),
            "Copying 1/2 a  Esc: cancel"
        );

        // kura answers meanwhile.
        let (responder, answer) = Responder::channel();
        app.handle_incoming(Request::State, responder);
        let data = answer.try_recv().unwrap().unwrap();
        let tasks = &data["state"]["tasks"];
        assert_eq!(tasks[0]["state"], "running");
        assert_eq!(tasks[0]["items"], 2);
        assert_eq!(tasks[0]["name"], "a");

        // What the copy uses is busy; undo waits.
        select(app, "a");
        let _ = app.apply(Command::Delete(crate::delete_confirm::DeleteKind::Normal));
        assert!(matches!(app.mode, crate::mode::Mode::Filer));
        assert_eq!(text(app), "Busy: a is being copied, moved or deleted");
        let _ = app.apply(Command::MoveToOther);
        assert_eq!(text(app), "Busy: a is being copied, moved or deleted");
        let _ = app.apply(Command::RenameStart);
        assert!(matches!(app.mode, crate::mode::Mode::Filer));
        let _ = app.apply(Command::Undo);
        assert_eq!(text(app), "Wait until the copy, move or deletion finishes");
        // `c` is untouched, and copying from what is read is fine: queued.
        select(app, "c");
        let _ = app.apply(Command::CopyToOther);
        assert_eq!(app.background.tasks.count(), 2);
        assert!(app
            .background
            .tasks
            .line()
            .unwrap()
            .ends_with("(+1 queued)"));

        // `Esc` in the file list cancels the running copy at its next
        // file; `a` is done by then, `b` is not copied. The one waiting
        // goes on.
        let mut keys = crate::input::KeyState::new(app.keymap.clone());
        let esc = crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Esc);
        let cmd = keys.translate(&app.mode, esc).unwrap();
        assert_eq!(cmd, Command::CancelTask);
        let _ = app.apply(cmd);
        assert!(app
            .background
            .tasks
            .line()
            .unwrap()
            .starts_with("Cancelling the copy…"));
        fs::write(&w.gate, "").unwrap();
        finish(app);
        assert!(w.dst.join("a").exists());
        assert!(!w.dst.join("b").exists());
        assert!(w.dst.join("c").exists());
        assert!(w.src.join("b").exists());
        assert!(
            text(app).starts_with("Copied 1 item(s) to "),
            "{}",
            text(app)
        );
        // Both are recorded for undo: what the cancelled copy did, then `c`.
        assert_eq!(app.undo.len(), 2);
        assert!(app.right.items.iter().any(|e| e.file_name() == "c"));
    }

    #[test]
    fn an_ai_that_starts_a_copy_is_answered_with_its_task_when_it_takes_long() {
        let mut w = world();
        let app = &mut w.app;
        select(app, "a");
        let (responder, answer) = Responder::channel();
        let request = Request::Do {
            action: "copy_to_other".into(),
            count: 1,
        };
        app.background.tasks.reply_after = Duration::from_millis(100);
        app.handle_incoming(request.clone(), responder);
        // Answered by the timer although the event loop does not run.
        let data = answer
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap();
        assert_eq!(data["task"], json!({"id": 1, "state": "running"}));
        assert!(data["message"]
            .as_str()
            .unwrap()
            .starts_with("Copying 1 item(s) in the background"));
        fs::write(&w.gate, "").unwrap();
        finish(app);
        assert!(w.dst.join("a").exists());
        // How it ended is in the state afterwards.
        assert_eq!(
            app.background.tasks.finished(),
            json!([{"id": 1, "job": "copy", "items": 1, "result": "ok",
                    "done": 1, "failed": 0, "skipped": 0}])
        );

        // Done within the time: the answer is the result, as before.
        app.background.tasks.reply_after = Duration::from_secs(60);
        select(app, "b");
        let (responder, answer) = Responder::channel();
        app.handle_incoming(request, responder);
        finish(app);
        let data = answer.try_recv().unwrap().unwrap();
        assert!(data["message"]
            .as_str()
            .unwrap()
            .starts_with("Copied 1 item(s) to "));
        assert_eq!(data.get("task"), None);
    }

    #[test]
    fn quitting_asks_and_cancels_the_copies() {
        let mut w = world();
        let app = &mut w.app;
        select(app, "a");
        let _ = app.apply(Command::CopyToOther);
        select(app, "b");
        let _ = app.apply(Command::CopyToOther);
        reported(app);
        assert!(app.apply(Command::Quit).is_continue());
        assert!(matches!(
            app.mode,
            crate::mode::Mode::ConfirmQuit {
                running: 0,
                tasks: 2,
                ..
            }
        ));
        assert!(app.apply(Command::ConfirmQuit).is_break());
        // The gate opens once quitting cancelled the copy: `a` finishes
        // (one file is not cut short) and is recorded; `b` never starts.
        let gate = w.gate.clone();
        let opener = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            fs::write(gate, "").unwrap();
        });
        assert_eq!(app.shutdown_tasks(), None);
        opener.join().unwrap();
        assert!(!app.background.tasks.active());
        assert!(w.dst.join("a").exists());
        assert!(!w.dst.join("b").exists());
        assert_eq!(app.undo.len(), 1);
    }

    #[test]
    fn a_copy_that_does_not_stop_in_time_leaves_only_a_part_file_and_says_so() {
        let mut w = world();
        let app = &mut w.app;
        select(app, "a");
        let _ = app.apply(Command::CopyToOther);
        // Stuck inside one file (as `fs::copy` of a large file on a slow
        // disk): it is written under a part name, never as `a`.
        let start = Instant::now();
        let partial = loop {
            let now = Arc::clone(&app.background.tasks.running.as_ref().unwrap().now);
            if let Some(p) = now.lock().unwrap().partial.clone() {
                break p;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(partial.parent(), Some(w.dst.as_path()));
        assert!(partial
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(".a.kura-part-"));
        let text = app.shutdown_within(Duration::from_millis(100)).unwrap();
        assert!(text.contains("did not stop in time"), "{text}");
        assert!(text.contains(&partial.display().to_string()), "{text}");
        assert!(!w.dst.join("a").exists());
        // Let the thread end before the folders go.
        fs::write(&w.gate, "").unwrap();
        let _ = app
            .background
            .tasks
            .rx
            .recv_timeout(Duration::from_secs(10));
    }

    #[test]
    fn files_dropped_on_kura_are_copied_in_the_background() {
        let mut w = world();
        let app = &mut w.app;
        app.switch_pane();
        let _ = app.apply(Command::OfferDrop(vec![w.src.join("a")]));
        let _ = app.apply(Command::DropChoose(crate::drop::DropChoice::Copy));
        assert!(app.background.tasks.active());
        reported(app);
        assert_eq!(
            app.background.tasks.line().unwrap(),
            "Copying 1/1 a  Esc: cancel"
        );
        fs::write(&w.gate, "").unwrap();
        finish(app);
        assert!(w.dst.join("a").exists());
        assert!(
            text(app).starts_with("Copied 1 item(s) to "),
            "{}",
            text(app)
        );
    }

    #[test]
    fn nothing_is_made_or_edited_where_a_copy_writes() {
        let mut w = world();
        let app = &mut w.app;
        // A move of `src` to elsewhere: what is put in it could go with
        // the move's clean-up.
        app.background
            .tasks
            .hold_for_tests(vec![Location::Local(w.src.clone())]);
        let _ = app.apply(Command::MakeDirStart);
        for c in "new".chars() {
            let _ = app.apply(Command::InsertChar(c));
        }
        let _ = app.apply(Command::MakeDirCommit);
        assert!(!w.src.join("new").exists());
        assert_eq!(text(app), "Busy: new is being copied, moved or deleted");
        select(app, "a");
        let _ = app.apply(Command::OpenEditor);
        assert!(app.pending.edit.is_none());
        assert_eq!(text(app), "Busy: a is being copied, moved or deleted");
        // Nor pasted into: a folder being copied into `dst`.
        fs::create_dir(w.dst.join("sub")).unwrap();
        app.right = Pane::new(w.dst.join("sub")).unwrap();
        app.background.tasks = Tasks::default();
        app.background
            .tasks
            .hold_for_tests(vec![Location::Local(w.dst.join("sub"))]);
        let _ = app.apply(Command::CopyToOther);
        assert_eq!(app.background.tasks.count(), 1, "not queued");
        assert_eq!(text(app), "Busy: sub is being copied, moved or deleted");
        // Elsewhere both work.
        app.background.tasks = Tasks::default();
        let _ = app.apply(Command::OpenEditor);
        assert_eq!(app.pending.edit.as_deref(), Some(w.src.join("a").as_path()));
    }

    #[test]
    fn a_paste_is_refused_while_its_host_cannot_tell_what_is_there() {
        let mut w = world();
        let app = &mut w.app;
        // `dst` stands for a host whose connection a copy holds.
        let busy = gate::Gated {
            open: w.gate.clone(),
            busy: Some(w.dst.clone()),
        };
        app.right = Pane::with_fs(Arc::new(busy), Location::Local(w.dst.clone())).unwrap();
        select(app, "a");
        let _ = app.apply(Command::CopyToOther);
        assert!(
            !app.background.tasks.active(),
            "not planned as if `a` were free"
        );
        assert!(!matches!(app.mode, crate::mode::Mode::PasteConflict { .. }));
        assert_eq!(
            text(app),
            "Busy: a copy is using this host; try again when it is done"
        );
    }

    /// A Trash that waits for the gate before taking each entry.
    struct GatedBin {
        open: PathBuf,
        dir: PathBuf,
    }

    impl crate::undo::Bin for GatedBin {
        fn trash(&self, path: &std::path::Path) -> Result<(), String> {
            while !self.open.exists() {
                std::thread::sleep(Duration::from_millis(5));
            }
            fs::create_dir_all(&self.dir).unwrap();
            let to = self.dir.join(path.file_name().unwrap());
            fs::rename(path, to).map_err(|e| e.to_string())
        }
        fn restore(&self, _: &std::path::Path, _: std::time::SystemTime) -> Result<(), String> {
            Err("no".into())
        }
    }

    fn mark(app: &mut App, names: &[&str]) {
        for n in names {
            select(app, n);
            let _ = app.apply(Command::ToggleMark);
        }
    }

    #[test]
    fn the_trash_takes_entries_in_the_background_and_esc_keeps_what_went() {
        let mut w = world();
        let app = &mut w.app;
        app.bin = Arc::new(GatedBin {
            open: w.gate.clone(),
            dir: w.dst.join(".bin"),
        });
        mark(app, &["a", "b"]);
        let _ = app.apply(Command::Delete(crate::delete_confirm::DeleteKind::Normal));
        let _ = app.apply(Command::ConfirmDelete);
        assert!(app.background.tasks.active());
        let start = Instant::now();
        while app.background.tasks.line().unwrap() != "Moving to Trash 1/2 a  Esc: cancel" {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{:?}",
                app.background.tasks.line()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        // What is going to the Trash is in use meanwhile.
        select(app, "b");
        let _ = app.apply(Command::RenameStart);
        assert_eq!(text(app), "Busy: b is being copied, moved or deleted");
        app.mode = crate::mode::Mode::Filer;
        let _ = app.apply(Command::CancelTask);
        fs::write(&w.gate, "").unwrap();
        finish(app);
        assert!(!w.src.join("a").exists());
        assert!(w.src.join("b").exists());
        assert_eq!(text(app), "Move to Trash cancelled (moved 1, failed 0)");
        // What went is recorded, to be put back with `u`.
        assert_eq!(app.undo.len(), 1);
        assert_eq!(app.background.tasks.finished()[0]["job"], "trash");
        assert_eq!(app.background.tasks.finished()[0]["result"], "cancelled");
    }

    #[test]
    fn the_watcher_re_reads_a_pane_a_task_writes_in_at_most_once_a_second() {
        let mut w = world();
        let app = &mut w.app;
        app.bin = Arc::new(GatedBin {
            open: w.gate.clone(),
            dir: w.dst.join(".bin"),
        });
        mark(app, &["a", "b"]);
        let _ = app.apply(Command::Delete(crate::delete_confirm::DeleteKind::Normal));
        let _ = app.apply(Command::ConfirmDelete);
        assert!(app.background.tasks.active());
        let shown = |app: &App, name: &str| app.left.items.iter().any(|e| e.file_name() == name);
        let event = |app: &mut App, name: &str| {
            fs::write(w.src.join(name), "").unwrap();
            app.handle_fs_event(&crate::watch::FsEvent::Changed(vec![w.src.join(name)]));
        };
        event(app, "new1");
        assert!(shown(app, "new1"), "the first change is shown at once");
        event(app, "new2");
        assert!(!shown(app, "new2"), "the next waits");
        assert!(!app.reload_put_off(Instant::now()));
        assert!(app.reload_put_off(Instant::now() + Duration::from_millis(1100)));
        assert!(shown(app, "new2"));
        // Not a pane the task writes in: at once, as usual.
        fs::write(w.dst.join("d1"), "").unwrap();
        app.handle_fs_event(&crate::watch::FsEvent::Changed(vec![w.dst.join("d1")]));
        assert!(app.right.items.iter().any(|e| e.file_name() == "d1"));
        fs::write(&w.gate, "").unwrap();
        finish(app);
    }

    #[test]
    fn a_folder_reached_through_a_link_is_the_same_busy_place() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        fs::create_dir_all(real.join("sub")).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mut tasks = Tasks::default();
        // Written through the link (a name not there yet)...
        tasks.hold_for_tests(vec![Location::Local(link.join("sub/new"))]);
        // ...is busy by its real path, and the other way round.
        assert!(tasks.busy(&Location::Local(real.join("sub")), false));
        assert!(tasks.writes(&Location::Local(real.join("sub/new"))));
        assert!(tasks.inside_writes(&Location::Local(real.join("sub/new/x"))));
        assert!(!tasks.busy(&Location::Local(tmp.path().join("other")), false));
        // A link being deleted keeps its own folder busy, not only where
        // it leads.
        let (p, elsewhere) = (tmp.path().join("p"), tmp.path().join("elsewhere"));
        fs::create_dir_all(&p).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, p.join("l")).unwrap();
        let mut tasks = Tasks::default();
        tasks.hold_for_tests(vec![Location::Local(p.join("l"))]);
        assert!(tasks.busy(&Location::Local(p.clone()), false));
        assert!(tasks.inside_writes(&Location::Local(p.join("l"))));
        assert!(tasks.busy(&Location::Local(elsewhere.clone()), false));
        // A host path is left as it is.
        let host = |p: &str| Location::Remote {
            host: "h".into(),
            path: p.into(),
        };
        assert_eq!(normal(&host("/x/../y")), host("/x/../y"));
    }

    #[test]
    fn deleting_for_good_runs_in_the_background() {
        let mut w = world();
        let app = &mut w.app;
        fs::create_dir(w.src.join("d")).unwrap();
        fs::write(w.src.join("d/slow"), "").unwrap();
        fs::write(w.src.join("d/x"), "").unwrap();
        app.left.refresh().unwrap();
        select(app, "d");
        let _ = app.apply(Command::Delete(
            crate::delete_confirm::DeleteKind::Permanent,
        ));
        let _ = app.apply(Command::ConfirmDelete);
        let start = Instant::now();
        while !app
            .background
            .tasks
            .line()
            .unwrap()
            .starts_with("Deleting ")
        {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{:?}",
                app.background.tasks.line()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        // The event loop goes on: `kura msg state` lists it.
        let state = app.background.tasks.state(&|_| true);
        assert_eq!(state[0]["job"], "delete");
        // Not moved away meanwhile.
        app.right = Pane::new(w.dst.clone()).unwrap();
        let _ = app.apply(Command::MoveToOther);
        assert_eq!(text(app), "Busy: d is being copied, moved or deleted");
        fs::write(&w.gate, "").unwrap();
        finish(app);
        assert!(!w.src.join("d").exists());
        assert_eq!(text(app), "Deleted 1 item(s)");
        assert_eq!(app.undo.len(), 0, "deleting for good is not undone");
    }

    #[test]
    fn contents_are_compared_in_the_background_and_marked_when_done() {
        let mut w = world();
        let app = &mut w.app;
        fs::write(w.dst.join("a"), "A").unwrap();
        fs::write(w.dst.join("b"), "b").unwrap();
        app.right.refresh().unwrap();
        let _ = app.apply(Command::Compare(crate::compare::CompareBy::Contents));
        assert!(app.background.tasks.active());
        let start = Instant::now();
        while !app
            .background
            .tasks
            .line()
            .unwrap()
            .starts_with("Comparing 1/2 a")
        {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{:?}",
                app.background.tasks.line()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.left.marked.is_empty(), "marked when done");
        // A mark the user sets meanwhile stays.
        app.right.marked.insert(w.dst.join("b"));
        fs::write(&w.gate, "").unwrap();
        finish(app);
        assert!(app.right.marked.contains(&w.dst.join("b")));
        assert!(app.left.marked.contains(&w.src.join("a")));
        assert!(
            app.left.marked.contains(&w.src.join("c")),
            "only on the left"
        );
        assert!(!app.left.marked.contains(&w.src.join("b")));
        assert!(app.right.marked.contains(&w.dst.join("a")));

        // A pane gone elsewhere meanwhile: nothing marked.
        fs::remove_file(&w.gate).unwrap();
        app.left.marked.clear();
        app.right.marked.clear();
        let _ = app.apply(Command::Compare(crate::compare::CompareBy::Contents));
        app.right = Pane::new(w.src.clone()).unwrap();
        fs::write(&w.gate, "").unwrap();
        finish(app);
        assert!(app.left.marked.is_empty());
        assert_eq!(
            text(app),
            "Compared, but a pane went elsewhere meanwhile; nothing marked"
        );
    }

    #[test]
    fn a_folder_read_for_a_comparison_is_refused_with_its_own_message() {
        let mut w = world();
        let app = &mut w.app;
        fs::write(w.dst.join("a"), "A").unwrap();
        app.right.refresh().unwrap();
        let _ = app.apply(Command::Compare(crate::compare::CompareBy::Contents));
        assert!(app.background.tasks.active());
        // Deleting from a folder being compared is refused as before, and
        // says why.
        select(app, "a");
        let _ = app.apply(Command::Delete(crate::delete_confirm::DeleteKind::Normal));
        assert!(matches!(app.mode, crate::mode::Mode::Filer));
        assert_eq!(text(app), "Busy: a is being read for a comparison (=)");
        assert!(w.src.join("a").exists());
        let _ = app.apply(Command::MoveToOther);
        assert_eq!(text(app), "Busy: a is being read for a comparison (=)");
        let _ = app.apply(Command::Undo);
        assert_eq!(text(app), "Wait until the comparison (=) finishes");
        // A copy waiting there too: its message, which says more.
        app.background
            .tasks
            .hold_for_tests(vec![Location::Local(w.src.clone())]);
        let _ = app.apply(Command::MoveToOther);
        assert_eq!(text(app), "Busy: a is being copied, moved or deleted");
        let _ = app.apply(Command::Undo);
        assert_eq!(text(app), "Wait until the copy, move or deletion finishes");
        fs::write(&w.gate, "").unwrap();
        finish(app);
    }

    #[test]
    fn a_copy_among_the_entries_says_more_than_the_comparison() {
        let mut w = world();
        let app = &mut w.app;
        fs::write(w.dst.join("a"), "A").unwrap();
        app.right.refresh().unwrap();
        let _ = app.apply(Command::Compare(crate::compare::CompareBy::Contents));
        assert!(app.background.tasks.active());
        // `b` is copied too, `a` only compared.
        app.background
            .tasks
            .hold_for_tests(vec![Location::Local(w.src.join("b"))]);
        for name in ["a", "b"] {
            select(app, name);
            let _ = app.apply(Command::ToggleMark);
        }
        let _ = app.apply(Command::Delete(crate::delete_confirm::DeleteKind::Normal));
        assert!(matches!(app.mode, crate::mode::Mode::Filer));
        assert_eq!(text(app), "Busy: b is being copied, moved or deleted");
        fs::write(&w.gate, "").unwrap();
        finish(app);
    }

    #[test]
    fn busy_text_names_the_comparison() {
        use crate::progress::Job;
        let compare = crate::actions::busy_text("x", Job::Compare);
        assert_eq!(compare.en, "Busy: x is being read for a comparison (=)");
        assert_eq!(compare.ja, "使用中: x は比較（=）のために読んでいる途中");
        for job in [Job::Copy, Job::Move, Job::Delete, Job::Trash] {
            let text = crate::actions::busy_text("x", job);
            assert_eq!(text.en, "Busy: x is being copied, moved or deleted");
        }
    }

    #[test]
    fn marks_stay_when_too_many_copies_wait() {
        let mut w = world();
        let app = &mut w.app;
        for _ in 0..MAX_QUEUED {
            app.background.tasks.hold_for_tests(Vec::new());
        }
        select(app, "a");
        let _ = app.apply(Command::ToggleMark);
        select(app, "b");
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::CopyToOther);
        assert_eq!(
            text(app),
            "Too many copies waiting; try again when some are done"
        );
        assert_eq!(app.left.marked.len(), 2, "kept for another try");
        assert_eq!(app.background.tasks.count(), MAX_QUEUED);
    }

    #[test]
    fn a_name_being_copied_to_is_taken_for_the_next_copy() {
        let mut w = world();
        let app = &mut w.app;
        select(app, "a");
        let _ = app.apply(Command::CopyToOther);
        reported(app);
        // `p` of `a` into `dst`: the name is not on disk yet, but taken.
        let _ = app.apply(Command::Yank);
        app.switch_pane();
        let _ = app.apply(Command::Paste);
        assert!(matches!(app.mode, crate::mode::Mode::PasteConflict { .. }));
        let _ = app.apply(Command::Back);
        fs::write(&w.gate, "").unwrap();
        finish(app);
    }
}
