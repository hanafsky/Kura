// The tests: their doubles implement the `Fs` and `Progress` traits with
// short parameter names, they assert `is_ok()` / `is_err()` to say what
// they check, and they build small archives and packets with `as` casts.
#![cfg_attr(
    test,
    expect(
        clippy::renamed_function_params,
        clippy::assertions_on_result_states,
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        clippy::cast_sign_loss,
        clippy::format_collect,
        reason = "the tests; see above"
    )
)]

mod actions;
mod ade;
mod agent_changes;
mod agent_events;
mod agent_guide;
mod agent_msg;
mod annotate;
mod app;
mod archive;
mod archive_fs;
mod ask_edit;
mod bookmarks;
mod bulk_rename;
mod cdp;
mod claude_diff;
mod claude_ide;
mod cleanup;
mod cli;
mod clip_files;
mod clipboard;
mod columns;
mod command;
mod compare;
mod config;
mod config_cli;
mod copy_names;
mod delete_confirm;
mod diff;
mod dir_check;
mod dir_size;
mod document;
mod draw_cache;
mod drop;
mod editor;
mod external;
mod free_space;
mod fs_utils;
mod fullscreen;
mod git;
mod git_load;
mod graphics;
mod guard;
mod hints;
mod history;
mod history_file;
mod home;
mod html;
mod html_serve;
mod human_log;
mod i18n;
mod input;
mod input_source;
mod ipc;
mod keymap;
mod kitty;
mod line_numbers;
mod markdown;
mod mcp;
mod media;
mod migemo;
mod mode;
mod mouse;
mod paste;
mod pattern;
mod pic;
mod plan;
mod preview;
mod progress;
mod reload;
mod remote;
mod sftp;
mod ssh;
mod ssh_config;
mod task;
mod terminal;
#[cfg(test)]
#[cfg(unix)]
mod test_socket;
mod text_load;
mod text_select;
mod text_view;
mod ui;
mod undo;
mod vfs;
mod video;
mod watch;
mod worktrees;
mod zoom;
mod zoxide;

use app::App;
use clap::Parser;
use cli::{Cli, CliCommand, ConfigAction, Message};
use input::run_app;
use ratatui::{backend::CrosstermBackend, Terminal};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

/// Run the TUI. Returns the directory for `--last-dir-path` (see
/// [`App::exit_dir`]). `private` starts it in private mode (`--private`,
/// `KURA_LOG=off`).
#[expect(clippy::too_many_arguments, reason = "the options of the command line")]
fn run(
    left: PathBuf,
    right: PathBuf,
    launch_dir: PathBuf,
    ipc_rx: Receiver<ipc::Incoming>,
    ipc_info: std::sync::Arc<ipc::Info>,
    ipc_error: Option<i18n::Text>,
    config: config::Loaded,
    private: bool,
) -> Result<(PathBuf, Option<String>), Box<dyn std::error::Error>> {
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;
    // Query the terminal for its graphics protocol and font size.
    // Keys typed meanwhile are kept and handled first.
    let detected = graphics::detect();
    let mut app = App::with_panes(detected.picker, left, right, launch_dir)?;
    app.graphics_info = detected.info;
    app.graphics_retry = detected.retry;
    app.agent.ade = ade::Ade::from_env();
    app.agent.events = agent_events::start(&app.agent.ade, &app.launch_dir);
    let mut errors: Vec<i18n::Text> = ipc_error
        .into_iter()
        .chain(config.errors)
        .chain(config.warnings)
        .collect();
    for pane in [&mut app.left, &mut app.right] {
        if let Err(e) = config::settings().apply_startup(pane) {
            errors.push(app::fs_error_message(&e, pane.current_dir()).into());
        }
    }
    app.keymap = config.keys;
    app.externals = config.commands;
    app.layout.pane_ratio = config.settings.pane_ratio();
    app.layout.preview_fullscreen = config.settings.preview_fullscreen();
    // After `graphics::detect`, which reads what the terminal answers:
    // a click meanwhile would not be read as keys.
    if mouse::mouse_enabled(config::env_or(mouse::MOUSE_ENV).as_deref()) {
        terminal::set_mouse(true)?;
    }
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from);
    let sources = guard::Sources::new(
        &app.launch_dir,
        home.clone(),
        &config.settings,
        config.ai_unsure.clone(),
    );
    app.config_file = config::InUse {
        path: config.path,
        settings: config.settings,
        home,
        ai_unsure: config.ai_unsure.is_some(),
    };
    let (policy, guard_errors) = guard::Policy::build(&sources);
    app.journal = human_log::Journal::start(
        human_log::log_path_from_env(),
        &app.launch_dir,
        app.config_file.settings.log_human_changes(),
        private,
        human_log::sensitive(&policy, &app.config_file.settings, sources.home.as_deref()),
        human_log::Instance::new(
            std::process::id(),
            human_log::now_ms(),
            String::new(),
            &ade::AdeVars::current(),
        ),
        app.config_file.settings.log_keep(),
    );
    app.guard.policy = policy;
    // The folder history of the last kura, put before this one's.
    app.history_store = history_file::HistoryStore::from_settings(
        &app.config_file.settings,
        history_file::history_path_from_env(),
        app.homes.clone(),
        history_file::private_at_start(private, &app.journal, &app.launch_dir),
    );
    if app.config_file.settings.claude_ide() {
        let dir = claude_ide::lock_dir(
            std::env::var_os("CLAUDE_CONFIG_DIR"),
            std::env::var_os("HOME"),
        );
        match dir {
            Some(dir) => {
                let home = app.config_file.home.clone();
                let folders = claude_ide::workspace_folders(&app, home.as_deref());
                let mut ide = claude_ide::Ide::start(dir, folders);
                ide.confirm =
                    ade::send_confirm_always(ade::AdeVars::current().send_confirm.as_deref());
                app.agent.claude_ide = Some(ide);
            }
            None => errors.push(i18n::tt!(
                "Claude Code connection (claude_ide) off: no HOME",
                "Claude Code との接続（claude_ide）は使えない: HOME がない"
            )),
        }
    }
    app.agent.ipc_info = Some(ipc_info);
    app.publish_dir();
    errors.extend(guard_errors);
    if !errors.is_empty() {
        app.notify_error(i18n::Text::join(&errors, "; "));
    }
    let res = run_app(&mut terminal, &mut app, detected.typeahead, &ipc_rx);
    // A copy still running is cancelled (said in the status line while
    // it stops); what it did is recorded.
    if app.background.tasks.cancel() {
        let _ = terminal.draw(|f| ui::ui(f, &mut app));
    }
    let left_over = app.shutdown_tasks();
    app.finish_history();
    // A pane kura zoomed in herdr for the full-screen preview.
    app.release_pane_zoom();
    res?;
    Ok((app.exit_dir(), left_over))
}

#[expect(
    clippy::print_stderr,
    reason = "the command line: kura prints here before or instead of the TUI"
)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    // `--help` / `--version` / usage errors exit here, before the TUI starts.
    let cli = Cli::parse();
    let cwd = std::env::current_dir()?;
    if let Some(command) = cli.command {
        if cli.left.is_some() || cli.last_dir_path.is_some() || cli.private {
            eprintln!("kura: a subcommand cannot be combined with directories or options");
            std::process::exit(2);
        }
        std::process::exit(run_subcommand(command, &cwd));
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
    let ipc_info =
        std::sync::Arc::new(ipc::Info::new(std::process::id(), &ade::AdeVars::current()));
    // Before the language is chosen: the error is made in both.
    let ipc_server = ipc::Server::start(ipc_tx, |r| r, std::sync::Arc::clone(&ipc_info))
        .map_err(|e| i18n::tt!("kura msg disabled: {e}", "kura msg は使えない: {e}"));

    // The config file is read once, before the settings are first used.
    let config = config::Loaded::read();
    i18n::init();

    terminal::install_panic_hook();
    // SIGHUP / SIGTERM: stop the browsers drawing HTML, restore the
    // terminal, then end as the signal would (#211).
    cleanup::install_signal_handlers(terminal::restore_if_held);
    // Start in ASCII (英数) input so Vim-like keys work immediately,
    // unless the config file says otherwise.
    if let Some(id) = config::settings().input_source() {
        input_source::select(id);
    }
    terminal::enter()?;
    let ipc_error = ipc_server.as_ref().err().cloned();
    let private =
        cli.private || human_log::env_says_off(std::env::var(human_log::LOG_ENV).ok().as_deref());
    let res = run(
        left, right, cwd, ipc_rx, ipc_info, ipc_error, config, private,
    );
    terminal::end();
    // Returning the error prints it to stderr after the terminal is restored.
    drop(ipc_server);
    let (last_dir, left_over) = res?;
    if let Some(text) = left_over {
        eprintln!("{text}");
    }
    if let Some(file) = cli.last_dir_path {
        std::fs::write(&file, last_dir.as_os_str().as_encoded_bytes())
            .map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    }
    Ok(())
}

/// `kura msg | config | log | mcp | agent-guide`. Returns the exit status.
#[expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "the command line: kura prints here before or instead of the TUI"
)]
fn run_subcommand(command: CliCommand, cwd: &Path) -> i32 {
    // Like `print!`, but a closed pipe (`kura config schema | head`) is
    // no panic.
    let out = |text: &str| {
        use std::io::Write;
        let _ = io::stdout().write_all(text.as_bytes());
    };
    let report = |(text, status): (String, i32)| {
        if text.starts_with("kura: ") {
            eprint!("{text}");
        } else {
            // The mistakes found by `config check` are its output.
            out(&text);
        }
        status
    };
    match command {
        CliCommand::Msg {
            socket,
            pane,
            terminal,
            message,
        } => {
            let env = |k: &str| std::env::var(k).ok();
            let target = ipc::target(
                socket.as_deref(),
                pane.as_deref(),
                terminal.as_deref(),
                std::env::var_os(ipc::SOCKET_ENV).as_deref(),
                env("HERDR_ENV").as_deref(),
                env("HERDR_WORKSPACE_ID").as_deref(),
                env("HC_TERMINAL_ID").as_deref(),
            );
            send_message(&target, message, cwd)
        }
        CliCommand::Config { action } => match action {
            ConfigAction::Check { file, json } => report(config_cli::check(file.as_deref(), json)),
            ConfigAction::Schema => {
                out(&format!("{:#}\n", config_cli::schema()));
                0
            }
            ConfigAction::Path => report(config_cli::path()),
        },
        CliCommand::Log { since, under, json } => report(human_log::run_cli(
            since.as_deref(),
            under.as_deref(),
            json,
            cwd,
            human_log::log_path_from_env().as_deref(),
        )),
        CliCommand::Mcp => mcp::run(cwd),
        CliCommand::AgentGuide { install: None, .. } => {
            out(&agent_guide::guide());
            0
        }
        CliCommand::AgentGuide {
            install: Some(cli::Agent::Claude),
            project,
            force,
        } => {
            let base = if project {
                Some(cwd.to_path_buf())
            } else {
                std::env::var_os("HOME")
                    .filter(|h| !h.is_empty())
                    .map(PathBuf::from)
            };
            let Some(base) = base else {
                eprintln!("kura: HOME is not set");
                return 1;
            };
            match agent_guide::install(&base, force) {
                Ok(msg) => {
                    println!("{msg}");
                    0
                }
                Err(e) => {
                    eprintln!("kura: {e}");
                    1
                }
            }
        }
    }
}

/// The plan of `kura msg plan`: the file, or stdin for `-`, as JSON.
fn read_plan(file: &Path) -> Result<serde_json::Value, String> {
    use std::io::Read;
    let limit = plan::MAX_PLAN_BYTES as u64;
    let mut text = String::new();
    let read = if file == Path::new("-") {
        io::stdin().take(limit + 1).read_to_string(&mut text)
    } else {
        std::fs::File::open(file).and_then(|f| f.take(limit + 1).read_to_string(&mut text))
    };
    read.map_err(|e| format!("{}: {e}", file.display()))?;
    if text.len() as u64 > limit {
        return Err(format!("{}: the plan is too large", file.display()));
    }
    serde_json::from_str(&text).map_err(|e| format!("{}: not JSON: {e}", file.display()))
}

/// `kura msg ...`: send one request to a running kura. Returns the exit
/// status: 0 when kura did it, 1 when it refused or failed, 2 when no kura
/// could be reached (none, several to choose from, no answer).
///
/// `reveal` and `cd` print nothing on success and the reason on stderr;
/// the others print kura's answer as one line of JSON.
#[expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "the command line: kura prints here before or instead of the TUI"
)]
fn send_message(target: &ipc::Target, message: Message, cwd: &Path) -> i32 {
    let json_out = |v: &serde_json::Value| println!("{v}");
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
        Message::Do { action, count } => Ok(ipc::Request::Do {
            action,
            count: count as usize,
        }),
        Message::Run { name } => Ok(ipc::Request::Run { name }),
        Message::State => Ok(ipc::Request::State),
        Message::Plan { file, no_wait } => read_plan(&file).map(|plan| {
            let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
            let sender = env("HERDR_PANE_ID")
                .map(|id| format!("herdr pane {id}"))
                .or_else(|| env("HC_TERMINAL_ID").map(|id| format!("hc terminal {id}")));
            ipc::Request::Plan {
                plan,
                wait: !no_wait,
                sender,
            }
        }),
        Message::List => {
            let all: Vec<serde_json::Value> =
                ipc::list().iter().map(ipc::Candidate::to_json).collect();
            json_out(&serde_json::json!({ "ok": true, "kura": all }));
            return 0;
        }
    };
    let request = match request {
        Ok(r) => r,
        Err(e) => {
            eprintln!("kura: {e}");
            return 1;
        }
    };
    let plain = matches!(
        request,
        ipc::Request::Reveal { .. } | ipc::Request::Cd { .. }
    );
    if let ipc::Request::Plan { wait: true, .. } = request {
        eprintln!("kura: waiting for the user to approve or reject the plan in kura");
    }
    match ipc::send(target, &request) {
        Ok(reply) => {
            if !plain {
                json_out(&serde_json::to_value(&reply).unwrap_or_default());
            }
            match reply.result() {
                Ok(()) => 0,
                Err(e) => {
                    if plain {
                        eprintln!("kura: {e}");
                    }
                    1
                }
            }
        }
        Err(unreachable) => {
            if plain {
                eprintln!("kura: {}", unreachable.error);
                for c in &unreachable.candidates {
                    eprintln!("  {c}");
                }
            } else {
                json_out(&unreachable.to_json());
            }
            2
        }
    }
}
