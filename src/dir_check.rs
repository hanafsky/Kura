//! Whether the local folders of the folder lists (`H`, `B`, `z`) and of
//! `Ctrl-o` / `Ctrl-i` are still there, and going to those folders, off
//! the event loop (#256).
//!
//! A folder on a dead NFS server, an autofs path (`/net/host/...`) or a
//! disk taken out can keep `stat` and `read_dir` from returning, so the
//! event loop never waits for them:
//!
//! - [`DirChecks`] asks whether a folder is there on a thread of its own,
//!   [`MAX_ACTIVE`] at a time; the others wait their turn. A question not
//!   answered within [`CHECK_LIMIT`] shows as "no reply"; its thread is
//!   left to itself, and the folder is not asked about again until it
//!   answers. Every question has a number, and an answer to an older one
//!   (the folder was learned about since) is dropped.
//! - [`DirOpen`] reads the folder chosen in a list (or the one `Ctrl-o` /
//!   `Ctrl-i` goes to) in the background. The pane shows it once it is
//!   read, unless the pane moved meanwhile; `Esc` stops waiting. A read
//!   no longer waited for (`Esc`, the pane moved, another folder chosen)
//!   stops its git, which also has a time limit ([`git::STATUS_LIMIT`]).
//!
//! Folders on an ssh host are not asked about: the host may not be
//! connected, and they are opened as before.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::app::{fs_error_message, App};
use crate::git::{self, GitStatus};
use crate::i18n::{tf, Tr};
use crate::mode::{Mode, PaneType};
use crate::vfs::{Entry, Fs, LocalFs, Location};

/// How long a folder may take to say whether it is there before it shows
/// as "no reply" (and `Ctrl-o` / `Ctrl-i` go past it).
pub const CHECK_LIMIT: Duration = Duration::from_secs(2);

/// Questions asked at the same time, not counting those past
/// [`CHECK_LIMIT`].
pub const MAX_ACTIVE: usize = 8;

/// Threads asking at most, those that never came back included (a dead
/// NFS server keeps them): beyond, the questions wait, showing the last
/// answer (or "checking").
pub const MAX_THREADS: usize = 64;

/// Folders remembered at most; beyond, those answered are forgotten.
const MAX_KNOWN: usize = 4096;

/// An answer younger than this is used without asking again (`Ctrl-o`
/// held down asks once).
const FRESH: Duration = Duration::from_secs(1);

/// Stack of an asking thread: it only calls `stat`.
const STACK: usize = 256 * 1024;

/// Whether a local folder is there, as known now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Presence {
    /// Not asked about (or on an ssh host).
    Unknown,
    /// Asked about for the first time; no answer yet.
    Checking,
    Here,
    Gone,
    /// No answer within [`CHECK_LIMIT`].
    NoReply,
}

impl Presence {
    /// The note after the folder's name in a list, if any.
    pub fn note(self) -> Option<Tr> {
        match self {
            Presence::Gone => Some(Tr::new(" (gone)", " (消えた)")),
            Presence::Checking => Some(Tr::new(" (checking)", " (確かめ中)")),
            Presence::NoReply => Some(Tr::new(" (no reply)", " (応答なし)")),
            Presence::Unknown | Presence::Here => None,
        }
    }

    /// Shown dimmed: it cannot be gone to now.
    pub fn dimmed(self) -> bool {
        matches!(self, Presence::Gone | Presence::NoReply)
    }
}

/// Tells whether a path is a folder (`Path::is_dir` outside tests).
pub type Stat = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// What is known about one folder.
struct Known {
    /// Number of the latest question; only its answer is taken.
    question: u64,
    /// That question is not answered yet.
    asking: bool,
    /// When its thread started (`None`: waiting for one).
    started: Option<Instant>,
    /// The last answer (a folder is there) and when it came.
    answer: Option<(bool, Instant)>,
}

/// An answer: the folder, the number of its question, and whether it is a
/// folder (`None`: the check panicked).
type Answer = (PathBuf, u64, Option<bool>);

/// The folders asked about ([`crate::app::Background::dir_checks`]).
pub struct DirChecks {
    known: HashMap<PathBuf, Known>,
    /// Questions waiting for a thread, oldest first.
    waiting: VecDeque<(PathBuf, u64)>,
    /// Threads not back yet: their question and when they started.
    running: Vec<(u64, Instant)>,
    next: u64,
    /// Last time [`DirChecks::poll`] ran: a question passing its limit
    /// since changes what is shown.
    polled: Instant,
    tx: Sender<Answer>,
    rx: Receiver<Answer>,
    stat: Stat,
    /// [`CHECK_LIMIT`] (tests make it shorter).
    pub limit: Duration,
    /// Ask on threads (off in tests: on the spot).
    pub threaded: bool,
}

impl Default for DirChecks {
    fn default() -> Self {
        DirChecks::with_stat(Arc::new(|p: &Path| p.is_dir()))
    }
}

impl DirChecks {
    /// Asking with `stat` (tests make it slow).
    pub fn with_stat(stat: Stat) -> Self {
        let (tx, rx) = mpsc::channel();
        DirChecks {
            known: HashMap::new(),
            waiting: VecDeque::new(),
            running: Vec::new(),
            next: 0,
            polled: Instant::now(),
            tx,
            rx,
            stat,
            limit: CHECK_LIMIT,
            threaded: !cfg!(test),
        }
    }

    /// Whether the local folder `path` is there, as known at `now`.
    pub fn presence(&self, path: &Path, now: Instant) -> Presence {
        let Some(k) = self.known.get(path) else {
            return Presence::Unknown;
        };
        if k.asking {
            // Waiting for a thread (all of them may be stuck on other
            // folders): the last answer, else "checking".
            let late = k
                .started
                .is_some_and(|started| now.saturating_duration_since(started) >= self.limit);
            if late {
                return Presence::NoReply;
            }
        }
        match k.answer {
            Some((true, _)) => Presence::Here,
            Some((false, _)) => Presence::Gone,
            None if k.asking => Presence::Checking,
            None => Presence::Unknown,
        }
    }

    /// Ask whether `path` is a folder, unless it is being asked already or
    /// was answered just now. Does not wait.
    pub fn ask(&mut self, path: &Path, now: Instant) {
        if let Some(k) = self.known.get(path) {
            let fresh = k
                .answer
                .is_some_and(|(_, at)| now.saturating_duration_since(at) < FRESH);
            if k.asking || fresh {
                return;
            }
        } else if self.known.len() >= MAX_KNOWN {
            self.known.retain(|_, k| k.asking);
            if self.known.len() >= MAX_KNOWN {
                return;
            }
        }
        self.next = self.next.wrapping_add(1);
        let question = self.next;
        let k = self.known.entry(path.to_path_buf()).or_insert(Known {
            question,
            asking: false,
            started: None,
            answer: None,
        });
        k.question = question;
        k.asking = true;
        k.started = None;
        if self.waiting.len() >= MAX_KNOWN {
            let known = &self.known;
            self.waiting
                .retain(|(p, q)| known.get(p).is_some_and(|k| k.asking && k.question == *q));
        }
        self.waiting.push_back((path.to_path_buf(), question));
        self.start(now);
    }

    /// Ask about the local ones of `locations`.
    pub fn ask_all<'a>(&mut self, locations: impl IntoIterator<Item = &'a Location>, now: Instant) {
        for location in locations {
            if let Some(path) = location.local_path() {
                self.ask(path, now);
            }
        }
    }

    /// `path` was found to be a folder or not (reading it): newer than
    /// any answer still on its way, which is dropped.
    pub fn learn(&mut self, path: &Path, here: bool, now: Instant) {
        if !self.known.contains_key(path) && self.known.len() >= MAX_KNOWN {
            self.known.retain(|_, k| k.asking);
        }
        self.next = self.next.wrapping_add(1);
        self.known.insert(
            path.to_path_buf(),
            Known {
                question: self.next,
                asking: false,
                started: None,
                answer: Some((here, now)),
            },
        );
    }

    /// Questions being answered that are not past their limit.
    fn active(&self, now: Instant) -> usize {
        self.running
            .iter()
            .filter(|(_, started)| now.saturating_duration_since(*started) < self.limit)
            .count()
    }

    /// Give waiting questions a thread, as far as there are free ones.
    fn start(&mut self, now: Instant) {
        loop {
            if self.threaded
                && (self.active(now) >= MAX_ACTIVE || self.running.len() >= MAX_THREADS)
            {
                return;
            }
            let Some((path, question)) = self.waiting.pop_front() else {
                return;
            };
            let Some(k) = self
                .known
                .get_mut(&path)
                .filter(|k| k.asking && k.question == question)
            else {
                continue;
            };
            k.started = Some(now);
            let stat = Arc::clone(&self.stat);
            if !self.threaded {
                let here = ask_now(&stat, &path);
                self.take(&path, question, here, now);
                continue;
            }
            let tx = self.tx.clone();
            let thread_path = path.clone();
            let spawned = std::thread::Builder::new()
                .name("kura-dir-check".into())
                .stack_size(STACK)
                .spawn(move || {
                    let here = ask_now(&stat, &thread_path);
                    let _ = tx.send((thread_path, question, here));
                });
            match spawned {
                Ok(_) => self.running.push((question, now)),
                Err(_) => {
                    // Not asked: tried again the next time it is wanted.
                    if let Some(k) = self.known.get_mut(&path) {
                        k.asking = false;
                        k.started = None;
                    }
                    return;
                }
            }
        }
    }

    /// Keep the answer to `question` about `path` if it is the latest
    /// question; whether it was.
    fn take(&mut self, path: &Path, question: u64, here: Option<bool>, now: Instant) -> bool {
        let Some(k) = self
            .known
            .get_mut(path)
            .filter(|k| k.asking && k.question == question)
        else {
            return false;
        };
        k.asking = false;
        k.started = None;
        if let Some(here) = here {
            k.answer = Some((here, now));
        }
        true
    }

    /// Keep the answers that came and start the questions waiting; whether
    /// what is shown changed (an answer, or a question past its limit).
    pub fn poll(&mut self, now: Instant) -> bool {
        let mut changed = false;
        while let Ok((path, question, here)) = self.rx.try_recv() {
            if let Some(i) = self.running.iter().position(|(q, _)| *q == question) {
                self.running.swap_remove(i);
            }
            changed |= self.take(&path, question, here, now);
        }
        self.start(now);
        let before = self.polled;
        changed |= self.running.iter().any(|(_, started)| {
            let due = *started + self.limit;
            due > before && due <= now
        });
        self.polled = now;
        changed
    }

    /// Whether an answer may come soon (the event loop then looks more
    /// often).
    pub fn busy(&self, now: Instant) -> bool {
        self.active(now) > 0 || (!self.waiting.is_empty() && self.running.len() < MAX_THREADS)
    }
}

/// Ask `stat` about `path`; `None` if it panicked.
fn ask_now(stat: &Stat, path: &Path) -> Option<bool> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| stat(path))).ok()
}

/// Reads a folder's entries (the pane's filesystem outside tests).
pub type ReadDir = Arc<dyn Fn(&Path) -> io::Result<Vec<Entry>> + Send + Sync>;

/// Reads a folder's git status, giving up once told to stop
/// ([`git::read_status_until`] outside tests).
pub type ReadStatus = Arc<dyn Fn(&Path, &dyn Fn() -> bool) -> Option<GitStatus> + Send + Sync>;

/// Where a read is, and whether it is still waited for.
struct Stage(AtomicU8);

impl Stage {
    /// Reading the entries.
    const READING: u8 = 0;
    /// Reading the entries; not waited for any more.
    const READING_UNWAITED: u8 = 1;
    /// Running git.
    const GIT: u8 = 2;
    /// git stopped (or not started): not waited for when it was due.
    const GIT_STOPPED: u8 = 3;

    fn swap(&self, from: u8, to: u8) -> bool {
        self.0
            .compare_exchange(from, to, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Not waited for: git stops, or does not start.
    fn cancel(&self) {
        let _ = self.swap(Self::READING, Self::READING_UNWAITED)
            || self.swap(Self::GIT, Self::GIT_STOPPED);
    }

    /// Waited for again: whether its answer will do (its git was not
    /// stopped).
    fn resume(&self) -> bool {
        self.swap(Self::READING_UNWAITED, Self::READING)
            || matches!(self.0.load(Ordering::Acquire), Self::READING | Self::GIT)
    }

    /// The entries are read: whether git may run (it is still waited
    /// for, perhaps again).
    fn start_git(&self) -> bool {
        let mut seen = self.0.load(Ordering::Acquire);
        loop {
            match self.start_git_from(seen) {
                Ok(run) => return run,
                Err(now) => seen = now,
            }
        }
    }

    /// One try of [`Stage::start_git`], `seen` being the stage last seen:
    /// `Err` with the stage now if it changed meanwhile (chosen again or
    /// left), to be tried again.
    fn start_git_from(&self, seen: u8) -> Result<bool, u8> {
        let to = if seen == Self::READING {
            Self::GIT
        } else {
            Self::GIT_STOPPED
        };
        self.0
            .compare_exchange(seen, to, Ordering::AcqRel, Ordering::Acquire)
            .map(|_| to == Self::GIT)
    }

    fn git_stopped(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::GIT_STOPPED
    }
}

/// What reading a folder gave: its entries and its git status.
type Read = io::Result<(Vec<Entry>, Option<GitStatus>)>;

/// Folders read at the same time at most, those that never came back
/// included (a dead NFS server keeps them).
pub const MAX_READS: usize = 8;

/// A folder being read on a thread of its own.
struct Reading {
    path: PathBuf,
    rx: Receiver<Read>,
    /// Whether it is still waited for; a read whose git was stopped is
    /// not used again (its folder chosen again is read anew).
    stage: Arc<Stage>,
}

/// A local folder waiting to be shown in the active pane.
struct Opening {
    /// The pane (`true`: the left one) and where it was: the folder, the
    /// history's revision and its current entry. If any of them changed
    /// meanwhile, the folder read is not shown.
    left: bool,
    from: Location,
    revision: u64,
    index: usize,
    location: Location,
    fs: Arc<dyn Fs>,
    /// The history entry it is (made the current one when shown).
    history: Option<usize>,
    /// `Ctrl-o` / `Ctrl-i` asked for it (`n` and back): if it is gone, the
    /// step is taken again without it.
    step: Option<(usize, bool)>,
    /// An AI asked for it (`kura msg do <action>`).
    agent: Option<AgentGo>,
    name: String,
}

/// A request of an AI that moves a pane (`kura msg do history_back`).
#[derive(Clone, Debug)]
pub struct AgentGo {
    /// What it asked, for the AI log.
    pub op: String,
    /// The folders the AI guard allowed for it; another one it ends up
    /// going to (one found gone was gone past) is checked first
    /// ([`App::agent_may_go`]).
    pub checked: Vec<Location>,
}

/// The folder waiting to be shown, and the folders being read
/// ([`crate::app::Background::dir_open`]).
pub struct DirOpen {
    opening: Option<Opening>,
    /// Reads not finished, also of folders no longer waited for; a folder
    /// read already is not read again on another thread.
    reads: Vec<Reading>,
    /// Set while a request of an AI runs: the folders it goes to are
    /// checked by the AI guard ([`App::agent_may_go`]) and what they show.
    pub agent: Option<AgentGo>,
    /// Reads instead of the pane's filesystem (tests make it slow).
    pub read: Option<ReadDir>,
    /// Reads the git status instead of `git` (tests use a fake one).
    pub status: Option<ReadStatus>,
    /// Read on a thread of its own (off in tests: on the spot).
    pub threaded: bool,
}

impl Default for DirOpen {
    fn default() -> Self {
        DirOpen {
            opening: None,
            reads: Vec::new(),
            agent: None,
            read: None,
            status: None,
            threaded: !cfg!(test),
        }
    }
}

impl DirOpen {
    /// Whether a folder is waited for.
    pub fn active(&self) -> bool {
        self.opening.is_some()
    }

    /// The status line while waiting.
    pub fn line(&self) -> Option<String> {
        let name = &self.opening.as_ref()?.name;
        Some(tf!(
            "Opening {name}…  Esc: cancel",
            "{name} を開いている…  Esc: 止める"
        ))
    }

    /// The history entry waited for in the pane (`left`): `Ctrl-o` /
    /// `Ctrl-i` pressed again step on from there.
    pub fn history_target(&self, left: bool) -> Option<usize> {
        self.opening
            .as_ref()
            .filter(|o| o.left == left)
            .and_then(|o| o.history)
    }
}

impl App {
    /// Whether `location` is there, as known now (ssh hosts: unknown).
    pub fn dir_presence(&self, location: &Location, now: Instant) -> Presence {
        match location {
            Location::Local(path) => self.background.dir_checks.presence(path, now),
            _ => Presence::Unknown,
        }
    }

    /// Whether `Ctrl-o` / `Ctrl-i` go past `location`: it is gone, or it
    /// did not answer.
    pub fn dir_skipped(&self, location: &Location, now: Instant) -> bool {
        matches!(
            self.dir_presence(location, now),
            Presence::Gone | Presence::NoReply
        )
    }

    /// Show the local folder `location` in the active pane once it is read
    /// in the background (at once in tests). `history`: the entry of the
    /// pane's history it is; `step`: the `Ctrl-o` / `Ctrl-i` asked for it.
    pub fn open_dir_later(
        &mut self,
        location: Location,
        history: Option<usize>,
        step: Option<(usize, bool)>,
    ) {
        let pane = self.current_pane();
        // The pane's own filesystem when it is local (or in a local
        // archive: the disk it is on), else the local disk.
        let fs: Arc<dyn Fs> = match &pane.location {
            Location::Local(_) => Arc::clone(&pane.fs),
            Location::Archive { outer, .. } if outer.host().is_none() => {
                pane.fs.archive_base().unwrap_or_else(|| Arc::new(LocalFs))
            }
            _ => Arc::new(LocalFs),
        };
        let path = location.path().to_path_buf();
        let name = crate::archive::shown(&crate::history::location_label(&location, &self.homes));
        self.background.dir_open.opening = Some(Opening {
            left: self.active == PaneType::Left,
            from: pane.location.clone(),
            revision: pane.history.revision(),
            index: pane.history.index(),
            location,
            fs: Arc::clone(&fs),
            history,
            step,
            agent: self.background.dir_open.agent.clone(),
            name: name.clone(),
        });
        // The reads of other folders are not waited for any more.
        self.cancel_unwaited_reads();
        // Read already (a folder that did not answer, chosen again): its
        // answer is waited for, on no other thread, unless its git was
        // stopped (the entries came: the folder answers).
        if self
            .background
            .dir_open
            .reads
            .iter()
            .any(|r| r.path == path && r.stage.resume())
        {
            return;
        }
        if self.background.dir_open.threaded && self.background.dir_open.reads.len() >= MAX_READS {
            self.background.dir_open.opening = None;
            self.notify_error(tf!(
                "Cannot open {name}: too many folders are not answering",
                "{name} を開けない: 応答しないフォルダが多すぎる"
            ));
            return;
        }
        let (tx, rx) = mpsc::channel();
        let stage = Arc::new(Stage(AtomicU8::new(Stage::READING)));
        self.background.dir_open.reads.push(Reading {
            path: path.clone(),
            rx,
            stage: Arc::clone(&stage),
        });
        let stage_kept = Arc::clone(&stage);
        let read = self.background.dir_open.read.clone();
        let status = self.background.dir_open.status.clone();
        let thread_path = path.clone();
        let work = move || {
            let path = thread_path;
            let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let entries = match &read {
                    Some(read) => read(&path)?,
                    None => fs.read_dir(&path)?,
                };
                let stopped = || stage.git_stopped();
                let git = match &status {
                    _ if !stage.start_git() => None,
                    Some(status) => status(&path, &stopped),
                    None => git::read_status_until(&path, &stopped),
                };
                Ok((entries, git))
            }))
            .unwrap_or_else(|_| Err(io::Error::other("the folder could not be read")));
            let _ = tx.send(got);
        };
        if !self.background.dir_open.threaded {
            work();
            self.poll_dir_open();
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("kura-dir-open".into())
            .spawn(work);
        if let Err(e) = spawned {
            self.background
                .dir_open
                .reads
                .retain(|r| !Arc::ptr_eq(&r.stage, &stage_kept));
            self.background.dir_open.opening = None;
            self.notify_error(fs_error_message(&e, &path));
        }
    }

    /// The reads that finished: the one waited for, if it is among them.
    fn finished_reads(&mut self) -> Option<Read> {
        let waited = self
            .background
            .dir_open
            .opening
            .as_ref()
            .map(|o| o.location.path().to_path_buf());
        let mut got = None;
        self.background.dir_open.reads.retain(|r| {
            let read = match r.rx.try_recv() {
                Ok(read) => read,
                Err(mpsc::TryRecvError::Empty) => return true,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err(io::Error::other("the folder could not be read"))
                }
            };
            // A read whose git was stopped is not the one waited for: the
            // folder chosen again is read anew.
            if waited.as_deref() == Some(r.path.as_path()) && !r.stage.git_stopped() {
                got = Some(read);
            }
            false
        });
        got
    }

    /// Show the folder read meanwhile, if the active pane is still where
    /// it was; whether the screen changed.
    fn poll_dir_open(&mut self) -> bool {
        let got = self.finished_reads();
        let Some(o) = &self.background.dir_open.opening else {
            return false;
        };
        let pane = self.current_pane();
        let moved = o.left != (self.active == PaneType::Left)
            || pane.location != o.from
            || pane.history.revision() != o.revision
            || pane.history.index() != o.index;
        if moved {
            // Went elsewhere meanwhile: what is read is not shown.
            let name = o.name.clone();
            self.background.dir_open.opening = None;
            self.cancel_unwaited_reads();
            self.notify_info(tf!(
                "Did not open {name}: the pane moved meanwhile",
                "{name} を開かなかった: その間にペインが動いた"
            ));
            return true;
        }
        let Some(got) = got else {
            return false;
        };
        let Some(o) = self.background.dir_open.opening.take() else {
            return false;
        };
        let path = o.location.path().to_path_buf();
        let now = Instant::now();
        match got {
            Ok((entries, git)) => {
                self.background.dir_checks.learn(&path, true, now);
                // A dialog or list was opened meanwhile: not taken from
                // under it.
                if !matches!(self.mode, Mode::Filer) {
                    let name = &o.name;
                    self.notify_info(tf!(
                        "{name} can be opened now",
                        "{name} を開けるようになった"
                    ));
                    return true;
                }
                let pane = self.current_pane_mut();
                // Moved first, so that showing it does not record it
                // again (and drop the newer entries).
                if let Some(i) = o.history {
                    pane.history.set_index(i);
                }
                pane.show_read(o.fs, o.location, entries, git);
                // The cursor is on another entry now: the preview may
                // show it to an AI only if it may use it.
                if let Some(agent) = &o.agent {
                    let _ = self.check_shown(&agent.op);
                }
            }
            Err(e) => {
                let gone = matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                );
                if gone {
                    self.background.dir_checks.learn(&path, false, now);
                }
                match o.step {
                    // `Ctrl-o` / `Ctrl-i` skip it, as one known to be gone;
                    // for an AI, the folder gone to instead is checked.
                    Some((n, back)) if gone => {
                        let before =
                            std::mem::replace(&mut self.background.dir_open.agent, o.agent);
                        self.history_step(n, back);
                        self.background.dir_open.agent = before;
                    }
                    _ => self.notify_error(fs_error_message(&e, &path)),
                }
            }
        }
        true
    }

    /// Keep the answers about the folders and show a folder read
    /// meanwhile. Called in the event loop; whether the screen changed.
    pub fn poll_dirs(&mut self) -> bool {
        let checked = self.background.dir_checks.poll(Instant::now());
        // Only a list shows the answers.
        let shown = checked && matches!(self.mode, Mode::Dirs { .. });
        self.poll_dir_open() || shown
    }

    /// `Esc`: stop waiting for a folder to be read; whether one was.
    pub fn cancel_dir_open(&mut self) -> bool {
        let Some(o) = self.background.dir_open.opening.take() else {
            return false;
        };
        let name = o.name;
        self.cancel_unwaited_reads();
        self.notify_info(tf!("Stopped opening {name}", "{name} を開くのを止めた"));
        true
    }

    /// Stop the git of the reads not waited for.
    fn cancel_unwaited_reads(&self) {
        let waited = self
            .background
            .dir_open
            .opening
            .as_ref()
            .map(|o| o.location.path());
        for r in &self.background.dir_open.reads {
            if waited != Some(r.path.as_path()) {
                r.stage.cancel();
            }
        }
    }
}

#[cfg(test)]
mod tests;
