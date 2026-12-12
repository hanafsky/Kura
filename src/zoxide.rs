//! zoxide (`z`): the folders zoxide knows, best first, in a directory list
//! (`Mode::Dirs` with [`DirListKind::Zoxide`]) that is narrowed down by
//! typing. Local folders only; nothing happens when zoxide is not there.
//!
//! The folders the user moves to can be handed to `zoxide add`
//! (`[general] zoxide_add`, `KURA_ZOXIDE_ADD`; off by default).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::app::App;
use crate::history::{location_label, DirListKind, DirRow};
use crate::i18n::{tt, Tr};
use crate::migemo::Search;
use crate::mode::Mode;
use crate::vfs::Location;

/// Environment variable (and `[general] zoxide_add`) that hands the
/// folders the user moves to to `zoxide add`.
pub const ADD_ENV: &str = "KURA_ZOXIDE_ADD";

/// The zoxide program and the list being narrowed down.
#[derive(Clone, Debug)]
pub struct Zoxide {
    /// Program run for `zoxide query` and `zoxide add` (a fake one in
    /// tests).
    pub program: OsString,
    /// Whether to run `zoxide add`; `None` reads [`ADD_ENV`] and the
    /// config file at each move. Always `Some(false)` in tests unless a
    /// test sets it, so that no test touches the real zoxide database.
    pub add: Option<bool>,
    /// Every folder of the open list, best first.
    all: Vec<DirRow>,
    /// What was typed to narrow the list down.
    pub query: String,
}

impl Default for Zoxide {
    fn default() -> Self {
        Zoxide {
            program: "zoxide".into(),
            add: cfg!(test).then_some(false),
            all: Vec::new(),
            query: String::new(),
        }
    }
}

/// The folders in the output of `zoxide query --list --score`, in its
/// order (best first). Each line is a score and a path (`  12.5 /a b`);
/// a line without a score (`zoxide query --list`) is a path.
pub fn parse_list(output: &str) -> Vec<PathBuf> {
    output
        .lines()
        .map(|line| line.trim_end_matches('\r').trim_start())
        .filter(|line| !line.is_empty())
        .map(|line| match line.split_once(char::is_whitespace) {
            Some((score, path)) if score.parse::<f64>().is_ok() => path.trim_start(),
            _ => line,
        })
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// Whether a folder shown as `label` (with the home as `~`) at `path`
/// matches what was typed: every word (split at blanks, see [`words`]) is
/// in the label or the path, ignoring case (and read as romaji with
/// migemo, see [`crate::migemo`]).
pub fn matches(label: &str, path: &Path, words: &[Search]) -> bool {
    let path = path.to_string_lossy();
    words
        .iter()
        .all(|word| word.is_match(label) || word.is_match(&path))
}

/// The words of `query` (split at blanks), each made a search by `search`.
pub fn words(query: &str, search: impl FnMut(&str) -> Search) -> Vec<Search> {
    query.split_whitespace().map(search).collect()
}

/// The rows of `all` that match all `words`, in order.
pub fn filter(all: &[DirRow], words: &[Search], homes: &[PathBuf]) -> Vec<DirRow> {
    all.iter()
        .filter(|row| {
            matches(
                &location_label(&row.location, homes),
                row.location.path(),
                words,
            )
        })
        .cloned()
        .collect()
}

/// `KURA_ZOXIDE_ADD` / `[general] zoxide_add`: `true`, `1`, `yes` or `on`
/// (any case) turn it on; anything else, or nothing, leaves it off.
pub fn add_enabled(value: Option<&str>) -> bool {
    value.is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "true" | "1" | "yes" | "on"
        )
    })
}

/// The local folders of `after` (the folders of the two panes after a
/// command) that are not where that pane was `before`: where the user
/// moved to. A folder shown by both panes counts once.
pub fn moved_to(before: &[Option<PathBuf>; 2], after: &[Option<PathBuf>; 2]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for (b, a) in before.iter().zip(after) {
        if let Some(dir) = a {
            if b.as_ref() != Some(dir) && !out.contains(dir) {
                out.push(dir.clone());
            }
        }
    }
    out
}

impl App {
    /// `z`: list the folders zoxide knows, best first. Says so when zoxide
    /// is not installed or knows no folder.
    pub fn open_zoxide(&mut self) {
        let mut cmd = std::process::Command::new(&self.zoxide.program);
        cmd.args(["query", "--list", "--score"])
            .stdin(Stdio::null())
            .stderr(Stdio::piped());
        // zoxide leaves out the folder it runs in: not kura's own.
        #[cfg(unix)]
        cmd.current_dir("/");
        let output = match cmd.output() {
            Ok(o) => o,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.notify_error(Tr::new(
                    "zoxide not found (is it installed and on PATH?)",
                    "zoxide が見つからない (インストールして PATH に入れる)",
                ));
                return;
            }
            Err(e) => {
                self.notify_error(tt!("Cannot run zoxide: {e}", "zoxide を実行できない: {e}"));
                return;
            }
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        let all: Vec<DirRow> = parse_list(&stdout)
            .into_iter()
            .map(|p| DirRow::new(Location::Local(p)))
            .collect();
        if all.is_empty() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let error = stderr.lines().find(|l| !l.trim().is_empty());
            match error {
                Some(e) if !output.status.success() => {
                    self.notify_error(tt!("zoxide failed: {e}", "zoxide が失敗した: {e}"));
                }
                _ => self.notify_info(Tr::new(
                    "zoxide knows no folders yet",
                    "zoxide に登録されたフォルダがまだない",
                )),
            }
            return;
        }
        let now = std::time::Instant::now();
        self.background
            .dir_checks
            .ask_all(all.iter().map(|r| &r.location), now);
        self.zoxide.all = all;
        self.zoxide.query.clear();
        let items = self.zoxide.all.clone();
        let here = &self.current_pane().location;
        let selected = items.iter().position(|r| &r.location == here).unwrap_or(0);
        self.mode = Mode::Dirs {
            kind: DirListKind::Zoxide,
            items,
            selected,
        };
    }

    /// A character typed in the zoxide list (`c`), or the last one taken
    /// back (`None`): narrow the list down again, from its top.
    pub fn zoxide_edit(&mut self, c: Option<char>) {
        let Mode::Dirs {
            kind: DirListKind::Zoxide,
            ..
        } = self.mode
        else {
            return;
        };
        match c {
            Some(c) => self.zoxide.query.push(c),
            None => {
                self.zoxide.query.pop();
            }
        }
        let japanese = self
            .zoxide
            .all
            .iter()
            .any(|row| !row.location.path().as_os_str().is_ascii());
        let migemo = &mut self.migemo;
        let mut note = None;
        let words = words(&self.zoxide.query, |word| {
            let (search, told) = migemo.search(word, japanese);
            note = note.take().or(told);
            search
        });
        if let Some(note) = note {
            self.notify_error(note);
        }
        let rows = filter(&self.zoxide.all, &words, &self.homes);
        if let Mode::Dirs {
            items, selected, ..
        } = &mut self.mode
        {
            *items = rows;
            *selected = 0;
        }
    }

    /// The local folders of the two panes.
    pub fn local_dirs(&self) -> [Option<PathBuf>; 2] {
        [&self.left, &self.right].map(|p| p.location.local_path().map(Path::to_path_buf))
    }

    /// After a command of the user: hand the folders the panes moved to
    /// (since `before`, see [`App::local_dirs`]) to `zoxide add`, if that
    /// is turned on. Runs in the background; nothing is said when it
    /// fails (zoxide may not be installed).
    pub fn zoxide_add_moves(&mut self, before: &[Option<PathBuf>; 2]) {
        let dirs = moved_to(before, &self.local_dirs());
        if dirs.is_empty() {
            return;
        }
        let on = self
            .zoxide
            .add
            .unwrap_or_else(|| add_enabled(crate::config::env_or(ADD_ENV).as_deref()));
        if !on {
            return;
        }
        let program = self.zoxide.program.clone();
        std::thread::spawn(move || {
            for dir in dirs {
                let _ = std::process::Command::new(&program)
                    .arg("add")
                    .arg("--")
                    .arg(dir)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The words of `query`, searched as they are.
    fn plain(query: &str) -> Vec<Search> {
        words(query, Search::plain)
    }

    #[test]
    fn romaji_words_find_japanese_folders() {
        let homes = [PathBuf::from("/home/u")];
        let rows: Vec<DirRow> = ["/home/u/かいぎ/2024", "/home/u/メモ", "/home/u/dev"]
            .iter()
            .map(|p| DirRow {
                location: Location::Local(PathBuf::from(p)),
            })
            .collect();
        let found = |q: &str| -> Vec<PathBuf> {
            filter(&rows, &words(q, Search::kana), &homes)
                .into_iter()
                .map(|r| r.location.path().to_path_buf())
                .collect()
        };
        assert_eq!(found("kaigi 2024"), [PathBuf::from("/home/u/かいぎ/2024")]);
        assert_eq!(found("memo"), [PathBuf::from("/home/u/メモ")]);
        assert_eq!(found("dev"), [PathBuf::from("/home/u/dev")]);
        assert!(found("kaigi memo").is_empty());
    }

    #[test]
    fn parses_scores_and_paths() {
        let out = "  42.0 /home/u/dev/kura\n   3.5 /home/u/my docs\r\n\n   0.2 /tmp\n";
        assert_eq!(
            parse_list(out),
            [
                PathBuf::from("/home/u/dev/kura"),
                PathBuf::from("/home/u/my docs"),
                PathBuf::from("/tmp"),
            ]
        );
    }

    #[test]
    fn parses_a_list_without_scores() {
        assert_eq!(
            parse_list("/a\n/b c\n"),
            [PathBuf::from("/a"), PathBuf::from("/b c")]
        );
        assert_eq!(parse_list(""), Vec::<PathBuf>::new());
        // zoxide's paths are absolute: one never looks like a score.
        assert_eq!(parse_list("/2024 photos"), [PathBuf::from("/2024 photos")]);
        assert_eq!(
            parse_list("   1.0 /2024 photos"),
            [PathBuf::from("/2024 photos")]
        );
    }

    #[test]
    fn every_word_must_match_ignoring_case() {
        let path = Path::new("/home/u/dev/Kura");
        let label = "~/dev/Kura";
        let matches = |label, path, query| super::matches(label, path, &plain(query));
        assert!(matches(label, path, ""));
        assert!(matches(label, path, "kura"));
        assert!(matches(label, path, "DEV kur"));
        assert!(matches(label, path, "  dev   kura "));
        assert!(!matches(label, path, "dev zz"));
        // The label's `~` and the full path both match.
        assert!(matches(label, path, "~/dev"));
        assert!(matches(label, path, "/home/u"));
    }

    #[test]
    fn filter_keeps_the_order() {
        let homes = [PathBuf::from("/home/u")];
        let rows: Vec<DirRow> = ["/home/u/b/x", "/home/u/a", "/home/u/c/x"]
            .iter()
            .map(|p| DirRow {
                location: Location::Local(PathBuf::from(p)),
            })
            .collect();
        let paths = |q: &str| -> Vec<PathBuf> {
            filter(&rows, &plain(q), &homes)
                .into_iter()
                .map(|r| r.location.path().to_path_buf())
                .collect()
        };
        assert_eq!(
            paths("x"),
            [PathBuf::from("/home/u/b/x"), PathBuf::from("/home/u/c/x")]
        );
        assert_eq!(paths("").len(), 3);
        assert!(paths("nothing").is_empty());
    }

    #[test]
    fn add_is_off_unless_turned_on() {
        for on in ["true", "TRUE", " 1 ", "yes", "on"] {
            assert!(add_enabled(Some(on)), "{on}");
        }
        for off in ["false", "0", "no", "off", "", "maybe"] {
            assert!(!add_enabled(Some(off)), "{off}");
        }
        assert!(!add_enabled(None));
    }

    /// A fake zoxide in `dir`: `query --list --score` (as zoxide 0.9
    /// spells them) prints `list`, `add` appends its arguments to
    /// `dir/added`; other arguments fail.
    #[cfg(unix)]
    fn fake_zoxide(dir: &Path, list: &str) -> OsString {
        std::fs::write(dir.join("list"), list).unwrap();
        let script = dir.join("zoxide");
        let text = format!(
            "if [ \"$1\" = add ]; then shift; echo \"$*\" >> '{0}/added'; exit 0; fi\n\
             [ \"$*\" = 'query --list --score' ] || {{ echo \"bad args: $*\" >&2; exit 2; }}\n\
             cat '{0}/list'\n",
            dir.display()
        );
        crate::document::tests::write_script(&script, &text);
        script.into_os_string()
    }

    fn app_in(dir: &Path) -> App {
        App::with_dir(
            ratatui_image::picker::Picker::halfblocks(),
            dir.to_path_buf(),
        )
        .unwrap()
    }

    fn message(app: &App) -> &str {
        app.message.as_ref().map_or("", |m| m.text.as_str())
    }

    fn shown(app: &App) -> Vec<PathBuf> {
        match &app.mode {
            Mode::Dirs {
                kind: DirListKind::Zoxide,
                items,
                ..
            } => items
                .iter()
                .map(|r| r.location.path().to_path_buf())
                .collect(),
            _ => panic!("zoxide list expected"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn z_lists_narrows_down_and_jumps() {
        use crate::command::Command;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (alpha, beta, gone) = (root.join("_alpha"), root.join("_beta"), root.join("_gone"));
        std::fs::create_dir(&alpha).unwrap();
        std::fs::create_dir(&beta).unwrap();
        let fake = tempfile::tempdir().unwrap();
        let list = format!(
            "  20.0 {}\n   4.0 {}\n   1.0 {}\n",
            beta.display(),
            gone.display(),
            alpha.display()
        );
        let mut app = app_in(&root);
        app.zoxide.program = fake_zoxide(fake.path(), &list);

        let _ = app.apply(Command::Zoxide);
        assert_eq!(shown(&app), [beta.clone(), gone.clone(), alpha.clone()]);
        let Mode::Dirs { items, .. } = &app.mode else {
            unreachable!()
        };
        assert_eq!(
            items
                .iter()
                .map(|r| app.dir_presence(&r.location, std::time::Instant::now())
                    == crate::dir_check::Presence::Gone)
                .collect::<Vec<_>>(),
            [false, true, false]
        );

        // Typing narrows the list down, from its top. The words start with
        // `_`, which the random name of the temporary folder never has.
        let _ = app.apply(Command::MoveDown(1));
        for c in "_ALP".chars() {
            let _ = app.apply(Command::InsertChar(c));
        }
        assert_eq!(app.zoxide.query, "_ALP");
        assert_eq!(shown(&app), std::slice::from_ref(&alpha));
        let _ = app.apply(Command::InsertChar('x'));
        assert!(shown(&app).is_empty());
        // Enter with nothing to open keeps the list.
        let _ = app.apply(Command::Open);
        assert!(shown(&app).is_empty());
        let _ = app.apply(Command::DeleteChar);
        assert_eq!(shown(&app), std::slice::from_ref(&alpha));

        let _ = app.apply(Command::Open);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(app.left.location, Location::Local(alpha.clone()));

        // A folder that is gone fails with an error, like in `H`.
        let _ = app.apply(Command::Zoxide);
        assert_eq!(app.zoxide.query, "");
        for c in "_gone".chars() {
            let _ = app.apply(Command::InsertChar(c));
        }
        let _ = app.apply(Command::Open);
        assert_eq!(app.left.location, Location::Local(alpha));
        assert!(app
            .message
            .as_ref()
            .is_some_and(|m| m.level == crate::app::MessageLevel::Error));

        // Esc closes it.
        let _ = app.apply(Command::Zoxide);
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
    }

    #[cfg(unix)]
    #[test]
    fn z_without_zoxide_or_folders_says_so() {
        use crate::command::Command;
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app_in(tmp.path());
        app.zoxide.program = tmp.path().join("no-zoxide").into_os_string();
        let _ = app.apply(Command::Zoxide);
        assert!(matches!(app.mode, Mode::Filer));
        assert!(
            message(&app).starts_with("zoxide not found"),
            "{}",
            message(&app)
        );

        let fake = tempfile::tempdir().unwrap();
        app.zoxide.program = fake_zoxide(fake.path(), "");
        let _ = app.apply(Command::Zoxide);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(message(&app), "zoxide knows no folders yet");

        // zoxide's own error goes to the status line.
        let failing = fake.path().join("failing");
        crate::document::tests::write_script(
            &failing,
            "echo 'zoxide: database is broken' >&2\nexit 1",
        );
        app.zoxide.program = failing.into_os_string();
        let _ = app.apply(Command::Zoxide);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(message(&app), "zoxide failed: zoxide: database is broken");
    }

    /// What the fake zoxide in `dir` was given by `zoxide add`, waiting a
    /// little for the background thread.
    #[cfg(unix)]
    fn added(dir: &Path, lines: usize) -> Vec<String> {
        let file = dir.join("added");
        for _ in 0..100 {
            let text = std::fs::read_to_string(&file).unwrap_or_default();
            if text.lines().count() >= lines {
                return text.lines().map(String::from).collect();
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        Vec::new()
    }

    #[cfg(unix)]
    #[test]
    fn moves_of_the_user_go_to_zoxide_add_when_on() {
        use crate::command::Command;
        use crate::guard::Origin;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (a, b) = (root.join("a"), root.join("b"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let fake = tempfile::tempdir().unwrap();
        let mut app = app_in(&root);
        app.zoxide.program = fake_zoxide(fake.path(), "");

        // Off (the default in tests, as without the setting): nothing.
        assert_eq!(app.zoxide.add, Some(false));
        let _ = app.apply_from(Origin::User, Command::Open); // into `a`
        assert_eq!(app.left.location, Location::Local(a.clone()));

        app.zoxide.add = Some(true);
        let _ = app.apply_from(Origin::User, Command::MoveDown(1)); // no move
        let _ = app.apply_from(Origin::User, Command::MoveLeft); // back to root
                                                                 // A move asked for by an AI is not handed on.
        let _ = app.apply_from(Origin::Agent, Command::ChangeDir(b.clone()));
        assert_eq!(app.left.location, Location::Local(b));
        let _ = app.apply_from(Origin::User, Command::HistoryBack(1)); // root
        assert_eq!(
            added(fake.path(), 2),
            [
                format!("-- {}", root.display()),
                format!("-- {}", root.display())
            ]
        );
    }

    #[test]
    fn moves_are_new_local_folders() {
        let a = || Some(PathBuf::from("/a"));
        let b = || Some(PathBuf::from("/b"));
        assert!(moved_to(&[a(), b()], &[a(), b()]).is_empty());
        assert_eq!(moved_to(&[a(), b()], &[b(), b()]), [PathBuf::from("/b")]);
        assert_eq!(moved_to(&[a(), a()], &[b(), b()]), [PathBuf::from("/b")]);
        // To an ssh host: nothing for zoxide.
        assert!(moved_to(&[a(), b()], &[None, b()]).is_empty());
        // Back from a host to a local folder.
        assert_eq!(moved_to(&[None, b()], &[a(), b()]), [PathBuf::from("/a")]);
    }
}
