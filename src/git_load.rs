//! The git status of a pane's folder, read off the event loop (#267).
//!
//! A pane lists its folder at once and gets the git marks and the branch
//! once git answers. Each pane has one [`GitLoad`]:
//!
//! - At most one git is waited for in a pane. Asked again for the same
//!   folder while it runs (a refresh, the watcher), it is not stopped:
//!   it runs once more after it ends, so that a git slower than the
//!   refreshes still gives its marks. Asked for another folder, it is
//!   stopped (with its process group, [`git::read_status_until`]) and
//!   not waited for: the new one starts at once.
//! - Every answer carries the epoch of the folder it was asked for: the
//!   pane going elsewhere ([`GitLoad::forget`]) drops what comes later.
//! - Threads running git (those stopped but not ended included: a git
//!   stuck on a dead NFS server may not die) are [`MAX_THREADS`] at
//!   most, for all the panes; beyond, the read waits for one to end.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use crate::dir_check::ReadStatus;
use crate::git::{self, GitStatus};

/// git threads not ended at most, for all the panes.
pub const MAX_THREADS: usize = 8;

/// A git running longer than this shows in the status line (and `Esc`
/// stops it); a quicker one does not, so that refreshes do not flicker.
pub const SLOW: Duration = Duration::from_secs(1);

/// git threads not ended, for all the panes.
static LIVE: LazyLock<Arc<AtomicUsize>> = LazyLock::new(|| Arc::new(AtomicUsize::new(0)));

/// A git status come for the folder a pane shows (`None`: it is not in
/// a repository, or git failed or ran out of time).
pub struct Came(pub Option<GitStatus>);

/// The git running for a pane.
struct Running {
    epoch: u64,
    path: PathBuf,
    started: Instant,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Option<GitStatus>>,
}

/// Lowers the count of live threads when a git thread ends.
struct Live(Arc<AtomicUsize>);

impl Drop for Live {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The git status of one pane's folder, read in the background.
pub struct GitLoad {
    /// Bumped when the pane shows another folder: answers asked for
    /// before are dropped.
    epoch: u64,
    running: Option<Running>,
    /// A read wanted and not started (one runs for the same folder, or
    /// there are no threads to spare).
    want: Option<PathBuf>,
    /// Threads running git, for all the panes ([`MAX_THREADS`]).
    live: Arc<AtomicUsize>,
    /// Reads the git status instead of `git` (tests use a fake one).
    pub read: Option<ReadStatus>,
    /// Read on a thread of its own (off in tests: on the spot).
    pub threaded: bool,
}

impl Default for GitLoad {
    fn default() -> Self {
        GitLoad {
            epoch: 0,
            running: None,
            want: None,
            live: Arc::clone(&LIVE),
            read: None,
            threaded: !cfg!(test),
        }
    }
}

impl Drop for GitLoad {
    fn drop(&mut self) {
        self.stop();
    }
}

impl GitLoad {
    /// Counting live threads in `live` (tests use their own).
    #[cfg(test)]
    pub fn with_live(live: Arc<AtomicUsize>) -> Self {
        let mut load = GitLoad::default();
        load.live = live;
        load.threaded = true;
        load
    }

    /// Read the git status of `dir` on the spot (with no thread).
    pub fn read_now(&self, dir: &Path) -> Option<GitStatus> {
        let never = || false;
        match &self.read {
            Some(read) => read(dir, &never),
            None => git::read_status_until(dir, &never),
        }
    }

    /// Whether a git status is waited for.
    pub fn pending(&self) -> bool {
        self.running.is_some() || self.want.is_some()
    }

    /// The folder whose git has run longer than [`SLOW`] at `now`.
    pub fn slow(&self, now: Instant) -> Option<&Path> {
        self.running
            .as_ref()
            .filter(|r| now.saturating_duration_since(r.started) >= SLOW)
            .map(|r| r.path.as_path())
    }

    /// The pane shows another folder: what was asked for before is not
    /// waited for, and its git is stopped.
    pub fn forget(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.stop();
    }

    /// Stop waiting (`Esc`): the running git is stopped and nothing more
    /// starts.
    pub fn stop(&mut self) {
        self.want = None;
        self.drop_running();
    }

    /// Stop the running git and let it be: its thread ends on its own
    /// (still counted in [`MAX_THREADS`] until then), and what it brings
    /// is not read.
    fn drop_running(&mut self) {
        if let Some(r) = self.running.take() {
            r.cancel.store(true, Ordering::Release);
        }
    }

    /// Read the git status of `dir`, the folder the pane shows, in the
    /// background. A git running for it already runs to its end, and
    /// once more after; one running for another folder is stopped.
    pub fn request(&mut self, dir: &Path) {
        let same = self
            .running
            .as_ref()
            .is_some_and(|r| r.epoch == self.epoch && r.path == dir);
        if !same {
            self.drop_running();
        }
        self.want = Some(dir.to_path_buf());
        self.start();
    }

    /// Start the read wanted, if no git runs for the pane and a thread
    /// is to spare.
    fn start(&mut self) {
        if self.running.is_some() {
            return;
        }
        let Some(path) = self.want.take() else {
            return;
        };
        // Taken before the thread starts, so that panes asking at the
        // same time do not pass the limit together.
        let mut n = self.live.load(Ordering::Acquire);
        let taken = loop {
            if n >= MAX_THREADS {
                break false;
            }
            match self
                .live
                .compare_exchange(n, n + 1, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => break true,
                Err(now) => n = now,
            }
        };
        if !taken {
            self.want = Some(path);
            return;
        }
        let live = Live(Arc::clone(&self.live));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let read = self.read.clone();
        let flag = Arc::clone(&cancel);
        let dir = path.clone();
        let spawned = std::thread::Builder::new()
            .name("kura-git".into())
            .spawn(move || {
                let _live = live;
                let stopped = || flag.load(Ordering::Acquire);
                let got = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &read {
                    Some(read) => read(&dir, &stopped),
                    None => git::read_status_until(&dir, &stopped),
                }))
                .unwrap_or(None);
                let _ = tx.send(got);
            });
        // Not started (the count was given back with the closure): the
        // status is unknown, as when git fails.
        if spawned.is_ok() {
            self.running = Some(Running {
                epoch: self.epoch,
                path,
                started: Instant::now(),
                cancel,
                rx,
            });
        }
    }

    /// The git status come for the folder the pane shows. Starts the read
    /// wanted next. Called in the event loop.
    pub fn poll(&mut self) -> Option<Came> {
        let mut got = None;
        if let Some(r) = &self.running {
            let answer = match r.rx.try_recv() {
                Ok(answer) => Some(answer),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(None),
            };
            if let Some(answer) = answer {
                // Asked before the pane went elsewhere: not its folder.
                if r.epoch == self.epoch {
                    got = Some(Came(answer));
                }
                self.running = None;
            }
        }
        self.start();
        got
    }
}

#[cfg(test)]
mod tests;
