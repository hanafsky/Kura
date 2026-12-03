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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::app::{App, MessageLevel};
use crate::i18n::{tf, Tr};
use crate::ipc::Responder;
use crate::paste::PasteReport;
use crate::progress::{Job, Progress, Status};
use crate::vfs::Location;

/// Tasks that may wait in line behind the running one.
pub const MAX_QUEUED: usize = 16;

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
    "Wait until the copy or move finishes",
    "コピー・移動が終わるまで待つ",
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
    fn update(&mut self, s: &Status) -> bool {
        if let Ok(mut now) = self.now.lock() {
            now.job = Some(s.job);
            now.item = s.item;
            now.items = s.items;
            now.done = s.done;
            now.total = s.total;
            now.sized = s.sized;
            if now.name != s.name {
                now.name = s.name.to_string();
            }
        }
        !self.cancel.load(Ordering::SeqCst)
    }
}

/// What a worker gives back.
pub enum Outcome {
    Paste(PasteReport),
    /// The worker panicked: nothing is known of what it did.
    Panicked,
}

/// The work of a task, run on its thread with the progress to report to.
pub type Work = Box<dyn FnOnce(&mut dyn Progress) -> Outcome + Send>;

/// What the event loop does once a task is done (made when it is queued).
pub enum After {
    Paste(crate::actions::PasteDone),
}

/// The places a task reads and writes.
#[derive(Clone, Debug, Default)]
pub struct Touches {
    /// Read only (what is copied).
    pub reads: Vec<Location>,
    /// Written or removed (where copies go, what is moved).
    pub writes: Vec<Location>,
}

/// Whether one place is the other or contains it (on the same host).
pub fn overlaps(a: &Location, b: &Location) -> bool {
    a.host() == b.host() && (a.path().starts_with(b.path()) || b.path().starts_with(a.path()))
}

/// A copy or move, queued or running.
pub struct Task {
    pub id: u64,
    /// [`Job::Copy`] or [`Job::Move`].
    pub job: Job,
    /// The entries to copy or move.
    pub items: usize,
    pub touches: Touches,
    after: Option<After>,
    work: Option<Work>,
    /// An AI waiting for the result, answered by the time given at the
    /// latest ([`REPLY_AFTER`]).
    reply: Option<(Responder, Instant)>,
}

struct Running {
    task: Task,
    now: Arc<Mutex<Snapshot>>,
    cancel: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

/// The running task and those waiting ([`App::tasks`]).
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
        }
    }
}

impl Tasks {
    /// A task to queue with [`App::queue_task`].
    pub fn task(
        &mut self,
        job: Job,
        items: usize,
        touches: Touches,
        after: After,
        work: Work,
    ) -> Task {
        self.next_id += 1;
        Task {
            id: self.next_id,
            job,
            items,
            touches,
            after: Some(after),
            work: Some(work),
            reply: None,
        }
    }

    /// Make a task wait that never starts (tests of what is refused
    /// meanwhile).
    #[cfg(test)]
    pub fn hold_for_tests(&mut self) {
        let done = crate::actions::PasteDone::for_tests();
        let task = self.task(
            Job::Copy,
            1,
            Touches::default(),
            After::Paste(done),
            Box::new(|_| Outcome::Panicked),
        );
        self.queue.push_back(task);
    }

    /// The id the next task gets is above this one.
    pub fn last_id(&self) -> u64 {
        self.next_id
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
        self.all().any(|t| {
            let reads = t.touches.reads.iter().filter(|_| writing);
            t.touches
                .writes
                .iter()
                .chain(reads)
                .any(|p| overlaps(p, place))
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
        self.all().any(|t| t.touches.writes.contains(place))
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
        let moving = task.job == Job::Move;
        let mut line = if running.cancel.load(Ordering::SeqCst) {
            match moving {
                true => Tr::new("Cancelling the move…", "移動を止めている…")
                    .get()
                    .to_string(),
                false => Tr::new("Cancelling the copy…", "コピーを止めている…")
                    .get()
                    .to_string(),
            }
        } else {
            let now = running.now.lock().map(|s| s.clone()).unwrap_or_default();
            match now.status() {
                Some(status) => crate::progress::text(&status),
                None => {
                    let n = task.items;
                    match moving {
                        true => tf!(
                            "Moving {n} item(s)…  Esc: cancel",
                            "{n} 件を移動中…  Esc: 止める"
                        ),
                        false => tf!(
                            "Copying {n} item(s)…  Esc: cancel",
                            "{n} 件をコピー中…  Esc: 止める"
                        ),
                    }
                }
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
            let job = match task.job {
                Job::Move => "move",
                _ => "copy",
            };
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

    /// Keep `responder` with the first task queued after `since` (by the
    /// request being answered), to answer once it is done or at `by`;
    /// given back when there is none.
    pub fn hold_reply(
        &mut self,
        since: u64,
        responder: Responder,
        by: Instant,
    ) -> Option<Responder> {
        let task = match &mut self.running {
            Some(r) if r.task.id > since => Some(&mut r.task),
            _ => None,
        };
        let task = task.or_else(|| self.queue.iter_mut().find(|t| t.id > since));
        match task {
            Some(task) => {
                task.reply = Some((responder, by));
                None
            }
            None => Some(responder),
        }
    }

    /// Answer every AI waiting for a task now: the event loop is about to
    /// hand the terminal over (the editor, `ssh`) and cannot answer later
    /// in time.
    pub fn answer_all_now(&mut self) {
        self.answer_overdue(Instant::now() + Duration::from_secs(24 * 3600));
    }

    /// Answer the AIs whose time is up at `now`: the task still runs (or
    /// waits).
    fn answer_overdue(&mut self, now: Instant) {
        let running = self.running.as_mut().map(|r| (&mut r.task, "running"));
        let queued = self.queue.iter_mut().map(|t| (t, "queued"));
        for (task, state) in running.into_iter().chain(queued) {
            if !task.reply.as_ref().is_some_and(|(_, by)| now >= *by) {
                continue;
            }
            let Some((responder, _)) = task.reply.take() else {
                continue;
            };
            let (n, id) = (task.items, task.id);
            let verb = match task.job {
                Job::Move => "Moving",
                _ => "Copying",
            };
            let mut data = Map::new();
            data.insert("task".into(), json!({ "id": id, "state": state }));
            let text = format!(
                "{verb} {n} item(s) in the background (task {id}); `kura msg state` lists it under tasks until it is done"
            );
            data.insert("message".into(), Value::String(text));
            responder.send(Ok(data));
        }
    }
}

impl App {
    /// Queue `task` and start it if none runs. Refused (with a message)
    /// when too many wait.
    pub fn queue_task(&mut self, task: Task) {
        if self.tasks.queue.len() >= MAX_QUEUED {
            self.notify_error(Tr::new(
                "Too many copies waiting; try again when some are done",
                "待っているコピーが多すぎる。いくつか終わってからもう一度",
            ));
            return;
        }
        self.tasks.queue.push_back(task);
        self.start_tasks();
    }

    /// Start the next waiting task while none runs. Without threads (tests)
    /// each runs to its end at once.
    fn start_tasks(&mut self) {
        while self.tasks.running.is_none() {
            let Some(mut task) = self.tasks.queue.pop_front() else {
                return;
            };
            let Some(work) = task.work.take() else {
                continue;
            };
            if !self.tasks.threaded {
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
            let (tx, id, flag) = (self.tasks.tx.clone(), task.id, Arc::clone(&cancel));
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
                    self.tasks.running = Some(Running {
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
        let mut changed = self.tasks.running.is_some();
        while let Ok((id, outcome)) = self.tasks.rx.try_recv() {
            self.end_running(id, outcome);
            changed = true;
        }
        self.tasks.answer_overdue(Instant::now());
        changed
    }

    /// The running task `id` gave `outcome`: finish it, start the next.
    fn end_running(&mut self, id: u64, outcome: Outcome) {
        let running = match self.tasks.running.take() {
            Some(r) if r.task.id == id => r,
            other => {
                self.tasks.running = other;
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
        match (task.after.take(), outcome) {
            (Some(After::Paste(done)), Outcome::Paste(report)) => {
                crate::actions::finish_paste(self, done, report)
            }
            _ => self.notify_error(Tr::new(
                "The copy stopped unexpectedly; re-read the folders (R) to see what was done",
                "コピーが予期せず止まった。何が済んだかはフォルダを読み直して（R）確かめる",
            )),
        }
        if let Some((responder, _)) = task.reply.take() {
            // A refusal of another request meanwhile is not this one's.
            self.last_refusal = None;
            responder.send(self.message_outcome());
        }
        // A preview held while the copy used its host.
        self.sync_text_preview();
        // Hidden by the progress of the next task, so shown after it.
        let more = !self.tasks.queue.is_empty();
        self.tasks.last_done = self
            .message
            .as_ref()
            .filter(|m| more && m.level == MessageLevel::Info)
            .map(|m| m.text.clone());
    }

    /// `Esc` in the file list: cancel the running task. What was copied
    /// stays (and is recorded); the tasks waiting go on.
    pub fn cancel_task(&mut self) {
        self.tasks.cancel();
    }

    /// kura quits: drop the tasks waiting, cancel the running one and
    /// wait a little for it to stop, so that what it did is recorded.
    /// Whether it stopped in time (nothing ran is stopped too).
    pub fn shutdown_tasks(&mut self) -> bool {
        self.tasks.queue.clear();
        let Some(running) = self.tasks.running.as_ref() else {
            return true;
        };
        running.cancel.store(true, Ordering::SeqCst);
        let id = running.task.id;
        match self.tasks.rx.recv_timeout(QUIT_WAIT) {
            Ok((done, outcome)) if done == id => {
                self.end_running(id, outcome);
                true
            }
            _ => false,
        }
    }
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
        fn remove_file(&self, p: &Path) -> io::Result<()> {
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
    use std::path::PathBuf;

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
        let done = crate::actions::PasteDone::for_tests();
        let task = tasks.task(
            job,
            1,
            touches,
            After::Paste(done),
            Box::new(|_| Outcome::Panicked),
        );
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
        }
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
    fn an_ai_is_answered_when_its_time_is_up() {
        let mut tasks = Tasks::default();
        let before = tasks.last_id();
        let (responder, answer) = Responder::channel();
        // No task was queued by the request: the responder comes back.
        let responder = tasks.hold_reply(before, responder, Instant::now()).unwrap();
        queued(&mut tasks, Job::Copy, vec![], vec![]);
        let at = Instant::now() + REPLY_AFTER;
        assert!(tasks.hold_reply(before, responder, at).is_none());
        tasks.answer_overdue(at - Duration::from_millis(1));
        assert!(answer.try_recv().is_err(), "not yet");
        tasks.answer_overdue(at);
        let data = answer.try_recv().unwrap().unwrap();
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
    use std::path::PathBuf;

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
        let fs: Arc<dyn crate::vfs::Fs> = Arc::new(gate::Gated { open: gate.clone() });
        let picker = ratatui_image::picker::Picker::halfblocks();
        let mut app = App::with_panes(picker, src.clone(), dst.clone(), root.clone()).unwrap();
        app.left = Pane::with_fs(fs.clone(), Location::Local(src.clone())).unwrap();
        app.right = Pane::with_fs(fs, Location::Local(dst.clone())).unwrap();
        app.tasks.threaded = true;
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
        while app.tasks.active() {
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
        assert!(app.tasks.active());
        reported(app);
        assert_eq!(app.tasks.line().unwrap(), "Copying 1/2 a  Esc: cancel");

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
        assert_eq!(text(app), "Busy: a is being copied or moved");
        let _ = app.apply(Command::MoveToOther);
        assert_eq!(text(app), "Busy: a is being copied or moved");
        let _ = app.apply(Command::RenameStart);
        assert!(matches!(app.mode, crate::mode::Mode::Filer));
        let _ = app.apply(Command::Undo);
        assert_eq!(text(app), "Wait until the copy or move finishes");
        // `c` is untouched, and copying from what is read is fine: queued.
        select(app, "c");
        let _ = app.apply(Command::CopyToOther);
        assert_eq!(app.tasks.count(), 2);
        assert!(app.tasks.line().unwrap().ends_with("(+1 queued)"));

        // `Esc` in the file list cancels the running copy at its next
        // file; `a` is done by then, `b` is not copied. The one waiting
        // goes on.
        let mut keys = crate::input::KeyState::new(app.keymap.clone());
        let esc = crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Esc);
        let cmd = keys.translate(&app.mode, esc).unwrap();
        assert_eq!(cmd, Command::CancelTask);
        let _ = app.apply(cmd);
        assert!(app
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
        app.handle_incoming(request.clone(), responder);
        assert!(answer.try_recv().is_err(), "held while it runs");
        app.tasks.answer_overdue(Instant::now() + REPLY_AFTER);
        let data = answer.try_recv().unwrap().unwrap();
        assert_eq!(data["task"], json!({"id": 1, "state": "running"}));
        assert!(data["message"]
            .as_str()
            .unwrap()
            .starts_with("Copying 1 item(s) in the background"));
        fs::write(&w.gate, "").unwrap();
        finish(app);
        assert!(w.dst.join("a").exists());

        // Done within the time: the answer is the result, as before.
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
        assert!(app.shutdown_tasks());
        opener.join().unwrap();
        assert!(!app.tasks.active());
        assert!(w.dst.join("a").exists());
        assert!(!w.dst.join("b").exists());
        assert_eq!(app.undo.len(), 1);
    }

    #[test]
    fn files_dropped_on_kura_are_copied_in_the_background() {
        let mut w = world();
        let app = &mut w.app;
        app.switch_pane();
        let _ = app.apply(Command::OfferDrop(vec![w.src.join("a")]));
        let _ = app.apply(Command::DropChoose(crate::drop::DropChoice::Copy));
        assert!(app.tasks.active());
        reported(app);
        assert_eq!(app.tasks.line().unwrap(), "Copying 1/1 a  Esc: cancel");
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
