//! The free space of the disk each pane is on (#205), shown in the pane's
//! frame.
//!
//! Asked off the event loop (a thread per question, at most one per pane
//! at a time), so that a slow disk or ssh host does not hold it up: when
//! the pane goes to another folder, and on the local disk again every
//! [`LOCAL_EVERY`]. An ssh host is asked only when the pane moves (or at
//! `R`), and only if its server has the `statvfs@openssh.com` extension.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::vfs::{Fs, Location};

/// How often the free space of a local disk is asked again.
pub const LOCAL_EVERY: Duration = Duration::from_secs(30);

/// An answer: for pane `i`, the place asked for and the bytes free.
type Answer = (usize, Location, Option<u64>);

/// The free space of both panes ([`crate::app::App::free_space`]).
pub struct FreeSpace {
    /// Per pane: the place last answered for and its free space.
    known: [Option<(Location, Option<u64>)>; 2],
    /// Per pane: the place last asked for, and when.
    asked: [Option<(Location, Instant)>; 2],
    /// Per pane: a question not answered yet.
    pending: [bool; 2],
    tx: Sender<Answer>,
    rx: Receiver<Answer>,
    /// Ask on a thread of its own (off in tests: on the spot).
    pub threaded: bool,
}

impl Default for FreeSpace {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        FreeSpace {
            known: [None, None],
            asked: [None, None],
            pending: [false; 2],
            tx,
            rx,
            threaded: !cfg!(test),
        }
    }
}

impl FreeSpace {
    /// The free space known for `place`.
    pub fn of(&self, place: &Location) -> Option<u64> {
        self.known
            .iter()
            .flatten()
            .find(|(l, _)| l == place)
            .and_then(|(_, free)| *free)
    }

    /// Whether pane `i` showing `place` should be asked about now.
    pub fn due(&self, i: usize, place: &Location, now: Instant) -> bool {
        if self.pending[i] {
            return false;
        }
        match &self.asked[i] {
            None => true,
            Some((asked, at)) => {
                asked != place
                    || (place.local_path().is_some() && now.duration_since(*at) >= LOCAL_EVERY)
            }
        }
    }

    /// Ask for the free space of `place` (pane `i`) on `fs`.
    pub fn ask(&mut self, i: usize, fs: Arc<dyn Fs>, place: Location, now: Instant) {
        self.asked[i] = Some((place.clone(), now));
        self.pending[i] = true;
        let tx = self.tx.clone();
        let work = move || {
            let path: PathBuf = place.path().to_path_buf();
            let free = fs.free_space(&path).ok().flatten();
            let _ = tx.send((i, place, free));
        };
        if !self.threaded {
            work();
            return;
        }
        let spawned = std::thread::Builder::new()
            .name("kura-free-space".into())
            .spawn(work);
        if spawned.is_err() {
            self.pending[i] = false;
        }
    }

    /// Keep the answers that came; whether one changed what is shown.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok((i, place, free)) = self.rx.try_recv() {
            self.pending[i] = false;
            let shown = self.known[i]
                .as_ref()
                .and_then(|(l, f)| (*l == place).then_some(*f));
            if shown != Some(free) {
                changed = true;
            }
            self.known[i] = Some((place, free));
        }
        changed
    }

    /// Ask again for both panes (`R`).
    pub fn forget(&mut self) {
        self.asked = [None, None];
    }
}

impl crate::app::App {
    /// Ask for the free space of the panes' disks when due, and keep the
    /// answers. Called in the event loop; whether the screen changed.
    pub fn poll_free_space(&mut self) -> bool {
        let now = Instant::now();
        for (i, pane) in [&self.left, &self.right].into_iter().enumerate() {
            if self.free_space.due(i, &pane.location, now) {
                let (fs, place) = (pane.fs.clone(), pane.location.clone());
                self.free_space.ask(i, fs, place, now);
            }
        }
        self.free_space.poll()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::LocalFs;

    #[test]
    fn the_local_disk_has_free_space() {
        let tmp = tempfile::tempdir().unwrap();
        let free = LocalFs.free_space(tmp.path()).unwrap();
        assert!(free.is_some_and(|b| b > 0), "{free:?}");
    }

    #[test]
    fn a_backend_that_cannot_tell_shows_nothing() {
        let fs = crate::vfs::mem::MemFs::with(&["/d"], &[]);
        assert_eq!(fs.free_space(std::path::Path::new("/d")).unwrap(), None);
    }

    #[test]
    fn asked_when_the_pane_moves_and_locally_again_after_a_while() {
        let tmp = tempfile::tempdir().unwrap();
        let mut free = FreeSpace::default();
        let here = Location::Local(tmp.path().to_path_buf());
        let now = Instant::now();
        assert!(free.due(0, &here, now));
        free.ask(0, Arc::new(LocalFs), here.clone(), now);
        assert!(!free.due(0, &here, now), "answer not taken yet");
        assert!(free.poll());
        assert!(free.of(&here).is_some());
        assert!(!free.due(0, &here, now));
        assert!(free.due(0, &here, now + LOCAL_EVERY));
        let sub = Location::Local(tmp.path().join("sub"));
        assert!(free.due(0, &sub, now));
        // The other pane is asked on its own.
        assert!(free.due(1, &here, now));
        free.forget();
        assert!(free.due(0, &here, now));
    }

    #[test]
    fn a_host_is_asked_again_only_when_the_pane_moves() {
        let fs = crate::vfs::mem::MemFs::with(&["/d"], &[]);
        let mut free = FreeSpace::default();
        let place = Location::Remote {
            host: "h".into(),
            path: PathBuf::from("/d"),
        };
        let now = Instant::now();
        free.ask(0, fs, place.clone(), now);
        free.poll();
        assert_eq!(free.of(&place), None);
        assert!(!free.due(0, &place, now + LOCAL_EVERY * 10));
    }
}
