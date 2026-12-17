//! Narrowing down what `f` found, on a thread of its own: it goes through
//! the names as they come and keeps the best [`MAX_ROWS`] for the list.
//!
//! The thread holds the names only for [`CHUNK`] of them at a time, so
//! that the walk goes on, and looks for a newer query in between. What it
//! finds is put in a [`Slot`], one answer at most, with the number of the
//! query it is for.

use std::collections::BinaryHeap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use super::scan::{lock, text_of, Names, Progress};
use crate::history::DirRow;
use crate::migemo::Search;
use crate::vfs::Location;

/// Rows of the list at most.
pub const MAX_ROWS: usize = 1000;

/// Names looked at before a newer query is looked for.
const CHUNK: usize = 1024;

/// How often the list changes at most while more comes.
const SEND_EVERY: Duration = Duration::from_millis(100);

/// How long to wait for more names.
const WAIT: Duration = Duration::from_millis(30);

/// One word typed.
#[derive(Clone, Debug)]
pub struct Word {
    search: Search,
    /// It has a `/`: matched against the path from the folder searched.
    path: bool,
}

/// A query to narrow the names down by.
#[derive(Clone, Debug)]
pub struct Ask {
    /// Its number; an older one's answer is dropped.
    pub generation: u64,
    words: Vec<Word>,
    /// The words in lower case, of one with a `/` only what is after the
    /// last: what a name is to be like to come first.
    like: Vec<String>,
}

impl Ask {
    /// `query` split at blanks, each word made a search by `search`.
    pub fn new(generation: u64, query: &str, mut search: impl FnMut(&str) -> Search) -> Ask {
        let query = crate::migemo::compose(query);
        Ask {
            generation,
            words: query
                .split_whitespace()
                .map(|w| Word {
                    search: search(w),
                    path: w.contains('/'),
                })
                .collect(),
            like: query
                .split_whitespace()
                .map(|w| w.rsplit('/').next().unwrap_or(w).to_lowercase())
                .filter(|w| !w.is_empty())
                .collect(),
        }
    }

    /// Whether the entry `name` (`lowered`: in lower case) matches every
    /// word, and how well. `path` makes its path, `/` first.
    fn place(&self, name: &str, lowered: &str, path: impl FnOnce() -> String) -> Option<Place> {
        let mut words = self.words.iter();
        let names = words.all(|w| w.path || w.search.is_match_lowered(name, lowered));
        if !names {
            return None;
        }
        if self.words.iter().any(|w| w.path) {
            let path = path();
            let lowered = path.to_lowercase();
            let mut words = self.words.iter().filter(|w| w.path);
            if !words.all(|w| w.search.is_match_lowered(&path, &lowered)) {
                return None;
            }
        }
        Some(match self.like.first() {
            _ if self.like.join(" ") == lowered => Place::Whole,
            Some(first) if lowered.starts_with(first) => Place::Start,
            Some(_) => Place::Inside,
            None => Place::Start,
        })
    }
}

/// How well a name matches, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    /// It is what was typed.
    Whole,
    /// It starts with it.
    Start,
    Inside,
}

/// A match kept for the list. The least comes first: the better match,
/// then the one less deep, then by name.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Hit {
    place: Place,
    depth: u16,
    lowered: String,
    number: usize,
}

/// What the list shows.
#[derive(Debug)]
pub struct Found {
    /// The query it is for.
    pub generation: u64,
    pub rows: Vec<DirRow>,
    /// Matches in all, also those past [`MAX_ROWS`].
    pub matched: usize,
    /// Every name there was then was looked at.
    pub caught_up: bool,
}

/// Where the latest answer waits for the UI.
#[derive(Default)]
pub struct Slot {
    pub found: Mutex<Option<Found>>,
    /// The thread panicked: no answer comes any more.
    pub broken: AtomicBool,
    /// The list was closed: the thread ends.
    pub closed: AtomicBool,
}

/// The query worked on, and how far.
struct Work {
    ask: Ask,
    next: usize,
    matched: usize,
    /// The worst on top.
    best: BinaryHeap<Hit>,
    /// The folder of the entry looked at last, with `/` around.
    folder: (Option<usize>, String),
    since: Instant,
    /// When it was last answered, and whether it had caught up then.
    sent: Option<(Instant, bool)>,
    /// Something was found since.
    news: bool,
}

impl Work {
    fn new(ask: Ask) -> Self {
        Work {
            ask,
            next: 0,
            matched: 0,
            best: BinaryHeap::new(),
            folder: (None, "/".into()),
            since: Instant::now(),
            sent: None,
            news: false,
        }
    }

    /// Look at the next [`CHUNK`] names; whether these were all.
    fn step(&mut self, names: &Names) -> bool {
        let end = names.len().min(self.next.saturating_add(CHUNK));
        let folder = &mut self.folder;
        for i in self.next..end {
            let name = text_of(names.name(i));
            let lowered = name.to_lowercase();
            let path = || {
                let parent = names.parent(i);
                if folder.0 != parent {
                    let text = parent.map_or_else(
                        || "/".into(),
                        |p| format!("/{}/", text_of(names.path(p).as_os_str())),
                    );
                    *folder = (parent, text);
                }
                let end = if names.is_dir(i) { "/" } else { "" };
                format!("{}{name}{end}", folder.1)
            };
            let Some(place) = self.ask.place(&name, &lowered, path) else {
                continue;
            };
            self.matched += 1;
            self.news = true;
            let hit = Hit {
                place,
                depth: names.depth(i),
                lowered,
                number: i,
            };
            if self.best.len() < MAX_ROWS {
                self.best.push(hit);
            } else if let Some(mut worst) = self.best.peek_mut() {
                if hit < *worst {
                    *worst = hit;
                }
            }
        }
        self.next = end;
        end == names.len()
    }

    /// The rows of the best matches under `root`, best first.
    fn rows(&self, names: &Names, root: &Path) -> Vec<DirRow> {
        let mut best: Vec<_> = self
            .best
            .iter()
            .map(|h| (h.place, h.depth, &h.lowered, names.path(h.number), h.number))
            .collect();
        best.sort();
        best.into_iter()
            .map(|(_, _, _, path, number)| DirRow {
                location: Location::Local(root.join(path)),
                is_dir: names.is_dir(number),
            })
            .collect()
    }
}

/// Answer the queries of `asks` until the list is closed.
pub fn run(
    progress: &Progress,
    names: &RwLock<Names>,
    root: &Path,
    asks: &Receiver<Ask>,
    slot: &Arc<Slot>,
) {
    let work = || narrow(progress, names, root, asks, slot);
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).is_err() {
        slot.broken.store(true, Ordering::Relaxed);
    }
}

fn narrow(
    progress: &Progress,
    names: &RwLock<Names>,
    root: &Path,
    asks: &Receiver<Ask>,
    slot: &Slot,
) {
    let Ok(ask) = asks.recv() else {
        return;
    };
    let mut work = Work::new(ask);
    loop {
        // Only the newest query counts.
        loop {
            match asks.try_recv() {
                Ok(ask) => work = Work::new(ask),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        if slot.closed.load(Ordering::Relaxed) {
            return;
        }
        // Looked at first: then every name is there to be read.
        let ended = progress.ended();
        let caught_up = {
            let names = names.read().unwrap_or_else(PoisonError::into_inner);
            let caught_up = work.step(&names);
            let due = match work.sent {
                None => caught_up || (work.news && work.since.elapsed() >= SEND_EVERY),
                Some((at, was)) => {
                    (work.news || was != caught_up)
                        && (at.elapsed() >= SEND_EVERY || (ended && caught_up))
                }
            };
            if due {
                let found = Found {
                    generation: work.ask.generation,
                    rows: work.rows(&names, root),
                    matched: work.matched,
                    caught_up,
                };
                drop(names);
                *lock(&slot.found) = Some(found);
                work.sent = Some((Instant::now(), caught_up));
                work.news = false;
            }
            caught_up
        };
        if !caught_up {
            continue;
        }
        let next = if ended {
            // Nothing comes any more but another query.
            asks.recv().map_err(RecvTimeoutError::from)
        } else {
            asks.recv_timeout(WAIT)
        };
        match next {
            Ok(ask) => work = Work::new(ask),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}
