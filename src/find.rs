//! `f` (#296): find what is under the active pane's folder by name.
//!
//! The names are read by several threads ([`scan`]) and narrowed down to
//! what is typed by another one ([`narrow`]), so the event loop only takes
//! the rows of the list (`Mode::Dirs` with [`DirListKind::Find`], with
//! the keys of the zoxide list) when they are there. The list fills while
//! the folders are still being read.
//!
//! What was found is kept in memory until another folder is searched:
//! `f` in the same folder shows it at once, `Ctrl-r` searches again.
//! Nothing is written to the disk. Local folders only, and only for the
//! user: no request of an AI opens the list or acts in it
//! ([`crate::agent_msg`]), and a file gone to from it is handed to an
//! agent (`Y`) like any other, through the AI guard.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::app::{fs_error_message, App, Hiding};
use crate::history::{DirListKind, DirRow};
use crate::i18n::{tf, Tr};
use crate::mode::Mode;

mod narrow;
mod scan;

use narrow::{Ask, Found, Slot};
use scan::{Disk, Limits, Scan, Wanted};

/// Threads reading folders at most, for one search.
const MAX_THREADS: usize = 8;

/// Threads of all searches at most, those that never came back (a dead
/// share) included; beyond, no search starts.
const MAX_ALIVE: usize = 64;

/// A walk that found nothing for this long waits for a folder that does
/// not answer.
const STALLED: Duration = Duration::from_secs(3);

/// How often the count of a running walk is drawn.
const DRAW_EVERY: Duration = Duration::from_millis(100);

/// Said of a walk that a limit ended.
const NOT_ALL: Tr = Tr::new(" (not everything: too many)", "（多すぎるので途中まで）");

/// The search for files by name ([`App::find`]).
pub struct Find {
    /// What was typed to narrow the list down.
    pub query: String,
    /// The open list.
    list: Option<List>,
    /// The last walk that ended, for `f` in the same folder.
    kept: Option<Arc<Scan>>,
    /// Number of the latest query; only its answer is shown.
    generation: u64,
    /// Threads reading folders, of all searches.
    alive: Arc<AtomicUsize>,
    disk: Arc<dyn Disk>,
    limits: Limits,
    /// `JULIA_DEPOT_PATH`.
    julia: Option<OsString>,
    /// Leave `~/Library` out (macOS).
    library: bool,
}

impl Default for Find {
    fn default() -> Self {
        Find {
            query: String::new(),
            list: None,
            kept: None,
            generation: 0,
            alive: Arc::default(),
            disk: Arc::new(scan::Local),
            limits: Limits::default(),
            julia: std::env::var_os("JULIA_DEPOT_PATH"),
            library: cfg!(target_os = "macos"),
        }
    }
}

/// The open list: its walk and the thread narrowing it down.
struct List {
    scan: Arc<Scan>,
    asks: Sender<Ask>,
    slot: Arc<Slot>,
    /// The query the rows shown are for.
    answered: u64,
    matched: usize,
    /// `Enter` was pressed before the answer to the latest query came:
    /// its first row is gone to.
    enter: bool,
    /// The latest query was made knowing of names that are not ASCII.
    japanese: bool,
    /// The names are from an earlier `f`.
    earlier: bool,
    /// How far the walk was when last looked at, and since when.
    progress: (usize, Instant),
    drawn: Instant,
}

impl Drop for List {
    /// The thread narrowing down ends, and the walk unless it is done.
    fn drop(&mut self) {
        self.slot.closed.store(true, Ordering::Relaxed);
        if !self.scan.progress.ended() {
            self.scan.stop();
        }
    }
}

impl List {
    fn running(&self) -> bool {
        !self.scan.progress.ended()
    }
}

impl Find {
    /// Whether something may come soon (the event loop then looks more
    /// often).
    pub fn busy(&self) -> bool {
        self.list
            .as_ref()
            .is_some_and(|l| l.running() || l.answered != self.generation)
    }

    /// The folder searched.
    pub fn root(&self) -> Option<&std::path::Path> {
        self.list.as_ref().map(|l| &*l.scan.wanted.root)
    }

    /// Search `wanted`, or use what was found there before.
    fn start(&mut self, wanted: Wanted) -> std::io::Result<()> {
        self.list = None;
        let kept = self.kept.take().filter(|s| s.wanted == wanted);
        let earlier = kept.is_some();
        let scan = match kept {
            Some(scan) => scan,
            None => {
                let threads = std::thread::available_parallelism()
                    .map_or(2, usize::from)
                    .clamp(2, MAX_THREADS);
                if self.alive.load(Ordering::SeqCst) + threads > MAX_ALIVE {
                    return Err(std::io::Error::other(
                        Tr::new(
                            "too many folders are not answering",
                            "応答しないフォルダが多すぎる",
                        )
                        .get(),
                    ));
                }
                Arc::new(Scan::start(
                    wanted,
                    &self.disk,
                    self.limits,
                    threads,
                    &self.alive,
                )?)
            }
        };
        let (asks, rx) = mpsc::channel();
        let slot = Arc::new(Slot::default());
        // Made first: dropped, it stops the walk if no thread starts.
        let list = List {
            asks,
            slot: Arc::clone(&slot),
            answered: 0,
            matched: 0,
            enter: false,
            japanese: false,
            earlier,
            progress: (0, Instant::now()),
            drawn: Instant::now(),
            scan: Arc::clone(&scan),
        };
        std::thread::Builder::new()
            .name("kura-find-narrow".into())
            .spawn(move || {
                let root = &scan.wanted.root;
                narrow::run(&scan.progress, &scan.names, root, &rx, &slot);
            })?;
        self.list = Some(list);
        Ok(())
    }

    /// Close the list; what was found is kept if the walk was done.
    fn close(&mut self) {
        if let Some(list) = self.list.take() {
            if !list.running() {
                self.kept = Some(Arc::clone(&list.scan));
            }
        }
    }

    /// The status line while the list is open: `312,400 found, 48 match`.
    pub fn line(&self) -> Option<String> {
        let list = self.list.as_ref()?;
        let p = &list.scan.progress;
        let get = |n: &AtomicUsize| n.load(Ordering::Relaxed);
        let all = thousands(get(&p.found));
        let mut line = if list.running() {
            tf!("Searching… {all} looked at", "走査中… {all} 件")
        } else {
            tf!("{all} looked at", "走査 {all} 件")
        };
        if p.full() {
            line.push_str(NOT_ALL.get());
        }
        if list.answered == self.generation {
            let n = thousands(list.matched);
            line.push_str(&tf!(", {n} match", "・一致 {n} 件"));
            if list.matched > narrow::MAX_ROWS {
                let shown = thousands(narrow::MAX_ROWS);
                line.push_str(&tf!(" (first {shown} shown)", "（{shown} 件まで表示）"));
            }
        } else {
            line.push_str(Tr::new(", narrowing down…", "・絞り込み中…").get());
        }
        if list.running() && list.progress.1.elapsed() >= STALLED {
            line.push_str(
                Tr::new(
                    "; waiting for a folder that does not answer",
                    "・応答しないフォルダを待っている",
                )
                .get(),
            );
        }
        let n = get(&p.unreadable);
        if n > 0 {
            line.push_str(&tf!("; {n} could not be read", "・{n} 件は読めない"));
        }
        let n = thousands(get(&p.excluded));
        if n != "0" {
            line.push_str(&tf!(
                "; {n} folder(s) left out",
                "・除外したフォルダ {n} 件"
            ));
        }
        let n = get(&p.other_disks);
        if n > 0 {
            line.push_str(&tf!("; {n} on other disks", "・別のディスク {n} 件"));
        }
        let n = get(&p.away);
        if n > 0 {
            line.push_str(&tf!(
                "; {n} only in the cloud",
                "・手元に無いフォルダ {n} 件"
            ));
        }
        if p.hidden.load(Ordering::Relaxed) {
            line.push_str(Tr::new("; not the hidden ones", "・隠しているものは除く").get());
        }
        if list.earlier {
            line.push_str(
                Tr::new(
                    "; as found before (Ctrl-r: again)",
                    "・前に探したときの一覧（Ctrl-r で探し直す）",
                )
                .get(),
            );
        }
        Some(line)
    }
}

/// `312400` as `312,400`.
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

impl App {
    /// Whether the list of `f` is open.
    pub fn finding(&self) -> bool {
        matches!(
            self.mode,
            Mode::Dirs {
                kind: DirListKind::Find,
                ..
            }
        )
    }

    /// `f`: list what is under the active pane's folder.
    pub fn open_find(&mut self) {
        let pane = self.current_pane();
        let Some(root) = pane.local_dir().map(std::path::Path::to_path_buf) else {
            self.notify_info(crate::app::LOCAL_ONLY);
            return;
        };
        let hide = if pane.hiding == Hiding::Nothing {
            Vec::new()
        } else {
            pane.hide.clone()
        };
        let home = self.homes.first().map(PathBuf::as_path);
        let wanted = Wanted {
            root,
            hide_dots: pane.hiding == Hiding::All,
            hide,
            ignore_case: pane.ignores_case(),
            depots: scan::depots(self.find.julia.as_deref(), home),
            libraries: if self.find.library {
                self.homes.clone()
            } else {
                Vec::new()
            },
        };
        self.find.query.clear();
        self.search_names(wanted);
    }

    /// `Ctrl-r` in the list: read the folders again, for the same query.
    pub fn find_again(&mut self) {
        let Some(list) = &self.find.list else {
            return;
        };
        let wanted = list.scan.wanted.clone();
        self.find.close();
        self.find.kept = None;
        self.search_names(wanted);
    }

    /// Open the list of `wanted`.
    fn search_names(&mut self, wanted: Wanted) {
        let root = wanted.root.clone();
        if let Err(e) = self.find.start(wanted) {
            self.mode = Mode::Filer;
            self.notify_error(fs_error_message(&e, &root));
            return;
        }
        self.mode = Mode::Dirs {
            kind: DirListKind::Find,
            items: Vec::new(),
            selected: 0,
        };
        self.ask_names();
    }

    /// A character typed in the list (`c`), or the last one taken back
    /// (`None`).
    pub fn find_edit(&mut self, c: Option<char>) {
        match c {
            Some(c) => self.find.query.push(c),
            None => {
                self.find.query.pop();
            }
        }
        if let Mode::Dirs { selected, .. } = &mut self.mode {
            *selected = 0;
        }
        self.ask_names();
    }

    /// Have the names narrowed down to the query.
    fn ask_names(&mut self) {
        self.find.generation = self.find.generation.wrapping_add(1);
        let generation = self.find.generation;
        let Some(list) = &mut self.find.list else {
            return;
        };
        list.enter = false;
        list.japanese = list.scan.progress.japanese.load(Ordering::Relaxed);
        let japanese = list.japanese;
        let migemo = &mut self.migemo;
        let mut note = None;
        let ask = Ask::new(generation, &self.find.query, |word| {
            let (search, told) = migemo.search(word, japanese);
            note = note.take().or(told);
            search
        });
        // Fails only if the thread is gone, which [`Slot::broken`] tells.
        let _ = list.asks.send(ask);
        if let Some(note) = note {
            self.notify_error(note);
        }
    }

    /// `Enter`: go to the highlighted entry: its folder in the active
    /// pane, the cursor on it. While the list is still for an older query,
    /// once the answer is there.
    pub fn open_found(&mut self) {
        let answered = self.find.list.as_ref().map(|l| l.answered);
        if answered != Some(self.find.generation) {
            if let Some(list) = &mut self.find.list {
                list.enter = true;
            }
            return;
        }
        let Mode::Dirs {
            items, selected, ..
        } = &self.mode
        else {
            return;
        };
        // Nothing to go to: the list stays, to type something else.
        let Some(row) = items.get(*selected) else {
            return;
        };
        let entry = row.location.path().to_path_buf();
        self.close_find();
        self.open_entry_later(entry);
    }

    /// Back to the file list; a walk still running stops.
    pub fn close_find(&mut self) {
        self.find.close();
        self.mode = Mode::Filer;
    }

    /// Take what the threads brought. Called in the event loop; whether
    /// the screen changed.
    pub fn poll_find(&mut self) -> bool {
        if !self.finding() {
            // Left some other way.
            self.find.close();
            return false;
        }
        let now = Instant::now();
        let Some(list) = &mut self.find.list else {
            return false;
        };
        let p = &list.scan.progress;
        if let Some(e) = p.take_failure() {
            let text = fs_error_message(&e, &list.scan.wanted.root);
            self.close_find();
            self.notify_error(text);
            return true;
        }
        if list.slot.broken.load(Ordering::Relaxed) {
            self.close_find();
            self.notify_error(Tr::new(
                "The search stopped unexpectedly",
                "検索が予期せず止まった",
            ));
            return true;
        }
        let far = p
            .found
            .load(Ordering::Relaxed)
            .saturating_add(p.read.load(Ordering::Relaxed));
        if far != list.progress.0 {
            list.progress = (far, now);
        }
        // The first name that is not ASCII came: romaji may mean it.
        let japanese = p.japanese.load(Ordering::Relaxed) && !list.japanese;
        let mut changed = false;
        if list.running() && now.duration_since(list.drawn) >= DRAW_EVERY {
            list.drawn = now;
            changed = true;
        }
        let found = scan::lock(&list.slot.found).take();
        if let Some(found) = found {
            changed |= self.take_found(found);
        }
        if japanese && self.finding() {
            let enter = self.find.list.as_ref().is_some_and(|l| l.enter);
            self.ask_names();
            if let Some(list) = &mut self.find.list {
                list.enter = enter;
            }
        }
        changed
    }

    /// Show `found`, unless it is for an older query.
    fn take_found(&mut self, found: Found) -> bool {
        if found.generation != self.find.generation {
            return false;
        }
        let Some(list) = &mut self.find.list else {
            return false;
        };
        list.answered = found.generation;
        list.matched = found.matched;
        let enter = found.caught_up && std::mem::take(&mut list.enter);
        if let Mode::Dirs {
            items, selected, ..
        } = &mut self.mode
        {
            // On the first row it stays there; else on the entry chosen.
            let at = items.get(*selected).filter(|_| *selected > 0);
            let same = at.and_then(|row: &DirRow| found.rows.iter().position(|r| r == row));
            let last = found.rows.len().saturating_sub(1);
            *selected = same.unwrap_or(*selected).min(last);
            *items = found.rows;
        }
        if enter {
            self.open_found();
        }
        true
    }
}

#[cfg(test)]
mod tests;
