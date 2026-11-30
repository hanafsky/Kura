mod actions;
mod ade;
mod agent_changes;
mod app;
mod bookmarks;
mod cli;
mod clipboard;
mod columns;
mod command;
mod config;
mod delete_confirm;
mod diff;
mod document;
mod editor;
mod external;
mod fs_utils;
mod git;
mod graphics;
mod guard;
mod history;
mod home;
mod input;
mod input_source;
mod ipc;
mod keymap;
mod markdown;
mod media;
mod mode;
mod paste;
mod preview;
mod progress;
mod remote;
mod sftp;
mod ssh;
mod ssh_config;
mod terminal;
#[cfg(all(test, unix))]
mod test_socket;
mod text_view;
mod ui;
mod vfs;
mod watch;
mod worktrees;

use app::App;
use clap::Parser;
use cli::{Cli, CliCommand, Message};
use input::run_app;
use ratatui::{backend::CrosstermBackend, Terminal};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

/// Run the TUI. Returns the directory for `--last-dir-path` (see
/// [`App::exit_dir`]).
fn run(
    left: PathBuf,
    right: PathBuf,
    launch_dir: PathBuf,
    ipc_rx: Receiver<ipc::Incoming>,
    ipc_error: Option<String>,
    config: config::Loaded,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    // Query the terminal for its graphics protocol and font size.
    // Keys typed meanwhile are kept and handled first.
    let detected = graphics::detect();
    let mut app = App::with_panes(detected.picker, left, right, launch_dir)?;
    app.graphics_info = detected.info;
    app.graphics_retry = detected.retry;
    app.ade = ade::Ade::from_env();
    app.progress = Box::new(progress::TerminalProgress::default());
    let mut errors: Vec<String> = ipc_error.into_iter().chain(config.errors).collect();
    for pane in [&mut app.left, &mut app.right] {
        if let Err(e) = config::settings().apply_startup(pane) {
            errors.push(app::fs_error_message(&e, pane.current_dir()));
        }
    }
    app.keymap = config.keys;
    app.externals = config.commands;
    let mut sources = guard_sources(&app.launch_dir);
    sources.config_unsure = config.ai_unsure;
    let (policy, guard_errors) = guard::Policy::build(&sources);
    app.guard = policy;
    errors.extend(guard_errors);
    if !errors.is_empty() {
        app.notify_error(errors.join("; "));
    }
    run_app(&mut terminal, &mut app, detected.typeahead, &ipc_rx)?;
    Ok(app.exit_dir())
}

/// What the AI guard is built from: the start folder, its worktrees, the
/// config file's `[ai]` and Claude Code's settings files.
fn guard_sources(launch_dir: &Path) -> guard::Sources {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from);
    let settings = config::settings();
    guard::Sources {
        launch_dir: launch_dir.to_path_buf(),
        worktrees: worktrees::other_worktrees(launch_dir),
        allow: settings.list("ai", "allow"),
        deny: settings.list("ai", "deny"),
        claude_settings: settings.ai_claude_settings(),
        claude_files: guard::claude_files(home.as_deref(), launch_dir),
        home,
        config_unsure: None,
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // `--help` / `--version` / usage errors exit here, before the TUI starts.
    let cli = Cli::parse();
    let cwd = std::env::current_dir()?;
    if let Some(CliCommand::Msg { socket, message }) = cli.command {
        if cli.left.is_some() || cli.last_dir_path.is_some() {
            eprintln!("kura: msg cannot be combined with directories or options");
            std::process::exit(2);
        }
        std::process::exit(send_message(socket, message, &cwd));
    }
    let (left, right) = match (
        cli::resolve_dir(cli.left.as_deref(), &cwd),
        cli::resolve_dir(cli.right.as_deref(), &cwd),
    ) {
        (Ok(l), Ok(r)) => (l, r),
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("kura: {e}");
            std::process::exit(2);
        }
    };

    // Listen for `kura msg` before any other thread starts: this also sets
    // KURA_SOCKET (inherited by the editor and other children). Dropped at
    // the end of main, which removes the socket.
    let (ipc_tx, ipc_rx) = std::sync::mpsc::channel();
    let ipc_server =
        ipc::Server::start(ipc_tx, |r| r).map_err(|e| format!("kura msg disabled: {e}"));

    // The config file is read once, before the settings are first used.
    let config = config::Loaded::read();

    terminal::install_panic_hook();
    // Start in ASCII (英数) input so Vim-like keys work immediately,
    // unless the config file says otherwise.
    if let Some(id) = config::settings().input_source() {
        input_source::select(id);
    }
    terminal::enter()?;
    let ipc_error = ipc_server.as_ref().err().cloned();
    let res = run(left, right, cwd, ipc_rx, ipc_error, config);
    terminal::restore();
    // Returning the error prints it to stderr after the terminal is restored.
    drop(ipc_server);
    let last_dir = res?;
    if let Some(file) = cli.last_dir_path {
        std::fs::write(&file, last_dir.as_os_str().as_encoded_bytes())
            .map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    }
    Ok(())
}

/// `kura msg ...`: send one request to a running kura. Returns the exit
/// status (0 when kura accepted it).
fn send_message(socket: Option<PathBuf>, message: Message, cwd: &Path) -> i32 {
    let request = match message {
        Message::Reveal { path } => {
            ipc::resolve_path(&path, cwd).map(|path| ipc::Request::Reveal { path })
        }
        Message::Cd { path } => ipc::resolve_path(&path, cwd).and_then(|path| {
            if path.is_dir() {
                Ok(ipc::Request::Cd { path })
            } else {
                Err(format!("{}: Not a directory", path.display()))
            }
        }),
    };
    let env = std::env::var_os(ipc::SOCKET_ENV);
    let socket = ipc::explicit_socket(socket.as_deref(), env.as_deref());
    match request.and_then(|r| ipc::send(socket.as_deref(), &r)) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("kura: {e}");
            1
        }
    }
}
