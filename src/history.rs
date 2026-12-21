//! Folder history: each pane remembers the directories it showed (local
//! or on an ssh host), for going back (`Ctrl-o`) and forward (`Ctrl-i` /
//! `Tab`) and for the history list (`H`). Kept in a file across sessions
//! unless turned off; see [`crate::history_file`].
//!
//! The list of directories (`Mode::Dirs`) is generic so that other lists of
//! folders can share its keys and drawing.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use crate::app::{fs_error_message, App};
use crate::i18n::Tr;
use crate::mode::Mode;
use crate::vfs::{Fs, Location};

/// Most directories a pane remembers; the oldest are dropped first.
pub const MAX_HISTORY: usize = 100;

/// The directories a pane visited, oldest first, and where in them the pane
/// is (like a web browser's back / forward). Folders inside an archive are
/// not kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirHistory {
    entries: Vec<Location>,
    index: usize,
    /// Goes up whenever the entries change, so that they are saved again.
    revision: u64,
}

impl DirHistory {
    /// A history holding only the starting directory.
    pub fn new(start: Location) -> Self {
        Self {
            entries: vec![start],
            index: 0,
            revision: 0,
        }
    }

    /// The pane now shows `location`. Nothing changes when it is the
    /// current entry (a refresh, or a move within the history). Otherwise
    /// the entries after the current one are dropped and `location` is
    /// added at the end.
    pub fn record(&mut self, location: &Location) {
        // Inside an archive: not kept (going there reads the archive).
        if self.entries.get(self.index) == Some(location) || location.archive().is_some() {
            return;
        }
        self.entries.truncate(self.index + 1);
        self.entries.push(location.clone());
        if self.entries.len() > MAX_HISTORY {
            let extra = self.entries.len() - MAX_HISTORY;
            self.entries.drain(..extra);
        }
        self.index = self.entries.len() - 1;
        self.revision = self.revision.wrapping_add(1);
    }

    /// Put `older` (from an earlier session, oldest first) before the
    /// entries, as if visited before them. A folder in `older` more than
    /// once, or also among the entries, is kept at its newest place only;
    /// the entries and the current one stay as they are. The oldest go
    /// beyond [`MAX_HISTORY`]. Returns how far the entries moved: an
    /// index into them taken before is that much higher now.
    pub fn merge_older(&mut self, older: Vec<Location>) -> usize {
        let mut kept = newest_once(older);
        kept.retain(|l| l.archive().is_none() && !self.entries.contains(l));
        if kept.is_empty() {
            return 0;
        }
        let added = kept.len();
        kept.append(&mut self.entries);
        let extra = kept.len().saturating_sub(MAX_HISTORY);
        kept.drain(..extra);
        self.entries = kept;
        self.index = (self.index + added).saturating_sub(extra);
        self.revision = self.revision.wrapping_add(1);
        added.saturating_sub(extra)
    }

    /// The entries to keep for the next session: oldest first, each
    /// folder once, at its newest place.
    pub fn to_save(&self) -> Vec<Location> {
        newest_once(self.entries.clone())
    }

    /// Changes whenever the entries change.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The visited directories, oldest first.
    pub fn entries(&self) -> &[Location] {
        &self.entries
    }

    /// Position of the current directory in [`DirHistory::entries`].
    pub fn index(&self) -> usize {
        self.index
    }

    /// Make entry `index` the current one (clamped to the entries).
    pub fn set_index(&mut self, index: usize) {
        self.index = index.min(self.entries.len().saturating_sub(1));
    }

    /// Position up to `n` entries older (`back`) or newer than the current
    /// one, not counting the entries `skip` rejects (folders that are
    /// gone); `None` when there is no such entry in that direction.
    #[cfg(test)]
    pub fn step(&self, n: usize, back: bool, skip: impl Fn(&Location) -> bool) -> Option<usize> {
        self.step_from(self.index, n, back, skip)
    }

    /// [`DirHistory::step`] from entry `from` instead of the current one.
    pub fn step_from(
        &self,
        from: usize,
        n: usize,
        back: bool,
        skip: impl Fn(&Location) -> bool,
    ) -> Option<usize> {
        let mut found = None;
        let mut i = from.min(self.entries.len().saturating_sub(1));
        let mut left = n;
        while left > 0 {
            i = if back {
                match i.checked_sub(1) {
                    Some(i) => i,
                    None => break,
                }
            } else if i + 1 < self.entries.len() {
                i + 1
            } else {
                break;
            };
            if !skip(&self.entries[i]) {
                found = Some(i);
                left -= 1;
            }
        }
        found
    }
}

/// `list` with each location once, at its last (newest) place.
pub fn newest_once(list: Vec<Location>) -> Vec<Location> {
    let mut out: Vec<Location> = Vec::with_capacity(list.len());
    for location in list.into_iter().rev() {
        if !out.contains(&location) {
            out.push(location);
        }
    }
    out.reverse();
    out
}

/// What a directory list (`Mode::Dirs`) shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirListKind {
    /// The active pane's history (`H`), newest first.
    History,
    /// The bookmarked folders (`B`), in the order they were added; see
    /// [`crate::bookmarks`].
    Bookmarks,
    /// The folders zoxide knows (`z`), best first, narrowed down by
    /// typing; see [`crate::zoxide`].
    Zoxide,
    /// What is under the active pane's folder (`f`), files too, narrowed
    /// down by typing; see [`crate::find`].
    Find,
}

impl DirListKind {
    /// Title of the list's frame.
    pub fn title(self) -> crate::i18n::Tr {
        match self {
            DirListKind::History => Tr::new(" History ", " 履歴 "),
            DirListKind::Bookmarks => Tr::new(" Bookmarks ", " お気に入り "),
            DirListKind::Zoxide => Tr::new(" zoxide ", " zoxide のフォルダ "),
            DirListKind::Find => Tr::new(" Find ", " 探す "),
        }
    }
}

/// One row of a directory list. Whether its folder is there is asked in
/// the background and looked up when it is drawn ([`crate::dir_check`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirRow {
    pub location: Location,
    /// A folder (always, but in the list of `f`).
    pub is_dir: bool,
}

impl DirRow {
    /// A row for `location`.
    pub fn new(location: Location) -> Self {
        Self {
            location,
            is_dir: true,
        }
    }
}

/// How a location is shown in a list: `host:/path` on an ssh host, the
/// local path with the home as `~`.
pub fn location_label(location: &Location, homes: &[PathBuf]) -> String {
    match location {
        Location::Local(p) => crate::home::tilde_path(p, homes),
        Location::Remote { host, path } => format!("{host}:{}", path.display()),
        Location::Archive { .. } => location.display(homes),
    }
}

/// Result of moving the active pane to a location.
#[derive(Debug, PartialEq, Eq)]
pub enum GoTo {
    /// The pane shows it.
    Done,
    /// The host must be connected first (the event loop runs `ssh`).
    Connecting,
    /// It could not be listed; the error is in the status line.
    Failed,
}

impl App {
    /// `Ctrl-o` / `Ctrl-i` (`Tab`): go `n` directories back or forward in
    /// the active pane's history, skipping local folders known to be gone
    /// or not answering. Whether they are is asked in the background, and
    /// a local folder is read in the background too: a folder found gone
    /// then is skipped as well ([`crate::dir_check`]).
    ///
    /// For an AI ([`crate::dir_check::DirOpen::agent`]), a folder the AI
    /// guard did not allow before (the step went past one found gone
    /// meanwhile) is checked now, and not gone to if refused.
    pub fn history_step(&mut self, n: usize, back: bool) {
        let now = Instant::now();
        let entries = self.current_pane().history.entries().to_vec();
        self.background.dir_checks.ask_all(&entries, now);
        match self.history_target(n, back, now) {
            Some(index) => {
                if let Some(mut agent) = self.background.dir_open.agent.clone() {
                    let to = &entries[index];
                    if !agent.checked.contains(to) {
                        if !self.agent_may_go(&agent.op, to) {
                            return;
                        }
                        agent.checked.push(to.clone());
                        self.background.dir_open.agent = Some(agent);
                    }
                }
                self.go_to_history(index, Some((n, back)));
            }
            None => self.notify_info(if back {
                Tr::new("No older directory", "これより前のフォルダがない")
            } else {
                Tr::new("No newer directory", "これより後のフォルダがない")
            }),
        }
    }

    /// The entry of the active pane's history `n` directories back or
    /// forward, as `Ctrl-o` / `Ctrl-i` go at `now`: past the folders known
    /// to be gone or not answering, from the entry being opened if one is
    /// (pressed again before it showed).
    pub fn history_target(&self, n: usize, back: bool, now: Instant) -> Option<usize> {
        let history = &self.current_pane().history;
        let from = self
            .background
            .dir_open
            .history_target(self.active == crate::mode::PaneType::Left)
            .unwrap_or(history.index());
        history.step_from(from, n, back, |l| self.dir_skipped(l, now))
    }

    /// `H`: list the active pane's history, newest first, starting on the
    /// current directory.
    pub fn open_history(&mut self) {
        let entries = self.current_pane().history.entries().to_vec();
        self.background.dir_checks.ask_all(&entries, Instant::now());
        let history = &self.current_pane().history;
        let items: Vec<DirRow> = entries.into_iter().rev().map(DirRow::new).collect();
        let selected = items.len() - 1 - history.index();
        self.mode = Mode::Dirs {
            kind: DirListKind::History,
            items,
            selected,
        };
    }

    /// Row of the directory list that the active pane shows, marked `*`.
    pub fn dir_list_current(&self, kind: DirListKind, len: usize) -> Option<usize> {
        match kind {
            DirListKind::History => {
                let index = self.current_pane().history.index();
                len.checked_sub(1 + index)
            }
            DirListKind::Bookmarks | DirListKind::Zoxide => {
                let here = &self.current_pane().location;
                match &self.mode {
                    Mode::Dirs { items, .. } => items.iter().position(|r| &r.location == here),
                    _ => None,
                }
            }
            // The folder searched is not in its own list.
            DirListKind::Find => None,
        }
    }

    /// Move the cursor of the directory list.
    pub fn move_dir_cursor(&mut self, n: usize, down: bool) {
        if let Mode::Dirs {
            items, selected, ..
        } = &mut self.mode
        {
            let last = items.len().saturating_sub(1);
            *selected = if down {
                selected.saturating_add(n).min(last)
            } else {
                selected.saturating_sub(n)
            };
        }
    }

    /// Enter in the directory list: go to the highlighted directory.
    pub fn open_selected_dir(&mut self) {
        // Nothing to open: the zoxide list stays, to type something else.
        if matches!(&self.mode, Mode::Dirs { kind: DirListKind::Zoxide, items, .. } if items.is_empty())
        {
            return;
        }
        if self.finding() {
            self.open_found();
            return;
        }
        let Mode::Dirs {
            kind,
            items,
            selected,
        } = std::mem::replace(&mut self.mode, Mode::Filer)
        else {
            return;
        };
        if selected >= items.len() {
            return;
        }
        // A missing folder fails to open, with its error in the status line.
        match kind {
            DirListKind::History => self.go_to_history(items.len() - 1 - selected, None),
            DirListKind::Bookmarks | DirListKind::Zoxide => {
                let location = items[selected].location.clone();
                if location.local_path().is_some() {
                    self.open_dir_later(location, None, None);
                } else {
                    let _ = self.go_to_location(location);
                }
            }
            // Handled above.
            DirListKind::Find => {}
        }
    }

    /// Show entry `index` of the active pane's history and make it the
    /// current one; the history is left as it was if that fails. A local
    /// folder is read in the background; `step`: the `Ctrl-o` / `Ctrl-i`
    /// that goes there.
    fn go_to_history(&mut self, index: usize, step: Option<(usize, bool)>) {
        let pane = self.current_pane_mut();
        let Some(location) = pane.history.entries().get(index).cloned() else {
            return;
        };
        if location.local_path().is_some() {
            self.open_dir_later(location, Some(index), step);
            return;
        }
        let before = pane.history.index();
        // Moved first, so that opening the directory does not record it
        // again (and drop the newer entries).
        pane.history.set_index(index);
        let result = self.go_to_location(location);
        if result != GoTo::Done {
            self.current_pane_mut().history.set_index(before);
        }
        if result == GoTo::Connecting {
            self.pending.history = Some(index);
        }
    }

    /// Move the active pane to `location`. A directory on an ssh host is
    /// listed on its open session, or after connecting (again).
    pub fn go_to_location(&mut self, location: Location) -> GoTo {
        let result = match &location {
            Location::Local(path) => self.current_pane_mut().change_dir_local(path.clone()),
            Location::Remote { host, path } => {
                let pane = self.current_pane();
                // Inside an archive on the host: the session it is read through.
                let session = if pane.location.host() == Some(host) && pane.fs.is_alive() {
                    Some(
                        pane.fs
                            .archive_base()
                            .unwrap_or_else(|| Arc::clone(&pane.fs)),
                    )
                } else {
                    self.live_session(host).map(|(fs, _)| fs)
                };
                let Some(fs) = session else {
                    self.pending.connect = Some(host.clone());
                    self.pending.dir = Some(path.clone());
                    return GoTo::Connecting;
                };
                self.current_pane_mut().open(fs, location.clone())
            }
            // Not kept in the history; the folder the archive is in.
            Location::Archive { outer, .. } => {
                let dir = outer.path().parent().unwrap_or(outer.path()).to_path_buf();
                return self.go_to_location(outer.with_path(dir));
            }
        };
        match result {
            Ok(()) => GoTo::Done,
            Err(e) => {
                self.notify_error(fs_error_message(&e, location.path()));
                GoTo::Failed
            }
        }
    }

    /// After connecting for [`App::go_to_location`]: list `dir` on the new
    /// session. Returns `false` (with the error shown) if it cannot be read.
    pub fn open_pending_dir(&mut self, fs: Arc<dyn Fs>, host: &str, dir: &Path) -> bool {
        let index = self.pending.history.take();
        let pane = self.current_pane_mut();
        let before = pane.history.index();
        if let Some(i) = index {
            pane.history.set_index(i);
        }
        let location = Location::Remote {
            host: host.to_string(),
            path: dir.to_path_buf(),
        };
        match pane.open(fs, location) {
            Ok(()) => true,
            Err(e) => {
                pane.history.set_index(before);
                self.notify_error(fs_error_message(&e, dir));
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(p: &str) -> Location {
        Location::Local(PathBuf::from(p))
    }

    fn paths(h: &DirHistory) -> Vec<&Path> {
        h.entries().iter().map(Location::path).collect()
    }

    #[test]
    fn record_merges_repeats_and_drops_the_newer_entries() {
        let mut h = DirHistory::new(local("/a"));
        h.record(&local("/a"));
        h.record(&local("/b"));
        h.record(&local("/b"));
        h.record(&local("/c"));
        assert_eq!(
            paths(&h),
            [Path::new("/a"), Path::new("/b"), Path::new("/c")]
        );
        assert_eq!(h.index(), 2);

        // Back to /a, then elsewhere: /b and /c are gone.
        h.set_index(0);
        h.record(&local("/a"));
        assert_eq!(h.entries().len(), 3);
        h.record(&local("/d"));
        assert_eq!(paths(&h), [Path::new("/a"), Path::new("/d")]);
        assert_eq!(h.index(), 1);
    }

    #[test]
    fn the_same_path_on_another_host_is_another_entry() {
        let mut h = DirHistory::new(local("/srv"));
        let remote = Location::Remote {
            host: "web".into(),
            path: "/srv".into(),
        };
        h.record(&remote);
        assert_eq!(h.entries(), [local("/srv"), remote]);
    }

    #[test]
    fn the_oldest_entries_are_dropped_beyond_the_limit() {
        let mut h = DirHistory::new(local("/0"));
        for i in 1..=MAX_HISTORY + 5 {
            h.record(&local(&format!("/{i}")));
        }
        assert_eq!(h.entries().len(), MAX_HISTORY);
        assert_eq!(h.entries()[0], local("/6"));
        assert_eq!(h.index(), MAX_HISTORY - 1);
    }

    #[test]
    fn an_older_history_goes_before_this_one() {
        let mut h = DirHistory::new(local("/start"));
        h.record(&local("/x"));
        h.set_index(0);
        let before = h.revision();
        // `/x` is this session's: the older one is dropped. `/b` twice:
        // kept where it was last.
        let moved = h.merge_older(vec![local("/b"), local("/a"), local("/x"), local("/b")]);
        assert_eq!(moved, 2);
        assert_eq!(
            paths(&h),
            [
                Path::new("/a"),
                Path::new("/b"),
                Path::new("/start"),
                Path::new("/x")
            ]
        );
        // Still on `/start`.
        assert_eq!(h.entries()[h.index()], local("/start"));
        assert_ne!(h.revision(), before);
        // Nothing new: unchanged.
        let before = h.revision();
        assert_eq!(h.merge_older(vec![local("/start")]), 0);
        assert_eq!(h.revision(), before);
        assert_eq!(h.entries().len(), 4);
    }

    #[test]
    fn merging_keeps_the_limit_and_the_current_entry() {
        let mut h = DirHistory::new(local("/start"));
        h.record(&local("/now"));
        let older: Vec<Location> = (0..MAX_HISTORY).map(|i| local(&format!("/{i}"))).collect();
        // 100 added, the 2 oldest of them dropped again.
        assert_eq!(h.merge_older(older), MAX_HISTORY - 2);
        assert_eq!(h.entries().len(), MAX_HISTORY);
        // The oldest went; this session's are all there.
        assert_eq!(h.entries()[0], local("/2"));
        assert_eq!(h.entries()[h.index()], local("/now"));
        assert_eq!(h.index(), MAX_HISTORY - 1);

        // Moved back to the start of a long session: still there after.
        let mut h = DirHistory::new(local("/s0"));
        for i in 1..MAX_HISTORY {
            h.record(&local(&format!("/s{i}")));
        }
        h.set_index(0);
        assert_eq!(h.merge_older(vec![local("/old")]), 0);
        assert_eq!(h.entries().len(), MAX_HISTORY);
        assert_eq!(h.index(), 0);
        assert_eq!(h.entries()[0], local("/s0"));
    }

    #[test]
    fn saved_entries_name_each_folder_once() {
        let mut h = DirHistory::new(local("/a"));
        for p in ["/b", "/a", "/c", "/b"] {
            h.record(&local(p));
        }
        assert_eq!(h.to_save(), [local("/a"), local("/c"), local("/b")]);
    }

    #[test]
    fn step_stops_at_the_ends() {
        let keep = |_: &Location| false;
        let mut h = DirHistory::new(local("/a"));
        assert_eq!(h.step(1, true, keep), None);
        assert_eq!(h.step(1, false, keep), None);
        h.record(&local("/b"));
        h.record(&local("/c"));
        assert_eq!(h.step(1, true, keep), Some(1));
        assert_eq!(h.step(5, true, keep), Some(0));
        assert_eq!(h.step(1, false, keep), None);
        h.set_index(0);
        assert_eq!(h.step(1, true, keep), None);
        assert_eq!(h.step(9, false, keep), Some(2));
    }

    #[test]
    fn step_skips_the_folders_that_are_gone() {
        let mut h = DirHistory::new(local("/a"));
        for p in ["/gone1", "/b", "/gone2", "/c"] {
            h.record(&local(p));
        }
        let gone = |l: &Location| l.path().to_string_lossy().starts_with("/gone");
        assert_eq!(h.step(1, true, gone), Some(2)); // /b
        assert_eq!(h.step(2, true, gone), Some(0)); // /a, not counting the gone ones
        assert_eq!(h.step(3, true, gone), Some(0)); // as far as it goes
        h.set_index(0);
        assert_eq!(h.step(1, false, gone), Some(2));
        assert_eq!(h.step(2, false, gone), Some(4));
        // Only gone folders in that direction: nothing to go to.
        let mut h = DirHistory::new(local("/gone0"));
        h.record(&local("/gone1"));
        h.record(&local("/c"));
        assert_eq!(h.step(1, true, gone), None);
    }

    #[test]
    fn labels_show_the_host_and_shorten_the_home() {
        let homes = [PathBuf::from("/home/u")];
        assert_eq!(location_label(&local("/home/u/src"), &homes), "~/src");
        let remote = Location::Remote {
            host: "web".into(),
            path: "/var/www".into(),
        };
        assert_eq!(location_label(&remote, &homes), "web:/var/www");
    }
}
