//! Prompts and dialogs: typing, going back, help, reloading the settings, quitting.

use super::Command;
use crate::actions::resolve_paste_conflict;
use crate::app::App;
use crate::drop::DropChoice;
use crate::fs_utils::SearchFrom;
use crate::history::DirListKind;
use crate::i18n::Tr;
use crate::mode::Mode;
use crate::paste::ConflictChoice;
use std::ops::ControlFlow;

impl App {
    /// Prompts and dialogs: typing, going back, help, reloading the settings.
    pub(super) fn apply_prompt(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        match cmd {
            Command::ReloadConfig if filer => self.reload_config(),
            Command::ConfirmReload => self.confirm_reload(),
            Command::ConfirmAskEdit => self.confirm_ask_edit(),
            Command::InsertChar(c) => match &mut self.mode {
                Mode::Search { query } => {
                    query.push(c);
                    self.search_step(SearchFrom::Here);
                }
                Mode::Rename { buffer, .. }
                | Mode::MakeDir { buffer }
                | Mode::Pattern { buffer, .. } => buffer.push(c),
                Mode::Dirs {
                    kind: DirListKind::Find,
                    ..
                } => self.find_edit(Some(c)),
                Mode::Dirs { .. } => self.zoxide_edit(Some(c)),
                _ => {}
            },
            Command::DeleteChar => match &mut self.mode {
                Mode::Search { query } => {
                    query.pop();
                    self.search_step(SearchFrom::Here);
                }
                Mode::Rename { buffer, .. }
                | Mode::MakeDir { buffer }
                | Mode::Pattern { buffer, .. } => {
                    buffer.pop();
                }
                Mode::Dirs {
                    kind: DirListKind::Find,
                    ..
                } => self.find_edit(None),
                Mode::Dirs { .. } => self.zoxide_edit(None),
                _ => {}
            },
            Command::Back => match self.mode {
                Mode::Filer => {}
                Mode::Preview => self.close_preview(),
                Mode::ConfirmDelete { .. } => {
                    self.mode = Mode::Filer;
                    self.notify_info(Tr::new("Delete cancelled", "削除をやめた"));
                }
                Mode::PasteConflict { .. } => resolve_paste_conflict(self, ConflictChoice::Cancel),
                Mode::ConfirmTransfer { .. } => crate::actions::confirm_transfer(self, true),
                Mode::Drop { .. } => crate::actions::choose_drop(self, DropChoice::Cancel),
                Mode::CopyNames { .. } => self.choose_copy_names(None),
                Mode::ConfirmReload { .. } => {
                    self.mode = Mode::Filer;
                    self.notify_info(crate::reload::NOT_RELOADED);
                }
                Mode::ConfirmUndo { .. } => {
                    self.mode = Mode::Filer;
                    self.notify_info(Tr::new("Not undone", "取り消さなかった"));
                }
                Mode::AskEdit => self.decline_ask_edit(),
                Mode::ConfirmBulkRename { .. } => {
                    self.mode = Mode::Filer;
                    self.notify_info(Tr::new("Rename cancelled", "名前の変更をやめた"));
                }
                Mode::Search { .. } => self.end_search(),
                Mode::SendTarget { .. } => {
                    if let Mode::SendTarget { back, .. } =
                        std::mem::replace(&mut self.mode, Mode::Filer)
                    {
                        self.mode = *back;
                    }
                }
                Mode::Help { .. } => self.close_help(),
                Mode::ConfirmQuit { .. } => {
                    if let Mode::ConfirmQuit { back, .. } =
                        std::mem::replace(&mut self.mode, Mode::Filer)
                    {
                        self.mode = *back;
                    }
                }
                Mode::Worktrees { .. } => {
                    self.forget_worktree_agents();
                    self.mode = Mode::Filer;
                }
                Mode::Dirs {
                    kind: DirListKind::Find,
                    ..
                } => self.close_find(),
                _ => self.mode = Mode::Filer,
            },
            Command::Help => self.open_help(),
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// `q`, and the answer to its question. `Break` when kura should exit.
    pub(super) fn apply_quit(&mut self, cmd: Command) -> ControlFlow<()> {
        match cmd {
            Command::Quit if !matches!(self.mode, Mode::ConfirmQuit { .. }) => {
                if self.ask_before_quit() {
                    return ControlFlow::Break(());
                }
            }
            Command::Quit | Command::ConfirmQuit
                if matches!(self.mode, Mode::ConfirmQuit { .. }) =>
            {
                return ControlFlow::Break(())
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }

    /// `q`: whether to quit now. With external commands still running in
    /// the background, the quit dialog opens instead.
    fn ask_before_quit(&mut self) -> bool {
        self.collect_external();
        self.collect_tasks();
        let running = self.background.external_jobs.running;
        let tasks = self.background.tasks.count();
        if running == 0 && tasks == 0 {
            return true;
        }
        let back = std::mem::replace(&mut self.mode, Mode::Filer);
        self.mode = Mode::ConfirmQuit {
            running,
            tasks,
            back: Box::new(back),
        };
        false
    }

    /// `?`: list the keys of the current mode, with the config file's
    /// changes. Dialogs and prompts have no key help.
    fn open_help(&mut self) {
        let Some(of) = crate::keymap::KeyMode::of(&self.mode) else {
            return;
        };
        let mut rows = crate::keymap::help_rows(of, &self.keymap);
        if of == crate::keymap::KeyMode::Filer {
            rows.extend(crate::external::help_rows(&self.externals));
        }
        let back = std::mem::replace(&mut self.mode, Mode::Filer);
        self.mode = Mode::Help {
            of,
            rows,
            selected: 0,
            back: Box::new(back),
        };
    }

    /// Leave the key help for the mode it was opened from.
    pub(super) fn close_help(&mut self) {
        if let Mode::Help { back, .. } = std::mem::replace(&mut self.mode, Mode::Filer) {
            self.mode = *back;
        }
    }
}
