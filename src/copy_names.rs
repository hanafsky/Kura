//! Copy the names or paths of entries to the clipboard as text (`t`,
//! #253): the name, the path relative to the directory kura was started
//! in, or the full path. One entry per line, as they are: no `@`, no
//! quotes (unlike `Y`), and never sent to an agent (even in herdr or
//! tmux): this is text the user takes, through the usual clipboard
//! ([`crate::clipboard`]).
//!
//! - Relative: the rule of `Y` ([`crate::clipboard::relative_to`]); a path
//!   outside the launch directory, or on an ssh host, is written in full.
//! - Full: the absolute path; `host:/path` on an ssh host. Inside an
//!   archive the path goes on through the archive (`/a/b.zip/dir/file`),
//!   as in the pane title and the log of what the user did.
//!
//! No AI guard: nothing here reaches an agent. The user puts the text on
//! their own clipboard, like copying a pane title by hand.

use std::path::{Path, PathBuf};

use crate::app::App;
use crate::i18n::{tf, Tr};
use crate::mode::Mode;
use crate::vfs::Location;

/// What is copied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyAs {
    Name,
    Relative,
    Full,
}

impl CopyAs {
    /// In menu order; the first is the default.
    pub const ALL: [CopyAs; 3] = [CopyAs::Name, CopyAs::Relative, CopyAs::Full];

    /// Rows of the menu: [`CopyAs::ALL`] and Cancel.
    pub const ROWS: usize = CopyAs::ALL.len() + 1;

    pub fn label(self) -> Tr {
        match self {
            CopyAs::Name => Tr::new("Name", "名前"),
            CopyAs::Relative => Tr::new("Relative path", "相対パス"),
            CopyAs::Full => Tr::new("Full path", "フルパス"),
        }
    }

    /// The key that chooses the row in the menu.
    pub fn key(self) -> char {
        match self {
            CopyAs::Name => 'n',
            CopyAs::Relative => 'r',
            CopyAs::Full => 'f',
        }
    }

    fn index(self) -> usize {
        match self {
            CopyAs::Name => 0,
            CopyAs::Relative => 1,
            CopyAs::Full => 2,
        }
    }
}

/// The menu's label of the Cancel row.
pub const CANCEL: Tr = Tr::new("Cancel", "やめる");

/// What the menu copies, made when it opens: the entries can change
/// while it is shown (a refresh), the text does not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopyOffer {
    /// How many entries.
    pub count: usize,
    /// The text of each [`CopyAs::ALL`], one entry per line, raw.
    pub texts: [String; 3],
}

impl CopyOffer {
    pub fn new(location: &Location, paths: &[PathBuf], launch_dir: &Path) -> CopyOffer {
        CopyOffer {
            count: paths.len(),
            texts: CopyAs::ALL.map(|how| text_for(how, location, paths, launch_dir)),
        }
    }

    pub fn text(&self, how: CopyAs) -> &str {
        &self.texts[how.index()]
    }
}

/// The text copied for `paths` (entries of a pane at `location`), one per
/// line.
pub fn text_for(how: CopyAs, location: &Location, paths: &[PathBuf], launch_dir: &Path) -> String {
    paths
        .iter()
        .map(|p| one(how, location, p, launch_dir))
        .collect::<Vec<_>>()
        .join("\n")
}

fn one(how: CopyAs, location: &Location, path: &Path, launch_dir: &Path) -> String {
    match how {
        CopyAs::Name => path
            .file_name()
            .map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy())
            .into_owned(),
        // Only a path on this machine can be relative to the launch
        // directory: a remote one that looks the same is another file.
        CopyAs::Relative if location.host().is_none() => {
            crate::clipboard::relative_to(path, launch_dir)
                .to_string_lossy()
                .into_owned()
        }
        CopyAs::Relative | CopyAs::Full => match location.host() {
            Some(host) => format!("{host}:{}", path.display()),
            None => path.display().to_string(),
        },
    }
}

impl App {
    /// `t`: the menu of what to copy, for the marked entries (or the one
    /// under the cursor).
    pub fn open_copy_names(&mut self) {
        let paths = crate::actions::target_paths(self);
        if paths.is_empty() {
            return;
        }
        let offer = CopyOffer::new(&self.current_pane().location, &paths, &self.launch_dir);
        self.mode = Mode::CopyNames { offer, selected: 0 };
    }

    /// An answer in the menu: copy that text (`None`: cancel).
    pub fn choose_copy_names(&mut self, how: Option<CopyAs>) {
        if !matches!(self.mode, Mode::CopyNames { .. }) {
            return;
        }
        let Mode::CopyNames { offer, .. } = std::mem::replace(&mut self.mode, Mode::Filer) else {
            return;
        };
        let Some(how) = how else {
            self.notify_info(Tr::new("Copy cancelled", "コピーをやめた"));
            return;
        };
        let text = offer.text(how);
        if !crate::clipboard::copy_text_for(self, text) {
            return;
        }
        crate::actions::clear_sent_marks(self);
        let n = offer.count;
        let message = match (n, how) {
            (1, _) => {
                let shown = crate::archive::shown(text);
                tf!("Copied {shown}", "{shown} をコピー")
            }
            (_, CopyAs::Name) => tf!("Copied {n} names", "{n} 件の名前をコピー"),
            (_, CopyAs::Relative) => {
                tf!("Copied {n} relative paths", "{n} 件の相対パスをコピー")
            }
            (_, CopyAs::Full) => tf!("Copied {n} full paths", "{n} 件のフルパスをコピー"),
        };
        self.notify_info(message);
    }

    /// The highlighted row of the menu chosen (`Enter`, a click).
    pub fn choose_copy_names_row(&mut self) {
        if let Mode::CopyNames { selected, .. } = self.mode {
            self.choose_copy_names(CopyAs::ALL.get(selected).copied());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    fn texts(location: &Location, paths: &[&str], launch: &str) -> [String; 3] {
        let paths: Vec<PathBuf> = paths.iter().map(|s| p(s)).collect();
        CopyOffer::new(location, &paths, Path::new(launch)).texts
    }

    #[test]
    fn local_names_and_paths_are_raw() {
        let here = Location::Local(p("/w/proj/docs"));
        let [name, rel, full] = texts(&here, &["/w/proj/docs/my file 日本語.xlsx"], "/w/proj");
        // No `@`, no quotes, even with a space (unlike `Y`).
        assert_eq!(name, "my file 日本語.xlsx");
        assert_eq!(rel, "docs/my file 日本語.xlsx");
        assert_eq!(full, "/w/proj/docs/my file 日本語.xlsx");
    }

    #[test]
    fn relative_follows_y_outside_and_at_the_launch_directory() {
        let here = Location::Local(p("/w"));
        let [_, rel, _] = texts(&here, &["/w/other/a.txt", "/w/proj"], "/w/proj");
        // Outside: absolute; the launch directory itself: `.`.
        assert_eq!(rel, "/w/other/a.txt\n.");
        // The same rule as `Y`, without the `@`.
        let y = crate::clipboard::format_at_paths(
            &[p("/w/other/a.txt"), p("/w/proj")],
            Path::new("/w/proj"),
            crate::clipboard::PathStyle::Relative,
        );
        assert_eq!(y, format!("@{}", rel.replace('\n', " @")));
    }

    #[test]
    fn several_entries_are_one_per_line() {
        let here = Location::Local(p("/w/proj"));
        let [name, rel, full] = texts(&here, &["/w/proj/a b", "/w/proj/c/d.txt"], "/w/proj");
        assert_eq!(name, "a b\nd.txt");
        assert_eq!(rel, "a b\nc/d.txt");
        assert_eq!(full, "/w/proj/a b\n/w/proj/c/d.txt");
    }

    #[test]
    fn an_ssh_host_is_written_as_host_and_path() {
        let there = Location::Remote {
            host: "box".into(),
            path: p("/w/proj"),
        };
        // The remote path starts like the local launch directory, but it
        // is another machine's file: never relative.
        let [name, rel, full] = texts(&there, &["/w/proj/日本 語.txt", "/w/proj/x"], "/w/proj");
        assert_eq!(name, "日本 語.txt\nx");
        assert_eq!(rel, "box:/w/proj/日本 語.txt\nbox:/w/proj/x");
        assert_eq!(full, rel);
    }

    #[test]
    fn inside_an_archive_the_path_goes_through_it() {
        let local = Location::Archive {
            outer: Box::new(Location::Local(p("/w/proj/a.zip"))),
            path: p("/w/proj/a.zip/dir"),
        };
        let [name, rel, full] = texts(&local, &["/w/proj/a.zip/dir/f g.txt"], "/w/proj");
        assert_eq!(name, "f g.txt");
        assert_eq!(rel, "a.zip/dir/f g.txt");
        assert_eq!(full, "/w/proj/a.zip/dir/f g.txt");

        let remote = Location::Archive {
            outer: Box::new(Location::Remote {
                host: "box".into(),
                path: p("/w/proj/a.zip"),
            }),
            path: p("/w/proj/a.zip"),
        };
        let [name, rel, full] = texts(&remote, &["/w/proj/a.zip/名前.txt"], "/w/proj");
        assert_eq!(name, "名前.txt");
        assert_eq!(rel, "box:/w/proj/a.zip/名前.txt");
        assert_eq!(full, rel);
    }
    // The menu, through `App::apply` (the clipboard is the test stub,
    // `clipboard::LAST_COPY`).

    use crate::app::Pane;
    use crate::command::Command;
    use crate::vfs::mem::MemFs;
    use std::fs;
    use std::sync::Arc;

    fn last_copy() -> Option<String> {
        crate::clipboard::LAST_COPY.with(|c| c.borrow_mut().take())
    }

    /// An app started in `dir`, with `a b.txt`, `c`, `日本.txt` in it.
    fn app_in(dir: &Path) -> App {
        for name in ["a b.txt", "c", "日本.txt"] {
            fs::write(dir.join(name), name).unwrap();
        }
        App::with_dir(ratatui_image::picker::Picker::halfblocks(), dir.into()).unwrap()
    }

    fn message(app: &App) -> &str {
        &app.message.as_ref().expect("a message").en
    }

    #[test]
    fn t_opens_the_menu_and_each_key_copies_its_text() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut app = app_in(dir);
        for (how, want) in [
            (CopyAs::Name, "a b.txt".to_string()),
            (CopyAs::Relative, "a b.txt".to_string()),
            (CopyAs::Full, dir.join("a b.txt").display().to_string()),
        ] {
            let _ = app.apply(Command::CopyNames);
            assert!(matches!(app.mode, Mode::CopyNames { selected: 0, .. }));
            let _ = app.apply(Command::CopyNamesAs(how));
            assert!(matches!(app.mode, Mode::Filer));
            assert_eq!(last_copy(), Some(want.clone()), "{how:?}");
            assert_eq!(message(&app), format!("Copied {want}"));
        }
    }

    #[test]
    fn the_marked_entries_are_copied_one_per_line_and_unmarked() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let mut app = app_in(dir);
        for name in ["a b.txt", "日本.txt"] {
            app.current_pane_mut().marked.insert(dir.join(name));
        }
        let _ = app.apply(Command::CopyNames);
        // `Enter` on the second row: relative paths.
        let _ = app.apply(Command::MoveDown(1));
        let _ = app.apply(Command::Open);
        assert_eq!(last_copy().as_deref(), Some("a b.txt\n日本.txt"));
        assert_eq!(message(&app), "Copied 2 relative paths");
        assert_eq!(app.current_pane().marked_count(), 0);
    }

    #[test]
    fn cancel_copies_nothing_and_keeps_the_marks() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app_in(tmp.path());
        app.current_pane_mut().marked.insert(tmp.path().join("c"));
        for cancel in [Command::Back, Command::GoBottom] {
            let _ = app.apply(Command::CopyNames);
            let _ = app.apply(cancel.clone());
            if cancel == Command::GoBottom {
                // The last row is Cancel.
                let _ = app.apply(Command::Open);
            }
            assert!(matches!(app.mode, Mode::Filer));
            assert_eq!(last_copy(), None);
            assert_eq!(message(&app), "Copy cancelled");
            assert_eq!(app.current_pane().marked_count(), 1);
        }
        // A choice outside the menu does nothing (another menu stays).
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::CopyNamesAs(CopyAs::Name));
        assert!(matches!(app.mode, Mode::Sort { .. }));
        assert_eq!(last_copy(), None);
    }

    #[test]
    fn it_works_on_an_ssh_host_and_in_an_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app_in(tmp.path());
        let fs = MemFs::with(&["/r"], &[("/r/名前 1.txt", "x")]);
        let remote = Location::Remote {
            host: "web".into(),
            path: "/r".into(),
        };
        app.left = Pane::with_fs(Arc::<MemFs>::clone(&fs), remote).unwrap();
        let _ = app.apply(Command::CopyNames);
        let _ = app.apply(Command::CopyNamesAs(CopyAs::Full));
        assert_eq!(last_copy().as_deref(), Some("web:/r/名前 1.txt"));

        let zip = tmp.path().join("x.zip");
        let fs = MemFs::with(&[], &[(zip.join("名前 1.txt").to_str().unwrap(), "x")]);
        let archive = Location::Archive {
            outer: Box::new(Location::Local(zip.clone())),
            path: zip.clone(),
        };
        app.left = Pane::with_fs(fs, archive).unwrap();
        let _ = app.apply(Command::CopyNames);
        let _ = app.apply(Command::CopyNamesAs(CopyAs::Relative));
        assert_eq!(last_copy().as_deref(), Some("x.zip/名前 1.txt"));
    }

    #[test]
    fn the_message_shows_a_name_harmless_and_copies_it_raw() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app_in(tmp.path());
        let evil = "a\u{1b}[31mb\u{202e}c";
        fs::write(tmp.path().join(evil), "x").unwrap();
        let _ = app.apply(Command::Refresh);
        app.current_pane_mut().marked.insert(tmp.path().join(evil));
        let _ = app.apply(Command::CopyNames);
        let _ = app.apply(Command::CopyNamesAs(CopyAs::Name));
        assert_eq!(last_copy().as_deref(), Some(evil));
        let shown = message(&app);
        assert!(
            !shown.chars().any(|c| c == '\u{1b}' || c == '\u{202e}'),
            "{shown:?}"
        );
    }

    /// In herdr `Y` goes to the agent; `t` still copies to the clipboard.
    #[cfg(unix)]
    #[test]
    fn in_herdr_it_is_copied_never_sent() {
        use crate::ade::tests::FakeHerdr;
        use serde_json::json;
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app_in(tmp.path());
        let Some(fake) = FakeHerdr::with_agents(json!([
            {"pane_id": "w1:p2", "workspace_id": "w1", "tab_id": "w1:t1",
             "agent": "claude", "cwd": tmp.path()},
        ])) else {
            return;
        };
        app.ade = crate::ade::Ade::Herdr(fake.env());
        let _ = app.apply(Command::CopyNames);
        let _ = app.apply(Command::CopyNamesAs(CopyAs::Name));
        assert_eq!(last_copy().as_deref(), Some("a b.txt"));
        let sent = fake
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r["method"] == "pane.send_text");
        assert!(!sent);
        // The control: `Y` here is sent to the agent, not copied.
        let _ = app.apply(Command::CopyAtPaths);
        assert_eq!(last_copy(), None);
        let sent = fake
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r["method"] == "pane.send_text");
        assert!(sent);
    }
}
