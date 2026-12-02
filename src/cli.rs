//! Command-line arguments.

use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand, ValueEnum};

/// A two-pane TUI file manager.
#[derive(Parser, Debug, PartialEq, Eq)]
#[command(name = "kura", version)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<CliCommand>,
    /// Directory for the left pane [default: current directory]
    pub left: Option<PathBuf>,
    /// Directory for the right pane [default: current directory]
    pub right: Option<PathBuf>,
    /// On exit, write the active pane's directory to FILE (for cd-on-exit)
    #[arg(long, value_name = "FILE")]
    pub last_dir_path: Option<PathBuf>,
    /// Private mode: log nothing of what you do (`kura log`); also
    /// KURA_LOG=off
    #[arg(long)]
    pub private: bool,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum CliCommand {
    /// Send a command to a running kura (use `./msg` for a directory named msg)
    Msg {
        /// Socket of the kura to send to [default: $KURA_SOCKET, else the
        /// kura in this herdr workspace, else the most recently started
        /// kura]
        #[arg(long, value_name = "PATH", global = true, conflicts_with_all = ["pane", "terminal"])]
        socket: Option<PathBuf>,
        /// Send to the kura running in this herdr pane
        #[arg(
            long,
            value_name = "PANE_ID",
            global = true,
            conflicts_with = "terminal"
        )]
        pane: Option<String>,
        /// Send to the kura running in this hc (Herdr.app) terminal
        #[arg(long, value_name = "TERMINAL_ID", global = true)]
        terminal: Option<String>,
        #[command(subcommand)]
        message: Message,
    },
    /// Check the config file, print its schema or its path (use
    /// `./config` for a directory named config)
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Print what you did to files in kura, oldest first, for AI agents to
    /// read before they work (use `./log` for a directory named log)
    Log {
        /// Only from this time on: 30s, 10m, 2h, 3d, or
        /// 2026-11-30T12:00:00Z (UTC)
        #[arg(long, value_name = "WHEN")]
        since: Option<String>,
        /// Only what touched DIR (`.` is the current folder; host:/path
        /// for an ssh host)
        #[arg(long, value_name = "DIR")]
        under: Option<String>,
        /// Print each change as a line of JSON
        #[arg(long)]
        json: bool,
    },
    /// Serve MCP on stdin/stdout, for AI agents to ask you for something in
    /// the running kura: show a file, fill one in, read your red pen (use
    /// `./mcp` for a directory named mcp)
    Mcp,
    /// Print the guide for AI agents that write kura's config (Markdown),
    /// or install it as a skill
    AgentGuide {
        /// Install it as a skill of this agent instead of printing it
        #[arg(long, value_name = "AGENT")]
        install: Option<Agent>,
        /// Install into ./.claude/skills (this project) instead of
        /// ~/.claude/skills
        #[arg(long, requires = "install")]
        project: bool,
        /// Overwrite an installed skill that differs
        #[arg(long, requires = "install")]
        force: bool,
    },
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum ConfigAction {
    /// Check the config file [default: the one kura reads] and print every
    /// mistake as FILE:LINE: ITEM: REASON; exit status 1 if there is one
    Check {
        file: Option<PathBuf>,
        /// Print the result as JSON
        #[arg(long)]
        json: bool,
    },
    /// Print the JSON Schema of the config file
    Schema,
    /// Print the path of the config file kura reads
    Path,
}

/// An agent that `kura agent-guide --install` knows.
#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    /// Claude Code: a skill in .claude/skills/kura-config/SKILL.md
    Claude,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum Message {
    /// Show PATH in the active pane with the cursor on it
    Reveal { path: PathBuf },
    /// Move the active pane to DIR
    Cd {
        #[arg(value_name = "DIR")]
        path: PathBuf,
    },
    /// Carry out an action (`kura agent-guide` lists those an AI may use);
    /// prints the answer as JSON
    Do {
        action: String,
        /// Repeat it (for the actions that take a count)
        #[arg(long, value_name = "N", default_value_t = 1,
              value_parser = clap::value_parser!(u32).range(1..=crate::ipc::MAX_COUNT as i64))]
        count: u32,
    },
    /// Run the external command NAME of the config file (only one with
    /// `ai = true`); prints the answer as JSON
    Run { name: String },
    /// Print what the panes show as JSON (places the AI guard keeps from AI
    /// are hidden)
    State,
    /// Send a plan of file operations (JSON; `-` reads it from stdin) for
    /// the user to approve in kura; waits for the answer and prints it as
    /// JSON (`kura agent-guide` shows the format)
    Plan {
        #[arg(value_name = "FILE")]
        file: PathBuf,
        /// Return once kura has shown the plan, without waiting for the
        /// user
        #[arg(long)]
        no_wait: bool,
    },
    /// List the running kura as JSON
    List,
}

/// Resolve a pane's starting directory: `arg` relative to `cwd`, or `cwd`
/// itself when not given. The result is canonical and must be a directory.
pub fn resolve_dir(arg: Option<&Path>, cwd: &Path) -> Result<PathBuf, String> {
    let Some(arg) = arg else {
        return Ok(cwd.to_path_buf());
    };
    let path = cwd.join(arg);
    let canonical = path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", arg.display()))?;
    if !canonical.is_dir() {
        return Err(format!("{}: Not a directory", arg.display()));
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("kura").chain(args.iter().copied()))
    }

    #[test]
    fn no_arguments() {
        assert_eq!(
            parse(&[]).unwrap(),
            Cli {
                command: None,
                left: None,
                right: None,
                last_dir_path: None,
                private: false,
            }
        );
    }

    #[test]
    fn one_path_is_the_left_pane() {
        let cli = parse(&["src"]).unwrap();
        assert_eq!(cli.left, Some(PathBuf::from("src")));
        assert_eq!(cli.right, None);
    }

    #[test]
    fn two_paths_and_last_dir_path() {
        let cli = parse(&["a", "--last-dir-path", "/tmp/x", "b"]).unwrap();
        assert_eq!(cli.left, Some(PathBuf::from("a")));
        assert_eq!(cli.right, Some(PathBuf::from("b")));
        assert_eq!(cli.last_dir_path, Some(PathBuf::from("/tmp/x")));
    }

    #[test]
    fn help_version_and_bad_arguments() {
        use clap::error::ErrorKind;
        assert_eq!(
            parse(&["--help"]).unwrap_err().kind(),
            ErrorKind::DisplayHelp
        );
        assert_eq!(
            parse(&["--version"]).unwrap_err().kind(),
            ErrorKind::DisplayVersion
        );
        assert_eq!(
            // ("a" would look like a mistyped agent-guide.)
            parse(&["d1", "d2", "d3"]).unwrap_err().kind(),
            ErrorKind::UnknownArgument
        );
        assert!(parse(&["--last-dir-path"]).is_err());
    }

    #[test]
    fn msg_subcommands() {
        let cli = parse(&["msg", "reveal", "src/main.rs"]).unwrap();
        assert_eq!(
            cli.command,
            Some(CliCommand::Msg {
                socket: None,
                pane: None,
                terminal: None,
                message: Message::Reveal {
                    path: PathBuf::from("src/main.rs")
                }
            })
        );
        for args in [
            ["msg", "--socket", "/s", "cd", "d"],
            ["msg", "cd", "d", "--socket", "/s"],
        ] {
            assert_eq!(
                parse(&args).unwrap().command,
                Some(CliCommand::Msg {
                    socket: Some(PathBuf::from("/s")),
                    pane: None,
                    terminal: None,
                    message: Message::Cd {
                        path: PathBuf::from("d")
                    }
                })
            );
        }
        assert!(parse(&["msg"]).is_err());
        assert!(parse(&["msg", "reveal"]).is_err());
        let msg = |args: &[&str]| match parse(args).unwrap().command {
            Some(CliCommand::Msg {
                socket,
                pane,
                terminal,
                message,
            }) => (socket, pane, terminal, message),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            msg(&["msg", "do", "move_down", "--count", "3", "--pane", "p1"]),
            (
                None,
                Some("p1".into()),
                None,
                Message::Do {
                    action: "move_down".into(),
                    count: 3
                }
            )
        );
        assert_eq!(
            msg(&["msg", "--terminal", "t1", "do", "toggle_mark"]).3,
            Message::Do {
                action: "toggle_mark".into(),
                count: 1
            }
        );
        assert_eq!(
            msg(&["msg", "run", "Zip it"]).3,
            Message::Run {
                name: "Zip it".into()
            }
        );
        assert_eq!(msg(&["msg", "state"]).3, Message::State);
        assert_eq!(
            msg(&["msg", "plan", "-"]).3,
            Message::Plan {
                file: "-".into(),
                no_wait: false
            }
        );
        assert_eq!(
            msg(&["msg", "plan", "p.json", "--no-wait", "--pane", "p1"]).3,
            Message::Plan {
                file: "p.json".into(),
                no_wait: true
            }
        );
        assert!(parse(&["msg", "plan"]).is_err());
        assert_eq!(msg(&["msg", "list"]).3, Message::List);
        assert!(parse(&["msg", "do"]).is_err());
        assert!(parse(&["msg", "do", "move_down", "--count", "0"]).is_err());
        assert!(parse(&["msg", "do", "move_down", "--count", "10001"]).is_err());
        // One way to name the kura.
        assert!(parse(&["msg", "--socket", "/s", "--pane", "p", "state"]).is_err());
        assert!(parse(&["msg", "--pane", "p", "--terminal", "t", "state"]).is_err());
        assert!(parse(&["msg", "rm", "x"]).is_err());
        // A directory named like the subcommand needs a path spelling.
        assert_eq!(
            parse(&["./msg"]).unwrap().left,
            Some(PathBuf::from("./msg"))
        );
    }

    #[test]
    fn config_and_agent_guide_subcommands() {
        let config = |args: &[&str]| match parse(args).unwrap().command {
            Some(CliCommand::Config { action }) => action,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            config(&["config", "check"]),
            ConfigAction::Check {
                file: None,
                json: false
            }
        );
        assert_eq!(
            config(&["config", "check", "--json", "my.toml"]),
            ConfigAction::Check {
                file: Some(PathBuf::from("my.toml")),
                json: true
            }
        );
        assert_eq!(config(&["config", "schema"]), ConfigAction::Schema);
        assert_eq!(config(&["config", "path"]), ConfigAction::Path);
        assert!(parse(&["config"]).is_err());
        assert!(parse(&["config", "edit"]).is_err());
        assert_eq!(
            parse(&["agent-guide"]).unwrap().command,
            Some(CliCommand::AgentGuide {
                install: None,
                project: false,
                force: false
            })
        );
        assert_eq!(
            parse(&["agent-guide", "--install", "claude", "--project", "--force"])
                .unwrap()
                .command,
            Some(CliCommand::AgentGuide {
                install: Some(Agent::Claude),
                project: true,
                force: true
            })
        );
        assert!(parse(&["agent-guide", "--install", "vim"]).is_err());
        assert_eq!(parse(&["mcp"]).unwrap().command, Some(CliCommand::Mcp));
        assert!(parse(&["mcp", "x"]).is_err());
        assert_eq!(
            parse(&["./mcp"]).unwrap().left,
            Some(PathBuf::from("./mcp"))
        );
        // --project and --force only with --install.
        assert!(parse(&["agent-guide", "--force"]).is_err());
        assert!(parse(&["agent-guide", "--project"]).is_err());
        // A directory named config needs a path spelling.
        assert_eq!(
            parse(&["./config"]).unwrap().left,
            Some(PathBuf::from("./config"))
        );
    }

    #[test]
    fn resolve_dir_defaults_to_cwd_and_joins_relative_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().canonicalize().unwrap();
        fs::create_dir(cwd.join("sub")).unwrap();
        assert_eq!(resolve_dir(None, &cwd).unwrap(), cwd);
        assert_eq!(
            resolve_dir(Some(Path::new("sub")), &cwd).unwrap(),
            cwd.join("sub")
        );
        assert_eq!(resolve_dir(Some(Path::new("sub/..")), &cwd).unwrap(), cwd);
        assert_eq!(
            resolve_dir(Some(&cwd.join("sub")), Path::new("/")).unwrap(),
            cwd.join("sub")
        );
    }

    #[test]
    fn resolve_dir_rejects_missing_paths_and_files() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path();
        fs::write(cwd.join("file"), "x").unwrap();
        assert!(resolve_dir(Some(Path::new("missing")), cwd).is_err());
        assert_eq!(
            resolve_dir(Some(Path::new("file")), cwd).unwrap_err(),
            "file: Not a directory"
        );
    }
}
