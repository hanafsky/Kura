//! Search in the file list.

use super::Command;
use crate::app::App;
use crate::fs_utils::{find_match_by, SearchFrom};
use crate::i18n::{tt, Tr};
use crate::mode::Mode;

impl App {
    /// Search in the file list.
    pub(super) fn apply_search(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        match cmd {
            Command::SearchStart if filer => {
                self.mode = Mode::Search {
                    query: String::new(),
                };
                // Load cmigemo's dictionary while the query is typed.
                if has_japanese(&entry_names(self.current_pane())) {
                    if let Some(note) = self.migemo.warm_up() {
                        self.notify_error(note);
                    }
                }
            }
            Command::SearchNext if filer => self.repeat_search(SearchFrom::Next),
            Command::SearchPrev if filer => self.repeat_search(SearchFrom::Prev),
            Command::SearchNext => self.search_step(SearchFrom::Next),
            Command::SearchConfirm => {
                if matches!(self.mode, Mode::Search { .. }) {
                    self.end_search();
                    self.open_selected();
                }
            }
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// Move the cursor to an entry matching the search query being typed.
    pub(super) fn search_step(&mut self, from: SearchFrom) {
        let Mode::Search { query } = &self.mode else {
            return;
        };
        let q = query.clone();
        let names = entry_names(self.current_pane());
        let search = self.migemo_search(&q, &names);
        let pane = self.current_pane_mut();
        if let Some(idx) = find_match_by(&names, pane.selected, from, |n| search.is_match(n)) {
            pane.selected = idx;
        }
    }

    /// The search for `query` among `names` (with migemo, see
    /// [`crate::migemo`]); says so when cmigemo's dictionary is missing.
    pub(super) fn migemo_search(&mut self, query: &str, names: &[String]) -> crate::migemo::Search {
        let (search, note) = self.migemo.search(query, has_japanese(names));
        if let Some(note) = note {
            self.notify_error(note);
        }
        search
    }

    /// Leave the search, remembering a non-empty query for `n` / `N`.
    pub(super) fn end_search(&mut self) {
        if let Mode::Search { query } = std::mem::replace(&mut self.mode, Mode::Filer) {
            if !query.is_empty() {
                self.last_search = Some(query);
            }
        }
    }

    /// `n` / `N`: jump to the next / previous match of the last search.
    pub(super) fn repeat_search(&mut self, from: SearchFrom) {
        let Some(q) = self.last_search.clone() else {
            self.notify_info(Tr::new("No previous search", "前の検索がない"));
            return;
        };
        let names = entry_names(self.current_pane());
        let search = self.migemo_search(&q, &names);
        let pane = self.current_pane_mut();
        match find_match_by(&names, pane.selected, from, |n| search.is_match(n)) {
            Some(idx) => pane.selected = idx,
            None => self.notify_info(tt!("Pattern not found: {q}", "見つからない: {q}")),
        }
    }
}

/// Whether any of `names` is not ASCII only (may be Japanese).
fn has_japanese(names: &[String]) -> bool {
    names.iter().any(|n| !n.is_ascii())
}

/// Names of the listed entries, in list order.
fn entry_names(pane: &crate::app::Pane) -> Vec<String> {
    pane.items
        .iter()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}
