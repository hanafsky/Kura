//! Opening what is under the cursor: in kura, in a program, from a menu.

use super::{Command, OPENED_WITH_DEFAULT_APP};
use crate::app::{fs_error_message, App};
use crate::compare::CompareBy;
use crate::guard::Origin;
use crate::media::opens_in_default_app;
use crate::mode::Mode;
use std::path::PathBuf;

impl App {
    /// Opening what is under the cursor: in kura, in a program, from a menu.
    pub(super) fn apply_open(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        let changes = matches!(self.mode, Mode::Changes { .. });
        let mine = matches!(self.mode, Mode::MyChanges { .. });
        let worktrees = matches!(self.mode, Mode::Worktrees { .. });
        let hosts = matches!(self.mode, Mode::Hosts { .. });
        let dirs = matches!(self.mode, Mode::Dirs { .. });
        let commands = matches!(self.mode, Mode::Commands { .. });
        let compare = matches!(self.mode, Mode::Compare { .. });
        match cmd {
            Command::Open if filer => self.open_selected(),
            Command::Open if changes => self.jump_to_change(),
            Command::Open if mine => self.jump_to_my_change(),
            Command::Open if worktrees => self.open_selected_worktree(),
            Command::Open if hosts => self.open_selected_host(),
            Command::Open if dirs => self.open_selected_dir(),
            Command::Open if commands => self.run_selected_external(),
            Command::Open if compare => {
                if let Mode::Compare { selected } = std::mem::replace(&mut self.mode, Mode::Filer) {
                    if let Some(&by) = CompareBy::ALL.get(selected) {
                        self.compare_dirs(by, Origin::User);
                    }
                }
            }
            Command::OpenExternal if filer || matches!(self.mode, Mode::Preview) => {
                if let Some(p) = self.selected_path() {
                    if let Err(e) = (self.open_external)(&p) {
                        self.notify_error(fs_error_message(&e, &p));
                    }
                }
            }
            Command::PlayVideo if filer || matches!(self.mode, Mode::Preview) => {
                self.play_selected();
            }
            Command::OpenEditor if filer => self.edit_selected(),
            Command::OpenEditor if changes => self.edit_change(),
            Command::Open if matches!(self.mode, Mode::CopyNames { .. }) => {
                self.choose_copy_names_row();
            }
            Command::Open if matches!(self.mode, Mode::Drop { .. }) => {
                if let Mode::Drop { offer, selected } = &self.mode {
                    let choices = offer.choices();
                    let choice = choices[(*selected).min(choices.len() - 1)];
                    crate::actions::choose_drop(self, choice);
                }
            }
            Command::CommandMenu if filer => self.open_externals(),
            Command::CommandMenu if commands => self.mode = Mode::Filer,
            Command::RunExternal(i) if filer => self.run_external(Origin::User, i),
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// `e` on the file list: Office documents and PDFs (see
    /// [`opens_in_default_app`]) open with the default application like
    /// `o`; anything else, directories included, in `$EDITOR`.
    pub(super) fn edit_selected(&mut self) {
        let pane = self.current_pane();
        let Some(entry) = pane.items.get(pane.selected) else {
            return;
        };
        let (path, is_dir) = (entry.path().to_path_buf(), entry.is_dir);
        if crate::actions::refuse_inside_writes(self, &path) {
            return;
        }
        self.edit_or_open(path, is_dir);
    }

    /// `e` on `path`: queue it for `$EDITOR`, or open an Office document /
    /// PDF with the default application right away.
    pub(crate) fn edit_or_open(&mut self, path: PathBuf, is_dir: bool) {
        if is_dir || !opens_in_default_app(&path) {
            self.pending_edit = Some(path);
            return;
        }
        match (self.open_external)(&path) {
            Ok(()) => self.notify_info(OPENED_WITH_DEFAULT_APP),
            Err(e) => self.notify_error(fs_error_message(&e, &path)),
        }
    }

    /// Enter on the file list: media preview, else directory / text viewer.
    pub(super) fn open_selected(&mut self) {
        let previewed = self.selected_path().is_some_and(|p| self.open_preview(&p));
        if previewed {
            return;
        }
        // A PDF / Office document without the commands to preview it:
        // say what to install instead of opening it as text.
        if let Some(hint) = self
            .selected_path()
            .and_then(|p| self.missing_preview_hint(&p))
        {
            self.notify_info(hint);
            return;
        }
        // An HTML file without a browser to draw it: as text, as before.
        let html = self
            .selected_path()
            .is_some_and(|p| crate::html::is_html(&p) && !self.is_dir_in_pane(&p));
        if let Some(note) = crate::html::missing_browser_note().filter(|_| html) {
            self.notify_info(note);
        }
        self.on_enter();
    }
}
