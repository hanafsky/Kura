//! What is handed over as text: to the agent, to the clipboard.

use super::Command;
use crate::app::App;
use crate::mode::Mode;

impl App {
    /// What is handed over as text: to the agent, to the clipboard.
    pub(super) fn apply_copy(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        let changes = matches!(self.mode, Mode::Changes { .. });
        match cmd {
            Command::CopyAtPaths if filer || changes => crate::ade::send_at_paths(self),
            Command::CopyFiles if filer => self.copy_files_to_clipboard(),
            Command::CopyNames if filer => self.open_copy_names(),
            Command::CopyNamesAs(how) => self.choose_copy_names(Some(how)),
            Command::SendConfirm => crate::ade::confirm_send_target(self),
            Command::SelectTextStart { col, row } => self.select_text_start(col, row),
            Command::SelectTextTo { col, row } => self.select_text_to(col, row),
            Command::SelectTextEnd => self.select_text_end(),
            // In a mode where the command does nothing.
            _ => {}
        }
    }
}
