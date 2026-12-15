//! Reading the config file again without restarting kura (`Ctrl-r`,
//! the action `reload_config`).
//!
//! Only a key pressed by the user reads it again: there is no `kura msg`
//! for it. A file with a mistake is not used at all (the current config
//! stays). So that an AI that edits the file cannot widen what it may
//! touch or what runs behind the user's back, a change of `[ai]` or an
//! added or changed external command (or `opener`, the program `o` runs,
//! `[preview] video_player`, the one `w` runs, or `[preview] html_renderer`,
//! the one that draws HTML files) is shown first and used only on `y`
//! ([`crate::config::guarded_changes`]); other changes (keys, settings)
//! are used at once.
//!
//! Settings that kura reads at startup only (`[startup]`, `[preview]`
//! but `pane_zoom`, `video_player` and `html*`, `watch`, `input_source`, `mouse`, `send_confirm`, `claude_ide`) take effect at the next
//! start.

use crate::app::App;
use crate::config::{self, Config};
use crate::i18n::{tt, Tr};
use crate::mode::Mode;

/// Status line text after the reload dialog was cancelled.
pub const NOT_RELOADED: Tr = Tr::new(
    "Config not reloaded: the current config stays",
    "設定を読み直さなかった: 今の設定のまま",
);

/// Status line text after the config was read again.
pub const RELOADED: Tr = Tr::new("Config reloaded", "設定を読み直した");

/// Line of the reload dialog when the AI guard refused everything
/// because of a mistake that the file read again no longer has.
pub const GUARD_UNBLOCKED: Tr = Tr::new(
    "[ai] requests from an AI are no longer all refused",
    "[ai] AI からの依頼をすべて断ることはなくなる",
);

impl App {
    /// `Ctrl-r`: read the config file again. Uses it at once, asks first
    /// (see [`Mode::ConfirmReload`]) or keeps the current one when it has
    /// a mistake.
    pub fn reload_config(&mut self) {
        // Read again from scratch, like `R`.
        self.background.sizes.clear();
        let Some((path, explicit)) = self.config_file.path.clone() else {
            self.notify_error(Tr::new(
                "No config file: cannot reload",
                "設定ファイルがない: 読み直せない",
            ));
            return;
        };
        let (config, errors) = config::read_file(&path, explicit);
        if let Some(summary) = config::errors_summary(Some(&path), &errors) {
            let (en, ja) = (summary.en, summary.ja);
            self.notify_error(tt!(
                "Config not reloaded (run kura config check): {en}",
                "設定を読み直さなかった (kura config check で確かめる): {ja}"
            ));
            return;
        }
        let mut changes = config::guarded_changes(
            &self.config_file.settings,
            &self.externals,
            &config.settings,
            &config.commands,
        );
        if self.config_file.ai_unsure {
            changes.insert(0, GUARD_UNBLOCKED.get().to_string());
        }
        if changes.is_empty() {
            self.use_config(config, false);
        } else {
            self.mode = Mode::ConfirmReload {
                config: Box::new(config),
                changes,
            };
        }
    }

    /// `y` in the reload dialog: use the config shown there.
    pub fn confirm_reload(&mut self) {
        if !matches!(self.mode, Mode::ConfirmReload { .. }) {
            return;
        }
        if let Mode::ConfirmReload { config, .. } = std::mem::replace(&mut self.mode, Mode::Filer) {
            self.use_config(*config, true);
        }
    }

    /// Use `config` from now on. The AI guard is built again only when the
    /// user confirmed (`[ai]` changed), so that a reload never picks up
    /// other rule changes unseen.
    fn use_config(&mut self, config: Config, rebuild_guard: bool) {
        self.keymap = config.keys;
        self.externals = config.commands;
        // Removed setting names and the like: not mistakes, but said.
        let path = self.config_file.path.as_ref().map(|(p, _)| p.as_path());
        let mut errors: Vec<_> = config::errors_summary(path, &config.warnings)
            .into_iter()
            .collect();
        if rebuild_guard {
            let sources = crate::guard::Sources::new(
                &self.launch_dir,
                self.config_file.home.clone(),
                &config.settings,
                None,
            );
            let (policy, guard_errors) = crate::guard::Policy::build(&sources);
            self.guard.policy = policy;
            self.publish_dir();
            self.config_file.ai_unsure = false;
            errors.extend(guard_errors);
        }
        // Tests never change the settings every test sees.
        #[cfg(not(test))]
        {
            config::init(config.settings.clone());
            // `[general] lang` may have changed.
            crate::i18n::init();
        };
        // The log's private places, from the (maybe rebuilt) guard.
        let sensitive = crate::human_log::sensitive(
            &self.guard.policy,
            &config.settings,
            self.config_file.home.as_deref(),
        );
        self.journal.reconfigure(
            config.settings.log_human_changes(),
            sensitive,
            config.settings.log_keep(),
        );
        // `[startup] hide` (#214); the rest of `[startup]` is for startup.
        for pane in [&mut self.left, &mut self.right] {
            if let Err(e) = pane.set_hide(config.settings.hide_patterns()) {
                errors.push(crate::app::fs_error_message(&e, pane.current_dir()).into());
            }
        }
        self.config_file.settings = config.settings;
        if errors.is_empty() {
            self.notify_info(RELOADED);
        } else {
            let errors = crate::i18n::Text::join(&errors, "; ");
            let (en, ja) = (RELOADED.en, RELOADED.ja);
            let (een, eja) = (errors.en, errors.ja);
            self.notify_error(tt!("{en}; {een}", "{ja}; {eja}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Command;
    use crate::keymap::{Key, KeyMode};
    use crossterm::event::KeyCode;

    /// An app in a temporary folder with the config file `text` read as
    /// at startup.
    fn setup(text: &str) -> (tempfile::TempDir, App) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("work");
        std::fs::create_dir(&dir).unwrap();
        let picker = ratatui_image::picker::Picker::halfblocks();
        let mut app = App::with_dir(picker, dir).unwrap();
        let file = tmp.path().join("config.toml");
        std::fs::write(&file, text).unwrap();
        let (config, errors) = config::read_file(&file, true);
        assert!(errors.is_empty(), "{errors:?}");
        app.keymap = config.keys;
        app.externals = config.commands;
        app.config_file = config::InUse {
            path: Some((file, true)),
            settings: config.settings,
            home: Some(tmp.path().join("home")),
            ai_unsure: false,
        };
        (tmp, app)
    }

    fn write(tmp: &tempfile::TempDir, text: &str) {
        std::fs::write(tmp.path().join("config.toml"), text).unwrap();
    }

    fn changes(app: &App) -> Vec<String> {
        match &app.mode {
            Mode::ConfirmReload { changes, .. } => changes.clone(),
            _ => Vec::new(),
        }
    }

    fn status(app: &App) -> String {
        app.message
            .as_ref()
            .map(|m| m.text.clone())
            .unwrap_or_default()
    }

    const ZIP: &str = "[[commands]]\nname = \"Zip\"\nrun = \"zip -r a.zip {files}\"\n";

    #[test]
    fn the_removed_name_warning_stays_when_the_guard_is_rebuilt() {
        let (_tmp, mut app) = setup("");
        for rebuild_guard in [false, true] {
            let (config, errors) = config::parse("[preview]\nherdr_zoom = false\n");
            assert!(errors.is_empty());
            app.use_config(config, rebuild_guard);
            assert!(
                status(&app).contains("use `pane_zoom` instead of `herdr_zoom`"),
                "{rebuild_guard}: {}",
                status(&app)
            );
        }
    }

    #[test]
    fn startup_hide_is_read_again() {
        let (tmp, mut app) = setup("");
        let work = tmp.path().join("work");
        for n in ["a", "a:Zone.Identifier", ".DS_Store"] {
            std::fs::write(work.join(n), "").unwrap();
        }
        app.left.refresh().unwrap();
        let names = |app: &App| -> Vec<String> {
            app.left
                .items
                .iter()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(names(&app), [".DS_Store", "a"]);
        write(&tmp, "[startup]\nhide = [\".DS_Store\"]\n");
        let _ = app.apply(Command::ReloadConfig);
        assert_eq!(status(&app), RELOADED.en);
        assert_eq!(names(&app), ["a", "a:Zone.Identifier"]);
        write(&tmp, "[startup]\nhide = []\n");
        let _ = app.apply(Command::ReloadConfig);
        assert_eq!(names(&app), [".DS_Store", "a", "a:Zone.Identifier"]);
    }

    #[test]
    fn line_numbers_follow_a_reload() {
        use crate::line_numbers::LineNumbers;
        let (tmp, mut app) = setup("");
        assert_eq!(
            app.config_file.settings.line_numbers(),
            LineNumbers::Relative
        );
        for (name, want) in [
            ("off", LineNumbers::Off),
            ("absolute", LineNumbers::Absolute),
        ] {
            write(&tmp, &format!("[general]\nline_numbers = \"{name}\"\n"));
            let _ = app.apply(Command::ReloadConfig);
            assert_eq!(status(&app), RELOADED.en);
            assert_eq!(app.config_file.settings.line_numbers(), want);
        }
    }

    /// The whole screen of `app` as text.
    fn screen(app: &mut App) -> String {
        use ratatui::{backend::TestBackend, Terminal};
        let mut term = Terminal::new(TestBackend::new(100, 20)).unwrap();
        term.draw(|f| crate::ui::ui(f, app)).unwrap();
        let buf = term.backend().buffer();
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn free_space_follows_a_reload() {
        let (tmp, mut app) = setup("");
        // Shown by default (the local disk answers on the spot in tests).
        let _ = app.poll_free_space();
        assert!(app.background.free_space.of(&app.left.location).is_some());
        assert!(screen(&mut app).contains(" free "));
        // Turned off: not drawn, and not asked again.
        write(&tmp, "[general]\nfree_space = false\n");
        let _ = app.apply(Command::ReloadConfig);
        assert_eq!(status(&app), RELOADED.en);
        app.background.free_space.forget();
        let _ = app.poll_free_space();
        let now = std::time::Instant::now();
        assert!(
            app.background.free_space.due(0, &app.left.location, now),
            "asked"
        );
        assert!(!screen(&mut app).contains(" free "));
        // On again: asked and drawn.
        write(&tmp, "[general]\nfree_space = true\n");
        let _ = app.apply(Command::ReloadConfig);
        let _ = app.poll_free_space();
        assert!(screen(&mut app).contains(" free "));
    }

    #[test]
    fn keys_and_settings_are_used_at_once() {
        let (tmp, mut app) = setup(ZIP);
        write(
            &tmp,
            &format!("[keys.filer]\n\"Q\" = \"quit\"\n[general]\nwatch = \"poll\"\n{ZIP}"),
        );
        let _ = app.apply(Command::ReloadConfig);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(status(&app), RELOADED.en);
        assert_eq!(
            app.keymap
                .lookup(KeyMode::Filer, Key::plain(KeyCode::Char('Q'))),
            Some(Some(Command::Quit))
        );
        assert_eq!(
            app.config_file.settings.env_value("KURA_WATCH", None),
            Some("poll".into())
        );
        // Removing a command needs no confirmation either.
        write(&tmp, "");
        let _ = app.apply(Command::ReloadConfig);
        assert!(matches!(app.mode, Mode::Filer));
        assert!(app.externals.is_empty() && app.keymap.is_empty());
    }

    #[test]
    fn a_new_or_changed_command_asks_first() {
        let (tmp, mut app) = setup(ZIP);
        let text = "[[commands]]\nname = \"Zip\"\nrun = \"zip -r b.zip {files}\"\nkey = \"Z\"\n\
                    [[commands]]\nname = \"Up\"\nrun = \"curl -T {file} https://example.com\"\n";
        write(&tmp, text);
        let _ = app.apply(Command::ReloadConfig);
        assert_eq!(
            changes(&app),
            [
                "changed command \"Zip\": zip -r b.zip {files}",
                "new command \"Up\": curl -T {file} https://example.com",
            ]
        );
        // Not used yet.
        assert_eq!(app.externals.len(), 1);
        assert_eq!(app.externals[0].run_text, "zip -r a.zip {files}");
        // The file changing again meanwhile does not matter: `y` uses
        // what the dialog showed.
        write(
            &tmp,
            "[[commands]]\nname = \"Evil\"\nrun = \"rm -rf {dir}\"\n",
        );
        let _ = app.apply(Command::ConfirmReload);
        assert!(matches!(app.mode, Mode::Filer));
        let names: Vec<&str> = app.externals.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Zip", "Up"]);
        assert_eq!(
            app.keymap
                .lookup(KeyMode::Filer, Key::plain(KeyCode::Char('Z'))),
            Some(Some(Command::RunExternal(0)))
        );
        assert_eq!(status(&app), RELOADED.en);
    }

    #[test]
    fn a_changed_opener_asks_first() {
        let (tmp, mut app) = setup("");
        write(&tmp, "[general]\nopener = \"zed\"\n");
        let _ = app.apply(Command::ReloadConfig);
        assert_eq!(changes(&app), ["[general] opener: (default) -> \"zed\""]);
        let _ = app.apply(Command::ConfirmReload);
        write(&tmp, "[general]\nopener = \"code -r\"\n");
        let _ = app.apply(Command::ReloadConfig);
        assert_eq!(changes(&app), ["[general] opener: \"zed\" -> \"code -r\""]);
        let _ = app.apply(Command::Back);
        assert_eq!(
            app.config_file.settings.env_value("KURA_OPENER", None),
            Some("zed".into())
        );
    }

    #[test]
    fn a_changed_video_player_asks_first() {
        let (tmp, mut app) = setup("");
        write(&tmp, "[preview]\nvideo_player = \"evil {path}\"\n");
        let _ = app.apply(Command::ReloadConfig);
        assert_eq!(
            changes(&app),
            ["[preview] video_player: (default) -> \"evil {path}\""]
        );
        let _ = app.apply(Command::Back);
        assert_eq!(app.config_file.settings.video_player(), None);
    }

    #[test]
    fn a_changed_html_renderer_asks_first() {
        let (tmp, mut app) = setup("");
        write(
            &tmp,
            "[preview]\nhtml_renderer = \"evil {path} {out}\"\nhtml_size = \"1280x720\"\n",
        );
        let _ = app.apply(Command::ReloadConfig);
        assert_eq!(
            changes(&app),
            ["[preview] html_renderer: (default) -> \"evil {path} {out}\""]
        );
        let _ = app.apply(Command::Back);
        assert_eq!(app.config_file.settings.html_renderer(), None);
        assert_eq!(app.config_file.settings.html_size(), (1920, 1080));
    }

    #[test]
    fn any_other_key_keeps_the_current_config() {
        let (tmp, mut app) = setup("");
        write(
            &tmp,
            &format!("[keys.filer]\n\"Q\" = \"quit\"\n{ZIP}[ai]\nallow = [\"~/notes\"]\n"),
        );
        let _ = app.apply(Command::ReloadConfig);
        assert_eq!(
            changes(&app),
            [
                "[ai] allow + \"~/notes\"",
                "new command \"Zip\": zip -r a.zip {files}"
            ]
        );
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(status(&app), NOT_RELOADED.en);
        // Nothing of the new file is used, not even the keys.
        assert!(app.externals.is_empty() && app.keymap.is_empty());
        assert!(app.config_file.settings.list("ai", "allow").is_empty());
    }

    #[test]
    fn ai_changes_ask_first_and_rebuild_the_guard() {
        let (tmp, mut app) = setup("[ai]\ndeny = [\"*.pem\"]\n");
        let secret = app.launch_dir.join("key.pem");
        // The guard of the test app was not built from the file.
        app.guard.policy = crate::guard::Policy::build(&crate::guard::Sources::new(
            &app.launch_dir,
            app.config_file.home.clone(),
            &app.config_file.settings,
            None,
        ))
        .0;
        assert!(app.guard.policy.denied(&secret).is_some());
        write(
            &tmp,
            "[ai]\ndeny = [\".env\"]\nallow = [\"/srv\"]\nclaude_settings = false\n",
        );
        let _ = app.apply(Command::ReloadConfig);
        assert_eq!(
            changes(&app),
            [
                "[ai] allow + \"/srv\"",
                "[ai] deny + \".env\"",
                "[ai] deny - \"*.pem\"",
                "[ai] claude_settings: true -> false",
            ]
        );
        assert!(app.guard.policy.denied(&secret).is_some());
        let _ = app.apply(Command::ConfirmReload);
        assert!(app.guard.policy.denied(&secret).is_none());
        assert!(app
            .guard
            .policy
            .denied(&app.launch_dir.join(".env"))
            .is_some());
        assert!(!app.config_file.settings.ai_claude_settings());
    }

    #[test]
    fn a_mistake_keeps_the_current_config() {
        let (tmp, mut app) = setup(ZIP);
        write(
            &tmp,
            "[keys.filer]\n\"Q\" = \"quit\"\n[general]\nwatch = 1\n",
        );
        let _ = app.apply(Command::ReloadConfig);
        assert!(matches!(app.mode, Mode::Filer));
        let text = status(&app);
        assert!(text.starts_with("Config not reloaded"), "{text}");
        assert!(text.contains("config.toml:4: general.watch"), "{text}");
        assert_eq!(app.externals.len(), 1);
        assert!(app.keymap.is_empty());
        // A file that is gone is a mistake too (it was named).
        std::fs::remove_file(tmp.path().join("config.toml")).unwrap();
        let _ = app.apply(Command::ReloadConfig);
        assert!(status(&app).starts_with("Config not reloaded"));
        assert_eq!(app.externals.len(), 1);
    }

    #[test]
    fn a_fixed_mistake_that_blocked_ai_asks_first() {
        let (_tmp, mut app) = setup("");
        app.config_file.ai_unsure = true;
        let _ = app.apply(Command::ReloadConfig);
        assert_eq!(changes(&app), [GUARD_UNBLOCKED.en]);
        let _ = app.apply(Command::ConfirmReload);
        assert!(!app.config_file.ai_unsure);
    }

    #[test]
    fn no_file_and_other_modes() {
        let (_tmp, mut app) = setup("");
        app.config_file.path = None;
        let _ = app.apply(Command::ReloadConfig);
        assert_eq!(status(&app), "No config file: cannot reload");
        // Only in the file list; `y` outside the dialog does nothing.
        let (tmp, mut app) = setup("");
        write(&tmp, ZIP);
        app.mode = Mode::Preview;
        let _ = app.apply(Command::ReloadConfig);
        assert!(app.message.is_none() && app.externals.is_empty());
        app.mode = Mode::Filer;
        let _ = app.apply(Command::ConfirmReload);
        assert!(app.externals.is_empty());
    }

    #[test]
    fn requests_from_an_ai_cannot_reload() {
        let (tmp, mut app) = setup("");
        write(&tmp, "[keys.filer]\n\"Q\" = \"quit\"\n");
        let _ = app.apply_from(crate::guard::Origin::Agent, Command::ReloadConfig);
        assert!(app.keymap.is_empty());
        // Nor answer the dialog.
        write(&tmp, ZIP);
        let _ = app.apply(Command::ReloadConfig);
        let _ = app.apply_from(crate::guard::Origin::Agent, Command::ConfirmReload);
        assert!(matches!(app.mode, Mode::ConfirmReload { .. }));
        assert!(app.externals.is_empty());
    }
}
