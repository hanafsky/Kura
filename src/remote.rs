//! ssh hosts in a pane: the host list (`S`), connecting (handing the
//! terminal to `ssh` meanwhile, like the editor), going back to the local
//! disk, and new folders (`F`, local or remote).

use crate::i18n::{tf, tt, Tr};
use std::ffi::OsStr;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use ratatui::{backend::Backend, Terminal};

use crate::app::{fs_error_message, App, Connection};
use crate::mode::Mode;
use crate::vfs::{Fs, Location};

/// The program kura connects with.
pub const SSH: &str = "ssh";

impl App {
    /// `S`: list the hosts of `~/.ssh/config` in the active pane.
    pub fn open_hosts(&mut self) {
        let items = self
            .ssh_config
            .as_ref()
            .map(|c| crate::ssh_config::hosts(&c.config, &c.home))
            .unwrap_or_default();
        if items.is_empty() {
            self.notify_info(Tr::new(
                "No hosts in ~/.ssh/config",
                "~/.ssh/config に接続先がない",
            ));
        }
        // Start on the host the pane shows, if any.
        let host = self.current_pane().location.host();
        let selected = host
            .and_then(|h| items.iter().position(|i| i == h))
            .map_or(0, |i| i + 1);
        self.mode = Mode::Hosts { items, selected };
    }

    /// Move the cursor of the host list (row 0 is "Local").
    pub fn move_host_cursor(&mut self, n: usize, down: bool) {
        if let Mode::Hosts { items, selected } = &mut self.mode {
            let last = items.len();
            *selected = if down {
                selected.saturating_add(n).min(last)
            } else {
                selected.saturating_sub(n)
            };
        }
    }

    /// Enter in the host list: go back to the local disk, or connect to
    /// the highlighted host.
    pub fn open_selected_host(&mut self) {
        let Mode::Hosts { items, selected } = std::mem::replace(&mut self.mode, Mode::Filer) else {
            return;
        };
        match selected.checked_sub(1).and_then(|i| items.get(i)) {
            None => self.go_local(),
            Some(host) => self.connect_host(host),
        }
    }

    /// Show the local directory the active pane was in before it went to
    /// a host (the launch directory if it never was local).
    fn go_local(&mut self) {
        let launch = self.launch_dir.clone();
        let pane = self.current_pane_mut();
        if pane.local_dir().is_some() {
            return;
        }
        let dir = pane.last_local.clone().unwrap_or(launch);
        if let Err(e) = pane.change_dir_local(dir.clone()) {
            self.notify_error(fs_error_message(&e, &dir));
        }
    }

    /// Open `host` in the active pane: on the session another pane (or
    /// the clipboard) still uses, or else through `ssh` once the event
    /// loop gets the terminal back ([`crate::app::Pending::connect`]).
    pub fn connect_host(&mut self, host: &str) {
        match self.live_session(host) {
            Some((fs, home)) => self.open_remote(host, fs, home),
            None => self.pending.connect = Some(host.to_string()),
        }
    }

    /// The open session on `host` and its home, if it still works.
    pub fn live_session(&mut self, host: &str) -> Option<(Arc<dyn Fs>, PathBuf)> {
        // A session that broke (or whose ssh ended) is not reused; a new
        // one replaces it.
        self.connections.retain(|c| c.fs.strong_count() > 0);
        self.connections
            .iter()
            .find(|c| c.host == host)
            .and_then(|c| Some((c.fs.upgrade()?, c.home.clone())))
            .filter(|(fs, _)| fs.is_alive())
    }

    /// List `home` of the connected `host` in the active pane, or the
    /// directory of the folder history it was connected for
    /// ([`crate::app::Pending::dir`]).
    pub fn open_remote(&mut self, host: &str, fs: Arc<dyn Fs>, home: PathBuf) {
        self.connections.retain(|c| c.host != host);
        self.connections.push(Connection {
            host: host.to_string(),
            fs: Arc::downgrade(&fs),
            home: home.clone(),
        });
        if let Some(dir) = self.pending.dir.take() {
            if self.open_pending_dir(fs, host, &dir) {
                self.notify_info(tt!("Connected to {host}", "{host} に接続"));
            }
            return;
        }
        let location = Location::Remote {
            host: host.to_string(),
            path: home.clone(),
        };
        match self.current_pane_mut().open(fs, location) {
            Ok(()) => self.notify_info(tt!("Connected to {host}", "{host} に接続")),
            Err(e) => self.notify_error(fs_error_message(&e, &home)),
        }
    }

    /// `F`: ask for the name of a new folder.
    pub fn start_make_dir(&mut self) {
        self.mode = Mode::MakeDir {
            buffer: String::new(),
        };
    }

    /// Create the folder `name` in the active pane's directory and put the
    /// cursor on it.
    pub fn make_dir(&mut self, name: &str) {
        if name.is_empty() || name == "." || name == ".." || name.contains('/') {
            self.notify_error(tt!(
                "Invalid folder name: {name}",
                "使えないフォルダ名: {name}"
            ));
            return;
        }
        let path = self.current_pane().current_dir().join(name);
        if crate::actions::refuse_inside_writes(self, &path) {
            return;
        }
        let pane = self.current_pane_mut();
        let result = pane.fs.create_dir(&path);
        let hosts = crate::human_log::Hosts::same(pane.location.host());
        let op = crate::human_log::Op::Mkdir;
        let (actions, failed) = if result.is_ok() {
            let local = pane.local_dir().is_some();
            let made = crate::undo::Action::created(&path, &Arc::clone(&pane.fs), local);
            (made.into_iter().collect(), vec![])
        } else {
            let to = Some(pane.location.with_path(path.clone()));
            (
                vec![],
                vec![crate::human_log::Change::new(op.name(), None, to, false)],
            )
        };
        self.record_done(
            op,
            tf!("Created {name}", "{name} を作成"),
            actions,
            hosts,
            failed,
        );
        let pane = self.current_pane_mut();
        let _ = pane.refresh();
        if let Some(pos) = pane.items.iter().position(|e| e.path() == path) {
            pane.selected = pos;
        }
        self.panes_reread();
        match result {
            Ok(()) => self.notify_info(tt!("Created {name}", "{name} を作成")),
            Err(e) => self.notify_error(fs_error_message(&e, &path)),
        }
    }

    /// The directory to write for `--last-dir-path`: the active pane's if
    /// it is local, else the other pane's, else where kura started.
    pub fn exit_dir(&self) -> PathBuf {
        let other = match self.active {
            crate::mode::PaneType::Left => &self.right,
            crate::mode::PaneType::Right => &self.left,
        };
        self.current_pane()
            .local_dir()
            .or(other.local_dir())
            .unwrap_or(&self.launch_dir)
            .to_path_buf()
    }
}

/// Connect the active pane to `host` with `ssh`. The TUI is suspended
/// meanwhile so that `ssh` can ask for a password, a passphrase or to
/// trust the host key; it comes back once SFTP is set up (or failed).
#[expect(
    clippy::print_stdout,
    reason = "the TUI is suspended: the line shows above ssh's prompts"
)]
pub fn connect<B: Backend<Error = io::Error>>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    host: &str,
) -> io::Result<()> {
    crate::terminal::restore();
    println!(
        "{}",
        tf!(
            "Connecting to {host}... (Ctrl-C to cancel)",
            "{host} に接続中... (Ctrl-C でやめる)"
        )
    );
    let result = crate::ssh::connect(OsStr::new(SSH), host);
    crate::terminal::enter()?;
    // The screen was used by ssh: force a full redraw.
    terminal.clear()?;
    match result {
        Ok((fs, home)) => app.open_remote(host, Arc::new(fs), home),
        Err(msg) => {
            app.pending.dir = None;
            app.pending.history = None;
            app.notify_error(msg);
        }
    }
    Ok(())
}
