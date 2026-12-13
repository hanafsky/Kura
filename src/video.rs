//! `w`: play a video in the terminal with mpv, suspending the TUI meanwhile
//! (like the editor, see [`crate::editor`]). `q` in mpv comes back.
//!
//! mpv draws with the image protocol kura uses for its previews
//! ([`vo_args`]): kitty graphics (without shared memory, which herdr and
//! ssh do not pass on), sixel, or text (`tct`) otherwise, also while the
//! cell size is not known (a herdr plugin pane before its first resize),
//! even when the previews use Kitty with a guessed cell size: mpv needs
//! the window size in pixels ([`App::video_protocol`]).
//! `[preview] video_player` replaces the whole command.
//!
//! Inside the TUI herdr, kura's pane is zoomed while the video plays and
//! put back as it was afterwards ([`App::zoom_for_video`]).
//!
//! The path is one argument, never handed to a shell, after `--` in the
//! default command so that a name starting with `-` is not an option.
//! Videos on an ssh host are refused: mpv runs here and the file is
//! there (kura running on that host, e.g. with herdr --remote, plays them
//! with that host's mpv).

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;

use ratatui::{backend::Backend, Terminal};
use ratatui_image::picker::ProtocolType;

use crate::app::{fs_error_message, App};
use crate::i18n::{Text, Tr};

/// The player of the default command.
pub const MPV: &str = "mpv";

/// Placeholder of `[preview] video_player` for the video's path.
pub const PATH_VAR: &str = "{path}";

/// `w` on something else than a video.
pub const ONLY_VIDEOS: Tr = Tr::new("Only videos can be played", "再生できるのは動画だけ");

/// `w` in a pane on an ssh host.
pub const REMOTE_REFUSED: Tr = Tr::new(
    "Videos on an ssh host cannot be played yet (kura running on that host, e.g. with herdr --remote, plays them there)",
    "ssh の接続先の動画はまだ再生できない（接続先で kura を動かせば、herdr --remote などで再生できる）",
);

/// Added to the default command: mpv stays on the last frame at the end.
pub const KEEP_OPEN: &str = "--keep-open=yes";

/// Oldest mpv with `--vo=kitty`.
pub const MPV_KITTY_VERSION: &str = "0.36";

/// mpv's `--vo` (and its options) for the image protocol kura uses;
/// `tmux`: kura runs inside tmux. iTerm2's protocol has no video output
/// in mpv: it draws with text, like a terminal without graphics.
pub fn vo_args(protocol: ProtocolType, tmux: bool) -> Vec<&'static str> {
    match protocol {
        // No shared memory (mpv's default, said anyway): herdr and ssh do
        // not pass it on.
        ProtocolType::Kitty if tmux => vec![
            "--vo=kitty",
            "--vo-kitty-use-shm=no",
            "--vo-kitty-auto-multiplexer-passthrough=yes",
        ],
        ProtocolType::Kitty => vec!["--vo=kitty", "--vo-kitty-use-shm=no"],
        ProtocolType::Sixel => vec!["--vo=sixel"],
        // tct does not keep in step with mpv's own lines on the terminal.
        ProtocolType::Iterm2 | ProtocolType::Halfblocks => vec!["--vo=tct", "--really-quiet"],
    }
}

/// Whether kura runs inside tmux (`$TMUX`).
fn in_tmux() -> bool {
    let var = |k: &str| std::env::var(k).ok();
    tmux_is_kuras(var("TERM_PROGRAM").as_deref(), var("TMUX").as_deref())
}

/// Whether `TMUX` says kura's terminal is a tmux pane: not in the
/// terminal of Orca or T3 Code ([`crate::ade::app_terminal`]), where it
/// came down from where the app was started and nothing passes the
/// pictures on.
fn tmux_is_kuras(term_program: Option<&str>, tmux: Option<&str>) -> bool {
    tmux.is_some_and(|v| !v.is_empty()) && crate::ade::app_terminal(term_program).is_none()
}

/// The command to run, before the program is looked up: the words of
/// `[preview] video_player` with `{path}` filled in (the path added at the
/// end when no word is `{path}`), or mpv with [`vo_args`] and
/// [`KEEP_OPEN`].
pub fn command_words(
    custom: Option<&[String]>,
    protocol: ProtocolType,
    tmux: bool,
    path: &Path,
) -> (String, Vec<OsString>) {
    match custom.and_then(|w| w.split_first()) {
        Some((program, rest)) => {
            let mut args: Vec<OsString> = rest
                .iter()
                .map(|w| {
                    if w == PATH_VAR {
                        path.as_os_str().to_os_string()
                    } else {
                        OsString::from(w)
                    }
                })
                .collect();
            if !rest.iter().any(|w| w == PATH_VAR) {
                args.push(path.as_os_str().to_os_string());
            }
            (program.clone(), args)
        }
        None => {
            let mut args: Vec<OsString> = vo_args(protocol, tmux)
                .into_iter()
                .map(OsString::from)
                .collect();
            // Stops on the last frame (← goes back) instead of ending at
            // the end: only q comes back to kura.
            args.push(KEEP_OPEN.into());
            args.push("--".into());
            args.push(path.as_os_str().to_os_string());
            (MPV.to_string(), args)
        }
    }
}

/// Where `program` is: itself when it names a path (has a `/`; relative
/// to kura's working folder, no `~`), else the first one in the
/// directories of `path_var` (a `PATH` value). Only an executable file.
pub fn find(program: &str, path_var: Option<&OsStr>) -> Option<PathBuf> {
    if program.contains(std::path::MAIN_SEPARATOR) || program.contains('/') {
        let p = PathBuf::from(program);
        return crate::document::is_executable(&p).then_some(p);
    }
    #[cfg(windows)]
    let exe = format!("{program}.exe");
    #[cfg(windows)]
    let program = exe.as_str();
    crate::document::find_program(program, path_var, &[])
}

/// The message for a player that is not there, with how to install mpv.
pub fn not_found_message(program: &str) -> Text {
    if program == MPV {
        Text::from(Tr::new(
            "mpv not found: install it to play videos (brew install mpv / sudo apt install mpv)",
            "mpv が見つからない: 動画の再生には mpv が要る（brew install mpv / sudo apt install mpv で入る）",
        ))
    } else {
        crate::i18n::tt!(
            "{program} not found ([preview] video_player)",
            "{program} が見つからない（[preview] video_player）"
        )
    }
}

/// A video to play, with the command ready ([`App::play_selected`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Play {
    /// The program as written (for messages).
    pub name: String,
    /// Where it was found.
    pub program: PathBuf,
    pub args: Vec<OsString>,
    /// The video.
    pub video: PathBuf,
    /// The default command (mpv with [`vo_args`]), not `[preview]
    /// video_player`.
    pub default: bool,
}

impl Play {
    /// The command for `path`, or why it cannot run (the player is not
    /// found in `path_var`).
    pub fn prepare(
        custom: Option<&[String]>,
        protocol: ProtocolType,
        path: &Path,
        path_var: Option<&OsStr>,
    ) -> Result<Play, Text> {
        let (name, args) = command_words(custom, protocol, in_tmux(), path);
        match find(&name, path_var) {
            Some(program) => Ok(Play {
                name,
                program,
                args,
                video: path.to_path_buf(),
                default: custom.is_none_or(<[std::string::String]>::is_empty),
            }),
            None => Err(not_found_message(&name)),
        }
    }

    pub fn command(&self) -> std::process::Command {
        let mut cmd = std::process::Command::new(&self.program);
        cmd.args(&self.args);
        cmd
    }

    /// The default command drawn with `protocol` (it may have changed
    /// since [`Play::prepare`]: the cell size became known).
    pub fn draw_with(&mut self, protocol: ProtocolType) {
        if self.default {
            self.args = command_words(None, protocol, in_tmux(), &self.video).1;
        }
    }

    /// Run the player and wait for it. Ctrl-C and Ctrl-\\ stop the player,
    /// not kura (both are in the foreground process group while the
    /// terminal is not in raw mode).
    pub fn run(&self) -> io::Result<ExitStatus> {
        let mut child = self.command().spawn()?;
        // After the spawn, so that the player keeps the default handling.
        #[cfg(unix)]
        let _ignore = crate::ssh::IgnoreInterrupt::signals(&[libc::SIGINT, libc::SIGQUIT]);
        child.wait()
    }
}

impl App {
    /// `w` in the file list and the preview: queue the video under the
    /// cursor for the player (the event loop hands it the terminal, see
    /// [`play`]), or say why not.
    pub fn play_selected(&mut self) {
        let pane = self.current_pane();
        let Some(entry) = pane.items.get(pane.selected) else {
            return;
        };
        let path = entry.path().to_path_buf();
        if entry.is_dir || !crate::media::is_video(&path) {
            self.notify_info(ONLY_VIDEOS);
            return;
        }
        if pane.local_dir().is_none() {
            self.notify_info(REMOTE_REFUSED);
            return;
        }
        let protocol = self.video_protocol();
        let custom = crate::config::settings().video_player();
        match Play::prepare(
            custom.as_deref(),
            protocol,
            &path,
            self.video_path_var.as_deref(),
        ) {
            Ok(play) => self.pending.play = Some(play),
            Err(text) => self.notify_error(text),
        }
    }

    /// The protocol the player draws with: the previews', but half blocks
    /// (text) while the cell size is not known, also when the previews use
    /// Kitty with a guessed cell size ([`crate::graphics::GUESSED_CELL`]):
    /// mpv's kitty output needs the window size in pixels.
    pub fn video_protocol(&self) -> ProtocolType {
        if self.graphics_retry.is_some() {
            ProtocolType::Halfblocks
        } else {
            self.preview.picker().protocol_type()
        }
    }
}

/// Hand the terminal to the player, then restore the TUI, redraw from
/// scratch and load the preview images again (the player's kitty output
/// may have deleted the ones kura sent). A failure goes to the status
/// line.
///
/// Inside the TUI herdr the pane is zoomed first; zooming resizes it, so
/// the cell size may become known then and the default command draws
/// with the real protocol. Afterwards the pane goes back as it was (still
/// zoomed for the full-screen preview).
pub fn play<B: Backend<Error = io::Error>>(
    terminal: &mut Terminal<B>,
    app: &mut App,
    p: &Play,
) -> io::Result<()> {
    let mut p = p.clone();
    app.zoom_for_video();
    app.on_resize();
    p.draw_with(app.video_protocol());
    crate::terminal::restore();
    let saved = crate::terminal::save();
    let result = p.run();
    saved.put_back();
    crate::terminal::enter()?;
    app.sync_pane_zoom();
    app.on_resize();
    terminal.clear()?;
    app.preview.set_picker(app.preview.picker());
    if let Some(text) = finished_message(&p, result) {
        app.notify_error(text);
    }
    Ok(())
}

/// mpv's exit status when stopped by a signal (Ctrl-C) or another
/// quit command than `q`: not a failure.
const MPV_STOPPED: i32 = 4;

/// mpv's exit status when it could not start, e.g. a `--vo` it does not
/// have (kitty before [`MPV_KITTY_VERSION`]).
const MPV_FAILED: i32 = 1;

/// The status line message for a player that did not end well.
fn finished_message(p: &Play, result: io::Result<ExitStatus>) -> Option<String> {
    let mpv = p.name == MPV;
    match result {
        Ok(status) if mpv && status.code() == Some(MPV_STOPPED) => None,
        Ok(status) if mpv && p.default && status.code() == Some(MPV_FAILED) => {
            let exited = crate::editor::exit_message(&p.name, status)?;
            Some(crate::i18n::tf!(
                "{exited} (an mpv older than {MPV_KITTY_VERSION} has no --vo=kitty: [preview] video_player can use --vo=tct)",
                "{exited}（{MPV_KITTY_VERSION} より古い mpv には --vo=kitty がない。[preview] video_player で --vo=tct に差し替えられる）"
            ))
        }
        Ok(status) => crate::editor::exit_message(&p.name, status),
        Err(e) => Some(fs_error_message(&e, &p.program)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::MessageLevel;
    use crate::command::Command;
    use ratatui_image::picker::Picker;
    use std::fs;

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    #[test]
    fn a_tmux_handed_down_by_orca_or_t3_code_is_not_kuras() {
        let tmux = Some("/tmp/tmux-501/default,1,0");
        assert!(tmux_is_kuras(None, tmux));
        // tmux started inside the app's terminal names itself.
        assert!(tmux_is_kuras(Some("tmux"), tmux));
        assert!(!tmux_is_kuras(Some("Orca"), tmux));
        assert!(!tmux_is_kuras(Some("t3code"), tmux));
        assert!(!tmux_is_kuras(None, None));
        assert!(!tmux_is_kuras(None, Some("")));
        // So mpv is not told to wrap its pictures for tmux there.
        let words = |tmux| command_words(None, ProtocolType::Kitty, tmux, Path::new("/v.mp4")).1;
        let wrap = OsString::from("--vo-kitty-auto-multiplexer-passthrough=yes");
        assert!(words(tmux_is_kuras(None, tmux)).contains(&wrap));
        assert!(!words(tmux_is_kuras(Some("Orca"), tmux)).contains(&wrap));
    }

    #[test]
    fn the_video_output_follows_the_image_protocol() {
        assert_eq!(
            vo_args(ProtocolType::Kitty, false),
            ["--vo=kitty", "--vo-kitty-use-shm=no"]
        );
        assert_eq!(
            vo_args(ProtocolType::Kitty, true),
            [
                "--vo=kitty",
                "--vo-kitty-use-shm=no",
                "--vo-kitty-auto-multiplexer-passthrough=yes"
            ]
        );
        assert_eq!(vo_args(ProtocolType::Sixel, true), ["--vo=sixel"]);
        assert_eq!(
            vo_args(ProtocolType::Iterm2, false),
            ["--vo=tct", "--really-quiet"]
        );
        // Also the stand-in while the cell size is not known.
        assert_eq!(
            vo_args(ProtocolType::Halfblocks, false),
            ["--vo=tct", "--really-quiet"]
        );
    }

    #[test]
    fn the_default_command_follows_a_protocol_found_later() {
        let path = Path::new("/v/a.mp4");
        let (name, args) = command_words(None, ProtocolType::Halfblocks, false, path);
        let mut play = Play {
            name,
            program: PathBuf::from("/bin/mpv"),
            args,
            video: path.to_path_buf(),
            default: true,
        };
        play.draw_with(ProtocolType::Sixel);
        assert_eq!(play.args, os(&["--vo=sixel", KEEP_OPEN, "--", "/v/a.mp4"]));
        // `[preview] video_player` is left as written.
        let mut custom = Play {
            args: os(&["--vo=tct", "/v/a.mp4"]),
            default: false,
            ..play
        };
        custom.draw_with(ProtocolType::Kitty);
        assert_eq!(custom.args, os(&["--vo=tct", "/v/a.mp4"]));
    }

    #[test]
    fn the_default_command_puts_the_path_after_dashes() {
        let path = Path::new("/v/-rf movie.mp4");
        let (program, args) = command_words(None, ProtocolType::Kitty, false, path);
        assert_eq!(program, "mpv");
        assert_eq!(
            args,
            os(&[
                "--vo=kitty",
                "--vo-kitty-use-shm=no",
                KEEP_OPEN,
                "--",
                "/v/-rf movie.mp4"
            ])
        );
        let (_, args) = command_words(None, ProtocolType::Halfblocks, false, path);
        assert_eq!(
            args,
            os(&[
                "--vo=tct",
                "--really-quiet",
                KEEP_OPEN,
                "--",
                "/v/-rf movie.mp4"
            ])
        );
    }

    #[test]
    fn the_config_replaces_the_command() {
        let path = Path::new("/v/a b.mkv");
        let words: Vec<String> = ["mpv", "--vo=tct", "--mute=yes", "--", "{path}"]
            .map(String::from)
            .to_vec();
        let (program, args) = command_words(Some(&words), ProtocolType::Kitty, true, path);
        assert_eq!(program, "mpv");
        // No `--vo` of kura's own.
        assert_eq!(args, os(&["--vo=tct", "--mute=yes", "--", "/v/a b.mkv"]));

        // Without `{path}`, the path is the last argument.
        let words: Vec<String> = ["vlc", "-I", "ncurses"].map(String::from).to_vec();
        let (program, args) = command_words(Some(&words), ProtocolType::Sixel, false, path);
        assert_eq!(program, "vlc");
        assert_eq!(args, os(&["-I", "ncurses", "/v/a b.mkv"]));

        // Only a whole word is replaced.
        let words: Vec<String> = ["p", "x{path}"].map(String::from).to_vec();
        let (_, args) = command_words(Some(&words), ProtocolType::Sixel, false, path);
        assert_eq!(args, os(&["x{path}", "/v/a b.mkv"]));
    }

    #[cfg(unix)]
    #[test]
    fn a_player_given_by_path_must_be_executable() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain");
        fs::write(&plain, "").unwrap();
        assert_eq!(find(plain.to_str().unwrap(), None), None);
        fake_player(dir.path(), "player", 0);
        let player = dir.path().join("player");
        assert_eq!(find(player.to_str().unwrap(), None), Some(player.clone()));
        // Not looked up in PATH by its name only when it has a `/`.
        assert_eq!(find("player", Some(dir.path().as_os_str())), Some(player));
    }

    #[test]
    fn a_missing_player_says_how_to_install_mpv() {
        let empty = tempfile::tempdir().unwrap();
        let err = Play::prepare(
            None,
            ProtocolType::Kitty,
            Path::new("/v/a.mp4"),
            Some(empty.path().as_os_str()),
        )
        .unwrap_err();
        let text = err.en;
        assert!(text.contains("mpv"), "{text}");
        assert!(text.contains("brew install mpv"), "{text}");
        assert!(text.contains("apt install mpv"), "{text}");

        let words = vec!["myplayer".to_string()];
        let err = Play::prepare(
            Some(&words),
            ProtocolType::Kitty,
            Path::new("/v/a.mp4"),
            Some(empty.path().as_os_str()),
        )
        .unwrap_err();
        assert!(err.en.contains("myplayer"));
        assert!(err.en.contains("video_player"));
    }

    /// A fake mpv in a folder of its own, writing one argument per line
    /// to `args` next to it.
    #[cfg(unix)]
    fn fake_player(dir: &Path, name: &str, exit: i32) -> PathBuf {
        crate::document::tests::write_script(
            &dir.join(name),
            &format!(
                "for a in \"$@\"; do printf '%s\\n' \"$a\"; done > \"$(dirname \"$0\")/args\"\nexit {exit}"
            ),
        );
        dir.join("args")
    }

    /// Run `play` with HOME, XDG_* and TMPDIR in `tmp`.
    #[cfg(unix)]
    fn run_isolated(play: &Play, tmp: &Path) -> ExitStatus {
        play.command()
            .env("HOME", tmp)
            .env("XDG_CONFIG_HOME", tmp.join("config"))
            .env("XDG_CACHE_HOME", tmp.join("cache"))
            .env("XDG_DATA_HOME", tmp.join("data"))
            .env("XDG_STATE_HOME", tmp.join("state"))
            .env("TMPDIR", tmp)
            .status()
            .unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn the_fake_mpv_gets_one_argument_per_word() {
        let bin = tempfile::tempdir().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let args_file = fake_player(bin.path(), "mpv", 0);
        let path = Path::new("/videos/--help me.mp4");
        let play = Play::prepare(
            None,
            ProtocolType::Sixel,
            path,
            Some(bin.path().as_os_str()),
        )
        .unwrap();
        assert_eq!(play.program, bin.path().join("mpv"));
        assert!(run_isolated(&play, tmp.path()).success());
        assert_eq!(
            fs::read_to_string(&args_file).unwrap(),
            "--vo=sixel\n--keep-open=yes\n--\n/videos/--help me.mp4\n"
        );

        // `[preview] video_player`: no --keep-open of kura's.
        let words: Vec<String> =
            crate::external::split_words("mpv --vo=tct '{path}' --loop").unwrap();
        let play = Play::prepare(
            Some(&words),
            ProtocolType::Kitty,
            path,
            Some(bin.path().as_os_str()),
        )
        .unwrap();
        assert!(run_isolated(&play, tmp.path()).success());
        assert_eq!(
            fs::read_to_string(&args_file).unwrap(),
            "--vo=tct\n/videos/--help me.mp4\n--loop\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_run_is_said_in_the_status_line() {
        let bin = tempfile::tempdir().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        fake_player(bin.path(), "mpv", 2);
        let play = Play::prepare(
            None,
            ProtocolType::Kitty,
            Path::new("/v/a.mp4"),
            Some(bin.path().as_os_str()),
        )
        .unwrap();
        let status = run_isolated(&play, tmp.path());
        let msg = finished_message(&play, Ok(status)).unwrap();
        assert!(msg.contains("mpv") && msg.contains('2'), "{msg}");
        assert!(!msg.contains("video_player"), "{msg}");

        // Status 1: maybe too old for --vo=kitty.
        fake_player(bin.path(), "mpv", 1);
        let failed = run_isolated(&play, tmp.path());
        let msg = finished_message(&play, Ok(failed)).unwrap();
        assert!(msg.contains("0.36") && msg.contains("--vo=tct"), "{msg}");
        let custom = Play {
            default: false,
            ..play.clone()
        };
        let msg = finished_message(&custom, Ok(failed)).unwrap();
        assert!(!msg.contains("0.36"), "{msg}");

        fake_player(bin.path(), "mpv", 0);
        let ok = run_isolated(&play, tmp.path());
        assert_eq!(finished_message(&play, Ok(ok)), None);

        // Ctrl-C in mpv.
        fake_player(bin.path(), "mpv", 4);
        let stopped = run_isolated(&play, tmp.path());
        assert_eq!(finished_message(&play, Ok(stopped)), None);
        let vlc = Play {
            name: "vlc".into(),
            ..play.clone()
        };
        assert!(finished_message(&vlc, Ok(stopped)).is_some());

        let gone = io::Error::from(io::ErrorKind::NotFound);
        assert!(finished_message(&play, Err(gone)).is_some());
    }

    #[test]
    fn videos_are_drawn_as_text_while_the_cell_size_is_guessed() {
        // #242: the previews use Kitty with a guessed cell size, but mpv's
        // kitty output needs the window size in pixels.
        let dir = tempfile::tempdir().unwrap();
        let (picker, info, retry) = crate::graphics::detected_in_a_herdr_plugin_pane();
        let mut app = App::with_dir(picker, dir.path().to_path_buf()).unwrap();
        app.graphics_retry = retry.clone();
        assert_eq!(app.preview.picker().protocol_type(), ProtocolType::Kitty);
        assert_eq!(app.video_protocol(), ProtocolType::Halfblocks);

        // Once the cell size is known: the previews' protocol.
        let (picker, _) = retry.unwrap().with_cell_size((12, 32));
        app.set_picker(picker, info);
        assert_eq!(app.video_protocol(), ProtocolType::Kitty);
    }

    fn app_in(dir: &Path) -> App {
        let mut app = App::with_dir(Picker::halfblocks(), dir.to_path_buf()).unwrap();
        app.video_path_var = None;
        app
    }

    fn select(app: &mut App, name: &str) {
        let pane = app.current_pane_mut();
        pane.selected = pane
            .items
            .iter()
            .position(|e| e.file_name() == name)
            .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn w_queues_the_video_under_the_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        fake_player(bin.path(), "mpv", 0);
        fs::write(dir.path().join("-clip.MP4"), b"").unwrap();
        let mut app = app_in(dir.path());
        app.video_path_var = Some(bin.path().as_os_str().to_os_string());
        select(&mut app, "-clip.MP4");
        assert!(app.apply(Command::PlayVideo).is_continue());
        let play = app.pending.play.take().expect("queued");
        assert_eq!(play.program, bin.path().join("mpv"));
        let video = app.current_pane().selected_path().unwrap();
        // Halfblocks: drawn with text.
        assert_eq!(
            play.args,
            vec![
                OsString::from("--vo=tct"),
                OsString::from("--really-quiet"),
                OsString::from(KEEP_OPEN),
                OsString::from("--"),
                video.into_os_string()
            ]
        );
        assert!(app.message.is_none());
    }

    #[test]
    fn w_refuses_what_is_not_a_video() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.png"), b"").unwrap();
        fs::create_dir(dir.path().join("d.mp4")).unwrap();
        let mut app = app_in(dir.path());
        for name in ["a.png", "d.mp4"] {
            select(&mut app, name);
            let _ = app.apply(Command::PlayVideo);
            assert!(app.pending.play.is_none());
            let msg = app.message.take().unwrap();
            assert_eq!(msg.level, MessageLevel::Info);
            assert_eq!(msg.text, ONLY_VIDEOS.en);
        }
    }

    #[test]
    fn w_without_mpv_says_how_to_install_it() {
        let dir = tempfile::tempdir().unwrap();
        let empty = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.webm"), b"").unwrap();
        let mut app = app_in(dir.path());
        app.video_path_var = Some(empty.path().as_os_str().to_os_string());
        select(&mut app, "a.webm");
        let _ = app.apply(Command::PlayVideo);
        assert!(app.pending.play.is_none());
        let msg = app.message.take().unwrap();
        assert_eq!(msg.level, MessageLevel::Error);
        assert!(msg.text.contains("brew install mpv"));
    }

    #[test]
    fn w_plays_from_the_preview_too() {
        let dir = tempfile::tempdir().unwrap();
        let empty = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.mov"), b"").unwrap();
        let mut app = app_in(dir.path());
        app.video_path_var = Some(empty.path().as_os_str().to_os_string());
        select(&mut app, "a.mov");
        app.mode = crate::mode::Mode::Preview;
        let _ = app.apply(Command::PlayVideo);
        // Reached the lookup of mpv (none here).
        assert!(app.message.take().unwrap().text.contains("mpv"));
        // Elsewhere it does nothing.
        app.mode = crate::mode::Mode::Help {
            of: crate::keymap::KeyMode::Filer,
            rows: Vec::new(),
            selected: 0,
            back: Box::new(crate::mode::Mode::Filer),
        };
        let _ = app.apply(Command::PlayVideo);
        assert!(app.message.is_none());
    }

    #[test]
    fn w_refuses_a_video_on_an_ssh_host() {
        use crate::vfs::{mem::MemFs, Location};
        let fs = MemFs::with(&["/r"], &[("/r/a.mp4", "x")]);
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_in(dir.path());
        let remote = Location::Remote {
            host: "web".into(),
            path: "/r".into(),
        };
        app.left = crate::app::Pane::with_fs(fs, remote).unwrap();
        select(&mut app, "a.mp4");
        let _ = app.apply(Command::PlayVideo);
        assert!(app.pending.play.is_none());
        assert_eq!(app.message.take().unwrap().text, REMOTE_REFUSED.en);
    }
}
