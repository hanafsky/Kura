//! The free space of the disk each pane is on (#205), shown in the pane's
//! frame.
//!
//! Asked off the event loop (a thread per question, at most one per pane
//! at a time), so that a slow disk or ssh host does not hold it up: when
//! the pane goes to another folder, after a task (a copy) and at `R`, and
//! again every [`LOCAL_EVERY`] on the local disk, [`REMOTE_EVERY`] on an
//! ssh host (only if its server has the `statvfs@openssh.com` extension).
//! A question that fails (a host busy with a copy) keeps what was shown
//! and is asked again later.

use std::io;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::vfs::{Fs, Location};

/// How often the free space of a local disk is asked again.
pub const LOCAL_EVERY: Duration = Duration::from_secs(30);
/// How often the free space of an ssh host is asked again.
pub const REMOTE_EVERY: Duration = Duration::from_secs(120);

/// An answer: for pane `i`, the place asked for and the bytes free
/// (`None`: the backend cannot tell), or that asking failed.
type Answer = (usize, Location, io::Result<Option<u64>>);

/// The free space of both panes ([`crate::app::Background::free_space`]).
pub struct FreeSpace {
    /// Per pane: the place last answered for and its free space.
    known: [Option<(Location, Option<u64>)>; 2],
    /// Per pane: the place last asked for, and when.
    asked: [Option<(Location, Instant)>; 2],
    /// Per pane: the place of a question not answered yet. Moving to
    /// another folder asks again without waiting for it (a disk that does
    /// not answer keeps its thread).
    pending: [Option<Location>; 2],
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
            pending: [None, None],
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
        if self.pending[i].as_ref() == Some(place) {
            return false;
        }
        match &self.asked[i] {
            None => true,
            Some((asked, at)) => {
                let every = match place.local_path() {
                    Some(_) => LOCAL_EVERY,
                    None => REMOTE_EVERY,
                };
                asked != place || now.duration_since(*at) >= every
            }
        }
    }

    /// Ask for the free space of `place` (pane `i`) on `fs`.
    pub fn ask(&mut self, i: usize, fs: Arc<dyn Fs>, place: Location, now: Instant) {
        self.asked[i] = Some((place.clone(), now));
        self.pending[i] = Some(place.clone());
        let tx = self.tx.clone();
        let work = move || {
            let path = place.path().to_path_buf();
            let free = fs.free_space(&path);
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
            self.pending[i] = None;
        }
    }

    /// Keep the answers that came; whether one changed what is shown.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok((i, place, free)) = self.rx.try_recv() {
            if self.pending[i].as_ref() == Some(&place) {
                self.pending[i] = None;
            }
            // An answer for a folder the pane has left since.
            if self.asked[i]
                .as_ref()
                .is_none_or(|(asked, _)| *asked != place)
            {
                continue;
            }
            // Busy or broken: what is shown stays; asked again in a while.
            let Ok(free) = free else {
                continue;
            };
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

    /// Ask again for both panes (`R`, after a task).
    pub fn forget(&mut self) {
        self.asked = [None, None];
    }
}

impl crate::app::App {
    /// Ask for the free space of the panes' disks when due, and keep the
    /// answers. Called in the event loop; whether the screen changed.
    /// With `[general] free_space = false` nothing is asked.
    pub fn poll_free_space(&mut self) -> bool {
        if !self.config_file.settings.free_space() {
            return self.background.free_space.poll();
        }
        let now = Instant::now();
        for (i, pane) in [&self.left, &self.right].into_iter().enumerate() {
            if self.background.free_space.due(i, &pane.location, now) {
                let (fs, place) = (Arc::clone(&pane.fs), pane.location.clone());
                self.background.free_space.ask(i, fs, place, now);
            }
        }
        self.background.free_space.poll()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::LocalFs;
    use std::path::PathBuf;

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
        // Moving on does not wait for it (a disk that does not answer).
        assert!(free.due(0, &Location::Local(tmp.path().join("x")), now));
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
        assert!(!free.due(0, &place, now + LOCAL_EVERY));
        assert!(free.due(0, &place, now + REMOTE_EVERY));
    }

    /// Says `bytes` free, or fails once `fail` is set.
    struct Flaky {
        bytes: u64,
        fail: std::sync::atomic::AtomicBool,
    }

    impl Fs for Flaky {
        fn read_dir_all(
            &self,
            _: &std::path::Path,
        ) -> io::Result<Vec<io::Result<crate::vfs::Entry>>> {
            Ok(Vec::new())
        }
        fn metadata(&self, _: &std::path::Path) -> io::Result<crate::vfs::Metadata> {
            Err(io::ErrorKind::NotFound.into())
        }
        fn symlink_metadata(&self, _: &std::path::Path) -> io::Result<crate::vfs::Metadata> {
            Err(io::ErrorKind::NotFound.into())
        }
        fn canonicalize(&self, p: &std::path::Path) -> io::Result<PathBuf> {
            Ok(p.to_path_buf())
        }
        fn read_link(&self, _: &std::path::Path) -> io::Result<PathBuf> {
            Err(io::ErrorKind::NotFound.into())
        }
        fn symlink(&self, _: &std::path::Path, _: &std::path::Path) -> io::Result<()> {
            Ok(())
        }
        fn create_dir(&self, _: &std::path::Path) -> io::Result<()> {
            Ok(())
        }
        fn remove_file(&self, _: &std::path::Path) -> io::Result<()> {
            Ok(())
        }
        fn remove_dir(&self, _: &std::path::Path) -> io::Result<()> {
            Ok(())
        }
        fn remove_dir_all(&self, _: &std::path::Path) -> io::Result<()> {
            Ok(())
        }
        fn rename(&self, _: &std::path::Path, _: &std::path::Path) -> io::Result<()> {
            Ok(())
        }
        fn open_read(&self, _: &std::path::Path) -> io::Result<Box<dyn io::Read + Send>> {
            Err(io::ErrorKind::NotFound.into())
        }
        fn open_write(&self, _: &std::path::Path) -> io::Result<Box<dyn io::Write + Send>> {
            Err(io::ErrorKind::NotFound.into())
        }
        fn free_space(&self, _: &std::path::Path) -> io::Result<Option<u64>> {
            if self.fail.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(crate::sftp::busy());
            }
            Ok(Some(self.bytes))
        }
    }

    #[test]
    fn a_failed_question_keeps_what_was_shown() {
        let fs = Arc::new(Flaky {
            bytes: 42,
            fail: false.into(),
        });
        let mut free = FreeSpace::default();
        let place = Location::Remote {
            host: "h".into(),
            path: PathBuf::from("/d"),
        };
        let now = Instant::now();
        free.ask(0, Arc::<Flaky>::clone(&fs), place.clone(), now);
        assert!(free.poll());
        assert_eq!(free.of(&place), Some(42));
        fs.fail.store(true, std::sync::atomic::Ordering::Relaxed);
        free.ask(0, fs, place.clone(), now + REMOTE_EVERY);
        assert!(!free.poll());
        assert_eq!(free.of(&place), Some(42));
    }
}
