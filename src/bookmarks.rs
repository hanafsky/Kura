//! Bookmarked folders: `b` adds or removes the active pane's directory,
//! `B` lists them (a [`Mode::Dirs`] list, like the folder history).
//!
//! They are kept in `$XDG_STATE_HOME/kura/bookmarks` (else
//! `~/.local/state/kura/bookmarks`), one folder per line in the order they
//! were added, so the file can be edited by hand: a local folder is its
//! absolute path (`~/...` under the home), a folder on an ssh host is
//! `host:/path`. The file is read
//! whenever a key needs it (so changes by another kura show up) and
//! written to a temporary file that is then renamed over it.

use crate::i18n::{tt, Tr};
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use crate::app::{fs_error_message, App};
use crate::history::{location_label, DirListKind, DirRow};
use crate::mode::Mode;
use crate::vfs::Location;

/// Where the bookmarks are kept: `$XDG_STATE_HOME/kura/bookmarks`, else
/// `~/.local/state/kura/bookmarks`. Empty values count as unset.
pub fn bookmarks_path(xdg_state_home: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    let set = |v: Option<&OsStr>| v.filter(|v| !v.is_empty()).map(PathBuf::from);
    let state =
        set(xdg_state_home).or_else(|| set(home).map(|h| h.join(".local").join("state")))?;
    Some(state.join("kura").join("bookmarks"))
}

/// [`bookmarks_path`] from the environment (`HOME`, or `USERPROFILE` on
/// Windows).
pub fn bookmarks_path_from_env() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    bookmarks_path(
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        home.as_deref(),
    )
}

/// The folder a line of the file names. An absolute local path is a local
/// folder (checked first, so `C:\dir` on Windows is not a host `C`), and so
/// are `~` and `~/dir`, under the first of `homes` (see
/// [`crate::home::home_dirs`]); otherwise `host:/path` (split at the first
/// `:`, the path starting with `/`) is a folder on an ssh host. Anything
/// else (blank lines, notes, `~` without a home) is not a bookmark.
pub fn parse_line(line: &str, homes: &[PathBuf]) -> Option<Location> {
    let line = line.trim_end_matches('\r');
    if line.trim().is_empty() {
        return None;
    }
    if line == "~" {
        return Some(Location::Local(homes.first()?.clone()));
    }
    if let Some(rest) = line.strip_prefix("~/") {
        return Some(Location::Local(homes.first()?.join(rest)));
    }
    let path = Path::new(line);
    if path.is_absolute() {
        return Some(Location::Local(path.to_path_buf()));
    }
    let (host, path) = line.split_once(':')?;
    if host.is_empty() || host.contains(['/', '\\']) || !path.starts_with('/') {
        return None;
    }
    Some(Location::Remote {
        host: host.to_string(),
        path: PathBuf::from(path),
    })
}

/// The line of the file for `location`, with a local folder under one of
/// `homes` as `~/dir` (`~` for the home itself); `None` if it cannot be
/// written on one line.
pub fn format_line(location: &Location, homes: &[PathBuf]) -> Option<String> {
    let line = match location {
        Location::Local(p) => match homes.iter().find_map(|h| p.strip_prefix(h).ok()) {
            Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
            Some(rest) => format!("~/{}", rest.to_str()?),
            None => p.to_str()?.to_string(),
        },
        Location::Remote { host, path } => format!("{host}:{}", path.to_str()?),
        // Not kept: entering an archive reads it first.
        Location::Archive { .. } => return None,
    };
    (!line.contains(['\n', '\r'])).then_some(line)
}

/// The bookmarked folders in `text`, in file order, each once.
pub fn parse(text: &str, homes: &[PathBuf]) -> Vec<Location> {
    let mut out: Vec<Location> = Vec::new();
    for location in text.lines().filter_map(|l| parse_line(l, homes)) {
        if !out.contains(&location) {
            out.push(location);
        }
    }
    out
}

/// `text` without the lines naming `location` (compared with `~`
/// expanded); other lines (including ones that are not bookmarks) are kept
/// as they are.
pub fn without(text: &str, location: &Location, homes: &[PathBuf]) -> String {
    let mut out = String::new();
    for line in text.lines() {
        if parse_line(line, homes).as_ref() != Some(location) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// `text` with `line` added at the end.
pub fn with_line(text: &str, line: &str) -> String {
    let mut out = text.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(line);
    out.push('\n');
    out
}

/// The file's contents; a file that does not exist yet is empty.
pub fn read(file: &Path) -> io::Result<String> {
    match std::fs::read_to_string(file) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}

/// Replace the file's contents: written next to it, then renamed over it,
/// so a kura reading it at the same time never sees half of it.
pub fn write(file: &Path, text: &str) -> io::Result<()> {
    let dir = file.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = file.file_name().unwrap_or(OsStr::new("bookmarks"));
    let mut tmp_name = name.to_os_string();
    tmp_name.push(format!(".tmp.{}", std::process::id()));
    let tmp = dir.join(tmp_name);
    let result = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, file));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Status line text when there is nowhere to keep the bookmarks.
pub const NO_FILE: Tr = Tr::new(
    "Cannot keep bookmarks: set HOME or XDG_STATE_HOME",
    "お気に入りを保存できない: HOME か XDG_STATE_HOME を設定する",
);

impl App {
    /// The bookmarks file and its contents, or `None` with the error shown.
    fn read_bookmarks(&mut self) -> Option<(PathBuf, String)> {
        let Some(file) = self.bookmarks_file.clone() else {
            self.notify_error(NO_FILE);
            return None;
        };
        match read(&file) {
            Ok(text) => Some((file, text)),
            Err(e) => {
                self.notify_error(fs_error_message(&e, &file));
                None
            }
        }
    }

    /// Write the bookmarks file; `false` with the error shown if it fails.
    fn write_bookmarks(&mut self, file: &Path, text: &str) -> bool {
        match write(file, text) {
            Ok(()) => true,
            Err(e) => {
                self.notify_error(fs_error_message(&e, file));
                false
            }
        }
    }

    /// `b`: bookmark the active pane's directory, or remove its bookmark.
    pub fn toggle_bookmark(&mut self) {
        let location = self.current_pane().location.clone();
        let label = location_label(&location, &self.homes);
        let Some((file, text)) = self.read_bookmarks() else {
            return;
        };
        if parse(&text, &self.homes).contains(&location) {
            if self.write_bookmarks(&file, &without(&text, &location, &self.homes)) {
                self.notify_info(tt!(
                    "Removed bookmark {label}",
                    "お気に入りから外した: {label}"
                ));
            }
            return;
        }
        let Some(line) = format_line(&location, &self.homes) else {
            self.notify_error(tt!(
                "Cannot bookmark {label}: unusual characters",
                "お気に入りにできない: {label}: 扱えない文字"
            ));
            return;
        };
        if self.write_bookmarks(&file, &with_line(&text, &line)) {
            self.notify_info(tt!("Bookmarked {label}", "お気に入りに登録: {label}"));
        }
    }

    /// `B`: list the bookmarks in the order they were added, starting on
    /// the active pane's directory if it is one of them.
    pub fn open_bookmarks(&mut self) {
        let Some((_, text)) = self.read_bookmarks() else {
            return;
        };
        let items: Vec<DirRow> = parse(&text, &self.homes)
            .into_iter()
            .map(DirRow::new)
            .collect();
        let now = std::time::Instant::now();
        self.background
            .dir_checks
            .ask_all(items.iter().map(|r| &r.location), now);
        if items.is_empty() {
            let text = match crate::hints::filer_key(&self.keymap, "toggle_bookmark", 'b') {
                Some(key) => tt!(
                    "No bookmarks ({key} adds the current folder)",
                    "お気に入りがない ({key} で今のフォルダを登録)"
                ),
                None => Tr::new("No bookmarks", "お気に入りがない").into(),
            };
            self.notify_info(text);
            return;
        }
        let here = &self.current_pane().location;
        let selected = items.iter().position(|r| &r.location == here).unwrap_or(0);
        self.mode = Mode::Dirs {
            kind: DirListKind::Bookmarks,
            items,
            selected,
        };
    }

    /// `d` in the bookmark list: remove the highlighted bookmark. The file
    /// is read again first, so bookmarks added by another kura are kept.
    pub fn remove_selected_bookmark(&mut self) {
        let Mode::Dirs {
            kind: DirListKind::Bookmarks,
            items,
            selected,
        } = &self.mode
        else {
            return;
        };
        let Some(location) = items.get(*selected).map(|r| r.location.clone()) else {
            return;
        };
        let label = location_label(&location, &self.homes);
        let Some((file, text)) = self.read_bookmarks() else {
            return;
        };
        let text = without(&text, &location, &self.homes);
        if !self.write_bookmarks(&file, &text) {
            return;
        }
        let fresh: Vec<DirRow> = parse(&text, &self.homes)
            .into_iter()
            .map(DirRow::new)
            .collect();
        let now = std::time::Instant::now();
        self.background
            .dir_checks
            .ask_all(fresh.iter().map(|r| &r.location), now);
        if let Mode::Dirs {
            items, selected, ..
        } = &mut self.mode
        {
            *selected = (*selected).min(fresh.len().saturating_sub(1));
            *items = fresh;
        }
        self.notify_info(tt!(
            "Removed bookmark {label}",
            "お気に入りから外した: {label}"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(host: &str, path: &str) -> Location {
        Location::Remote {
            host: host.into(),
            path: path.into(),
        }
    }

    #[test]
    fn the_file_is_under_the_state_dir() {
        let os = |s: &str| Some(OsStr::new(s).to_os_string());
        assert_eq!(
            bookmarks_path(os("/x/state").as_deref(), os("/home/u").as_deref()),
            Some(PathBuf::from("/x/state/kura/bookmarks"))
        );
        assert_eq!(
            bookmarks_path(os("").as_deref(), os("/home/u").as_deref()),
            Some(PathBuf::from("/home/u/.local/state/kura/bookmarks"))
        );
        assert_eq!(bookmarks_path(None, None), None);
    }

    #[cfg(unix)]
    #[test]
    fn lines_are_local_paths_or_host_paths() {
        assert_eq!(
            parse_line("/home/u/a:b", &[]),
            Some(Location::Local("/home/u/a:b".into()))
        );
        assert_eq!(parse_line("web:/srv/x", &[]), Some(remote("web", "/srv/x")));
        assert_eq!(
            parse_line("web:/srv/x\r", &[]),
            Some(remote("web", "/srv/x"))
        );
        assert_eq!(parse_line("user@web:/", &[]), Some(remote("user@web", "/")));
        for bad in [
            "",
            "  ",
            "# note",
            "relative/dir",
            "web:relative",
            ":/x",
            "a/b:/x",
        ] {
            assert_eq!(parse_line(bad, &[]), None, "{bad:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_line_reads_back_as_the_same_folder() {
        for location in [
            Location::Local("/home/u/my dir".into()),
            remote("web", "/srv/a:b"),
        ] {
            let line = format_line(&location, &[]).unwrap();
            assert_eq!(parse_line(&line, &[]), Some(location));
        }
        assert_eq!(format_line(&Location::Local("/a\nb".into()), &[]), None);
    }

    #[cfg(unix)]
    #[test]
    fn removing_keeps_the_other_lines_and_the_order() {
        let text = "/a\n# note\nweb:/b\n/a\n/c";
        assert_eq!(
            parse(text, &[]),
            [
                Location::Local("/a".into()),
                remote("web", "/b"),
                Location::Local("/c".into())
            ]
        );
        let text = without(text, &Location::Local("/a".into()), &[]);
        assert_eq!(text, "# note\nweb:/b\n/c\n");
        assert_eq!(with_line("/x", "/y"), "/x\n/y\n");
        assert_eq!(with_line("", "/y"), "/y\n");
    }

    #[cfg(unix)]
    #[test]
    fn the_home_is_written_and_read_as_a_tilde() {
        // As `home_dirs` gives them: canonical first, then as set.
        let homes = [PathBuf::from("/private/h"), PathBuf::from("/h")];
        let local = |p: &str| Location::Local(p.into());
        assert_eq!(parse_line("~", &homes), Some(local("/private/h")));
        assert_eq!(
            parse_line("~/src/a", &homes),
            Some(local("/private/h/src/a"))
        );
        assert_eq!(parse_line("~/x", &[]), None);
        assert_eq!(parse_line("~user/x", &homes), None);
        assert_eq!(format_line(&local("/private/h"), &homes).unwrap(), "~");
        assert_eq!(
            format_line(&local("/private/h/src"), &homes).unwrap(),
            "~/src"
        );
        assert_eq!(format_line(&local("/h/src"), &homes).unwrap(), "~/src");
        // Outside the home (`/hx` is not under `/h`) and on a host: as is.
        assert_eq!(format_line(&local("/hx"), &homes).unwrap(), "/hx");
        assert_eq!(
            format_line(&remote("web", "/private/h/a"), &homes).unwrap(),
            "web:/private/h/a"
        );
        // `~/a` and the absolute path are the same bookmark.
        let text = "~/a\n/private/h/a\n/b\n";
        assert_eq!(parse(text, &homes), [local("/private/h/a"), local("/b")]);
        assert_eq!(without(text, &local("/private/h/a"), &homes), "/b\n");
    }

    #[test]
    fn writing_creates_the_dir_and_leaves_no_temp_file() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("state").join("kura").join("bookmarks");
        assert_eq!(read(&file).unwrap(), "");
        write(&file, "/a\n").unwrap();
        write(&file, "/a\n/b\n").unwrap();
        assert_eq!(read(&file).unwrap(), "/a\n/b\n");
        let names: Vec<_> = std::fs::read_dir(file.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [OsStr::new("bookmarks")]);
    }
}
