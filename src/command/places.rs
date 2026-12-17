//! Other places: the lists that lead there, history, bookmarks, `kura msg`.

use super::Command;
use crate::app::{fs_error_message, App};
use crate::i18n::tt;
use crate::mode::Mode;
use std::path::Path;

impl App {
    /// Other places: the lists that lead there, history, bookmarks, `kura msg`.
    pub(super) fn apply_places(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        let changes = matches!(self.mode, Mode::Changes { .. });
        let mine = matches!(self.mode, Mode::MyChanges { .. });
        let worktrees = matches!(self.mode, Mode::Worktrees { .. });
        let hosts = matches!(self.mode, Mode::Hosts { .. });
        let dirs = matches!(self.mode, Mode::Dirs { .. });
        match cmd {
            Command::ToggleAgentChanges if filer || mine => self.open_agent_changes(),
            Command::ToggleAgentChanges if changes => self.mode = Mode::Filer,
            Command::ToggleMyChanges if changes => self.open_my_changes(),
            Command::ToggleMyChanges if mine => self.open_agent_changes(),
            Command::TogglePrivate if mine => self.toggle_private(),
            Command::ToggleWorktrees if filer => self.open_worktrees(),
            Command::ToggleWorktrees if worktrees => {
                self.forget_worktree_agents();
                self.mode = Mode::Filer;
            }
            Command::ToggleHosts if filer => self.open_hosts(),
            Command::ToggleHosts if hosts => self.mode = Mode::Filer,
            Command::HistoryBack(n) if filer => self.history_step(n, true),
            Command::HistoryForward(n) if filer => self.history_step(n, false),
            Command::ToggleHistory if filer => self.open_history(),
            Command::ToggleHistory if dirs => self.mode = Mode::Filer,
            Command::ToggleBookmark if filer => self.toggle_bookmark(),
            Command::ToggleBookmarks if filer => self.open_bookmarks(),
            Command::ToggleBookmarks if dirs => self.mode = Mode::Filer,
            Command::RemoveBookmark if dirs => self.remove_selected_bookmark(),
            Command::Zoxide if filer => self.open_zoxide(),
            Command::Find if filer => self.open_find(),
            // Sent from outside (`kura msg`); refused (with a message) while
            // a prompt or dialog is open.
            Command::Reveal(path) if self.leave_for_external("reveal") => {
                self.reveal(&path);
            }
            Command::ChangeDir(path) if self.leave_for_external("cd") => self.change_dir_to(&path),
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// [`Command::Reveal`]: list the parent of `path` in the active pane
    /// and put the cursor on `path`. The marks are kept when the pane
    /// already shows that directory.
    /// Returns whether the pane shows the parent of `path` now.
    pub(crate) fn reveal(&mut self, path: &Path) -> bool {
        let Some(parent) = path.parent() else {
            // The root has no parent: show it instead.
            self.change_dir_to(path);
            return false;
        };
        if let Err(e) = path.symlink_metadata() {
            self.notify_error(fs_error_message(&e, path));
            return false;
        }
        let pane = self.current_pane_mut();
        if pane.local_dir() != Some(parent) {
            if let Err(e) = pane.change_dir_local(parent.to_path_buf()) {
                self.notify_error(fs_error_message(&e, parent));
                return false;
            }
        }
        self.put_cursor_on(path);
        true
    }

    /// Put the cursor of the active pane on `path`, which is in its
    /// folder, or say that it is not shown there.
    pub(crate) fn put_cursor_on(&mut self, path: &Path) {
        let pane = self.current_pane_mut();
        match pane.items.iter().position(|e| e.path() == path) {
            Some(pos) => pane.selected = pos,
            None => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.notify_error(tt!(
                    "Hidden by a filter: {name}",
                    "表示の絞り込みで隠れている: {name}"
                ));
            }
        }
    }

    /// [`Command::ChangeDir`]: move the active pane to the directory `path`.
    fn change_dir_to(&mut self, path: &Path) {
        let pane = self.current_pane_mut();
        if pane.local_dir() == Some(path) {
            return;
        }
        if let Err(e) = pane.change_dir_local(path.to_path_buf()) {
            self.notify_error(fs_error_message(&e, path));
        }
    }
}
