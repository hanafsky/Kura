//! What changes files: copy, move, delete, rename, new folder, undo.

use super::Command;
use crate::actions::{
    copy_selection, delete_items, paste, rename_selected, resolve_paste_conflict, target_paths,
    transfer_to_other_pane,
};
use crate::app::App;
use crate::delete_confirm::DeleteKind;
use crate::i18n::Tr;
use crate::mode::Mode;

impl App {
    /// What changes files: copy, move, delete, rename, new folder, undo.
    pub(super) fn apply_files(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        let local = self.current_pane().local_dir().is_some();
        match cmd {
            Command::Yank if filer => copy_selection(self),
            Command::Paste if filer => paste(self),
            Command::CopyToOther if filer => transfer_to_other_pane(self, false),
            Command::MoveToOther if filer => transfer_to_other_pane(self, true),
            Command::CancelTask if filer => self.cancel_task(),
            Command::SyncFromOther if filer => self.sync_panes(false),
            Command::SyncToOther if filer => self.sync_panes(true),
            Command::Delete(kind) if filer => {
                // An ssh host has no Trash: `x` asks like `X` there.
                let kind = if local { kind } else { DeleteKind::Permanent };
                let items = target_paths(self);
                if !items.is_empty() && !crate::actions::refuse_busy(self, &items, true) {
                    self.mode = Mode::ConfirmDelete { items, kind };
                }
            }
            Command::ConfirmDelete => {
                if let Mode::ConfirmDelete { items, kind } = &mut self.mode {
                    let to_delete = std::mem::take(items);
                    let kind = *kind;
                    self.mode = Mode::Filer;
                    delete_items(self, &to_delete, kind);
                }
            }
            Command::ResolvePaste(choice) => resolve_paste_conflict(self, choice),
            Command::ConfirmTransfer => crate::actions::confirm_transfer(self, false),
            Command::RenameStart if filer => {
                let busy = self.selected_path().into_iter().collect::<Vec<_>>();
                if crate::actions::refuse_busy(self, &busy, true) {
                    return;
                }
                let pane = self.current_pane();
                if let Some(entry) = pane.items.get(pane.selected) {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    self.mode = Mode::Rename {
                        original: name.clone(),
                        buffer: name,
                    };
                }
            }
            Command::RenameCommit => {
                if let Mode::Rename { buffer, .. } = &mut self.mode {
                    let new_name = std::mem::take(buffer);
                    self.mode = Mode::Filer;
                    rename_selected(self, &new_name);
                }
            }
            Command::BulkRename if filer => {
                // The names of the folder are edited: none may be in use.
                let dir = vec![self.current_pane().current_dir().to_path_buf()];
                if !crate::actions::refuse_busy(self, &dir, true) {
                    self.start_bulk_rename();
                }
            }
            Command::ConfirmBulkRename => self.confirm_bulk_rename(),
            // What undo checks may be changing meanwhile.
            // Errors: an info would be hidden by the copy's progress.
            Command::Undo if filer && self.background.tasks.active() => {
                self.notify_error(self.background.tasks.wait_text());
            }
            Command::ConfirmUndo
                if matches!(self.mode, Mode::ConfirmUndo { .. })
                    && self.background.tasks.active() =>
            {
                self.mode = Mode::Filer;
                self.notify_error(self.background.tasks.wait_text());
            }
            Command::Undo if filer => match self.undo.last() {
                Some(record) => {
                    self.mode = Mode::ConfirmUndo {
                        question: record.question(),
                    }
                }
                None => self.notify_info(Tr::new("Nothing to undo", "取り消すものがない")),
            },
            Command::ConfirmUndo if matches!(self.mode, Mode::ConfirmUndo { .. }) => {
                self.mode = Mode::Filer;
                if let Some((ok, text)) = self.undo_last() {
                    let _ = self.refresh_panes(true, true);
                    if ok {
                        self.notify_info(text);
                    } else {
                        self.notify_error(text);
                    }
                }
            }
            Command::MakeDirStart if filer => self.start_make_dir(),
            Command::MakeDirCommit => {
                if let Mode::MakeDir { buffer } = &mut self.mode {
                    let name = std::mem::take(buffer);
                    self.mode = Mode::Filer;
                    self.make_dir(&name);
                }
            }
            // In a mode where the command does nothing.
            _ => {}
        }
    }
}
