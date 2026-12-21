//! How the list is shown: sort, filters, columns, sizes, diff, refresh.

use super::Command;
use crate::app::{App, Pane};
use crate::diff;
use crate::fs_utils::{apply_sort, DIRS_FIRST_ROW, REVERSE_ROW, SORT_OPTIONS};
use crate::i18n::Tr;
use crate::mode::{Mode, PaneType};
use crate::text_view::TextDoc;

impl App {
    /// How the list is shown: sort, filters, columns, sizes, diff, refresh.
    pub(super) fn apply_listing(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        let changes = matches!(self.mode, Mode::Changes { .. });
        let mine = matches!(self.mode, Mode::MyChanges { .. });
        let worktrees = matches!(self.mode, Mode::Worktrees { .. });
        match cmd {
            Command::SortMenu if filer => self.mode = Mode::Sort { selected: 0 },
            Command::ToggleGitFilter if filer => self.toggle_git_filter(),
            Command::ToggleHidden if filer => self.toggle_hidden(),
            Command::ToggleIgnored if filer => self.toggle_ignored(),
            Command::ToggleColumns if filer => self.toggle_columns(),
            Command::CountSizes if filer => self.count_sizes(),
            // The preview hides the other pane's cursor, so diffing against
            // it would be a surprise.
            Command::Diff if filer && self.text.preview.is_some() => {
                self.notify_info(Tr::new("Close the preview first", "先にプレビューを閉じる"));
            }
            Command::Diff if filer => self.show_diff(),
            Command::Refresh if filer => self.refresh_all(),
            Command::Refresh if changes => {
                self.reload_agent_changes();
                self.refresh_all();
            }
            Command::Refresh if mine => self.reload_my_changes(),
            Command::Refresh if worktrees => self.reload_worktrees(),
            Command::Refresh if self.finding() => self.find_again(),
            Command::SortConfirm => {
                if let Mode::Sort { selected } = self.mode {
                    self.mode = Mode::Filer;
                    let pane = self.current_pane_mut();
                    if selected == DIRS_FIRST_ROW {
                        pane.dirs_first = !pane.dirs_first;
                        pane.resort();
                    } else if selected == REVERSE_ROW {
                        pane.reverse = !pane.reverse;
                        pane.resort();
                    } else if let Some(&(by, _)) = SORT_OPTIONS.get(selected) {
                        apply_sort(pane, by);
                    }
                }
            }
            Command::SortReverse => {
                if matches!(self.mode, Mode::Sort { .. }) {
                    self.mode = Mode::Filer;
                    let pane = self.current_pane_mut();
                    pane.reverse = !pane.reverse;
                    pane.resort();
                }
            }
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// `D`: diff the entries under the cursors of both panes and show it in
    /// the viewer, or report why there is nothing to diff.
    fn show_diff(&mut self) {
        let active_is_left = self.active == PaneType::Left;
        let (active, other) = if active_is_left {
            (&self.left, &self.right)
        } else {
            (&self.right, &self.left)
        };
        let plan = diff::plan(&diff_target(active), &diff_target(other), active_is_left);
        if let diff::Plan::Reason(reason) = plan {
            self.notify_info(reason);
            return;
        }
        match diff::run(&plan) {
            diff::Outcome::Diff(content) => {
                self.mode = Mode::Viewer {
                    doc: TextDoc::diff(diff::title(&plan, &self.homes), &content),
                    offset: 0,
                    at_end: false,
                    diff: true,
                };
            }
            diff::Outcome::Same => self.notify_info(match plan {
                diff::Plan::Head(_) => Tr::new("No changes against HEAD", "HEAD との差分なし"),
                _ => Tr::new("Files are identical", "ファイルは同じ"),
            }),
            diff::Outcome::Error(e) => self.notify_error(e),
        }
    }
}

/// What the cursor of `pane` is on, for [`diff::plan`].
fn diff_target(pane: &Pane) -> diff::Target {
    let Some(path) = pane.selected_path() else {
        return diff::Target::None;
    };
    if path.is_dir() {
        return diff::Target::Dir;
    }
    diff::Target::File {
        path: std::fs::canonicalize(&path).unwrap_or(path),
        // Not known yet: taken as in one (outside, git says so).
        in_repo: pane.git.is_some() || pane.git_loading(),
    }
}
