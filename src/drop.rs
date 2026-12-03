//! Files dropped on kura: from outside (a file manager such as Finder, by
//! way of the terminal) or from the other pane (a mouse drag, see
//! [`crate::mouse`]).
//!
//! Terminals paste the paths of files dropped on them as text. kura asks
//! for pasted text as one event (bracketed paste, see
//! [`crate::terminal::enter`]) and [`route_paste`] decides what it is:
//! text for the prompt being typed in, a drop when every part of it is an
//! existing file ([`dropped_paths`]), or nothing. A drop opens the menu of
//! [`DropOffer`] (Copy / Move / Cancel), which does not depend on how the
//! paths came: [`uri_list`] reads the `text/uri-list` of a drag and drop
//! protocol the same way.

use std::path::{Path, PathBuf};

use crate::i18n::Tr;
use crate::mode::{AnnotateStep, Mode, PaneType};

/// Where dropped entries come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropFrom {
    /// Local files from outside kura (the terminal pasted their paths).
    Outside,
    /// The marked entries, or the one under the cursor, of this pane.
    Pane(PaneType),
}

/// Entries dropped on a pane, waiting for the user to choose what to do
/// ([`DropChoice`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropOffer {
    pub paths: Vec<PathBuf>,
    pub from: DropFrom,
    /// The pane whose folder they go into.
    pub to: PaneType,
}

/// The rows of the drop menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropChoice {
    Copy,
    Move,
    Cancel,
}

impl DropChoice {
    /// In menu order; the first is the default.
    pub const ALL: [DropChoice; 3] = [DropChoice::Copy, DropChoice::Move, DropChoice::Cancel];

    pub fn label(self) -> Tr {
        match self {
            DropChoice::Copy => Tr::new("Copy here", "ここへコピー"),
            DropChoice::Move => Tr::new("Move here", "ここへ移動"),
            DropChoice::Cancel => Tr::new("Cancel", "やめる"),
        }
    }

    /// The key that chooses the row in the menu.
    pub fn key(self) -> &'static str {
        match self {
            DropChoice::Copy => "c",
            DropChoice::Move => "m",
            DropChoice::Cancel => "Esc",
        }
    }
}

/// What pasted text is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PasteUse {
    /// Typed into the prompt: the characters, without line breaks and
    /// other control characters.
    Type(String),
    /// Files dropped on the file list.
    Drop(Vec<PathBuf>),
    /// Pasted on the file list, but not (only) existing files.
    NotFiles,
    /// Nothing takes text here (a view, a menu or a question).
    Ignore,
}

/// Decide what text pasted in `mode` is for. `exists` tells whether a
/// local path exists (without following a last symlink).
///
/// Prompts take it as typed text. The file list takes it as a drop when
/// [`dropped_paths`] finds files in it. Everything else ignores it: a
/// paste never answers a question (before bracketed paste, a `y` in it
/// could).
pub fn route_paste(mode: &Mode, text: &str, exists: &dyn Fn(&Path) -> bool) -> PasteUse {
    let typed = matches!(
        mode,
        Mode::Search { .. }
            | Mode::Rename { .. }
            | Mode::MakeDir { .. }
            | Mode::Pattern { .. }
            | Mode::Annotate {
                step: AnnotateStep::Note { .. }
            }
            | Mode::Dirs {
                kind: crate::history::DirListKind::Zoxide,
                ..
            }
    );
    if typed {
        return PasteUse::Type(text.chars().filter(|c| !c.is_control()).collect());
    }
    if !matches!(mode, Mode::Filer) {
        return PasteUse::Ignore;
    }
    match dropped_paths(text, exists) {
        Some(paths) => PasteUse::Drop(paths),
        None => PasteUse::NotFiles,
    }
}

/// The files in text a terminal pasted for a drop, if every part of it is
/// an existing file or folder; `None` otherwise.
///
/// Terminals write the paths in different ways: escaped with backslashes
/// (Ghostty, iTerm2, Terminal.app, WezTerm by default), quoted (kitty,
/// WezTerm's other settings), separated by spaces or line breaks, or as
/// `file://` URLs. Read as shell words first, then one path per line, then
/// the whole text as one path; the first reading whose parts all exist
/// wins. Only absolute paths and `file://` URLs count, so that ordinary
/// words never name a file by chance.
pub fn dropped_paths(text: &str, exists: &dyn Fn(&Path) -> bool) -> Option<Vec<PathBuf>> {
    let whole = text.trim();
    if whole.is_empty() {
        return None;
    }
    let readings = [
        shell_words(whole),
        Some(
            whole
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect(),
        ),
        Some(vec![whole.to_string()]),
    ];
    readings.into_iter().flatten().find_map(|words| {
        let paths: Option<Vec<PathBuf>> = words.iter().map(|w| to_path(w)).collect();
        let paths = dedup(paths?);
        (!paths.is_empty() && paths.iter().all(|p| exists(p))).then_some(paths)
    })
}

/// The local files of a `text/uri-list` (RFC 2483): one URI per line,
/// lines starting with `#` are comments. `None` when a line is not a
/// `file://` URL of this machine.
/// Not used yet: for a terminal drag and drop protocol (kitty's), whose
/// drops come as `text/uri-list`.
#[allow(dead_code)]
pub fn uri_list(text: &str) -> Option<Vec<PathBuf>> {
    let paths: Option<Vec<PathBuf>> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(file_url)
        .collect();
    paths.filter(|p| !p.is_empty()).map(dedup)
}

/// A word of the pasted text as a path: an absolute path, or a `file://`
/// URL of this machine.
fn to_path(word: &str) -> Option<PathBuf> {
    if word.starts_with("file:") {
        return file_url(word);
    }
    word.starts_with('/').then(|| PathBuf::from(word))
}

/// The path of a `file://` URL with no host or `localhost`, its `%XX`
/// escapes decoded (as bytes: names need not be UTF-8).
fn file_url(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let bytes = percent_decode(rest)?;
    Some(path_from_bytes(bytes))
}

fn percent_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(s.len());
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hi = (bytes.next()? as char).to_digit(16)?;
            let lo = (bytes.next()? as char).to_digit(16)?;
            out.push((hi * 16 + lo) as u8);
        } else {
            out.push(b);
        }
    }
    Some(out)
}

#[cfg(unix)]
fn path_from_bytes(bytes: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_vec(bytes))
}

#[cfg(not(unix))]
fn path_from_bytes(bytes: Vec<u8>) -> PathBuf {
    PathBuf::from(String::from_utf8_lossy(&bytes).into_owned())
}

/// Split `text` into words as a POSIX shell does: unquoted whitespace
/// separates them, a backslash escapes the next character, `'…'` keeps
/// everything and `"…"` keeps all but `\"`, `\\`, `` \` `` and `\$`.
/// `None` when a quote is left open or the text ends in a backslash.
fn shell_words(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                word.push(chars.next()?);
                in_word = true;
            }
            '\'' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '\'' => break,
                        c => word.push(c),
                    }
                }
            }
            '"' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            c @ ('"' | '\\' | '`' | '$') => word.push(c),
                            '\n' => {}
                            c => {
                                word.push('\\');
                                word.push(c);
                            }
                        },
                        c => word.push(c),
                    }
                }
            }
            c if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            c => {
                word.push(c);
                in_word = true;
            }
        }
    }
    if in_word {
        words.push(word);
    }
    Some(words)
}

/// `paths` without repeats, in order.
fn dedup(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    paths
        .into_iter()
        .filter(|p| seen.insert(p.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// An `exists` that knows only `files`.
    fn only(files: &[&str]) -> impl Fn(&Path) -> bool {
        let set: HashSet<PathBuf> = files.iter().map(PathBuf::from).collect();
        move |p: &Path| set.contains(p)
    }

    fn paths(list: &[&str]) -> Option<Vec<PathBuf>> {
        Some(list.iter().map(PathBuf::from).collect())
    }

    const A: &str = "/Users/me/My Docs/report 2026.pdf";
    const B: &str = "/Users/me/写真/海 と 空.jpg";
    const C: &str = "/tmp/plain.txt";

    #[test]
    fn reads_paths_escaped_with_backslashes() {
        // Ghostty, iTerm2, Terminal.app and WezTerm (by default) escape
        // spaces and other special characters, and separate files with a
        // space (some add one at the end).
        let exists = only(&[A, B, C]);
        let text =
            r"/Users/me/My\ Docs/report\ 2026.pdf /Users/me/写真/海\ と\ 空.jpg /tmp/plain.txt ";
        assert_eq!(dropped_paths(text, &exists), paths(&[A, B, C]));
        let odd = "/tmp/it's (1) & [2].txt";
        let text = r"/tmp/it\'s\ \(1\)\ \&\ \[2\].txt";
        assert_eq!(dropped_paths(text, &only(&[odd])), paths(&[odd]));
    }

    #[test]
    fn reads_quoted_paths() {
        // kitty and WezTerm's `quote_dropped_files = "Posix"` quote with
        // single quotes; "Windows" uses double quotes.
        let exists = only(&[A, B, C]);
        let text =
            "'/Users/me/My Docs/report 2026.pdf' '/Users/me/写真/海 と 空.jpg' /tmp/plain.txt";
        assert_eq!(dropped_paths(text, &exists), paths(&[A, B, C]));
        let text = "\"/Users/me/My Docs/report 2026.pdf\" \"/Users/me/写真/海 と 空.jpg\"";
        assert_eq!(dropped_paths(text, &exists), paths(&[A, B]));
        // A quote inside a name.
        let odd = "/tmp/it's.txt";
        assert_eq!(
            dropped_paths(r"'/tmp/it'\''s.txt'", &only(&[odd])),
            paths(&[odd])
        );
    }

    #[test]
    fn reads_one_path_per_line() {
        // Unescaped names with spaces, one per line (LF or CRLF).
        let exists = only(&[A, B]);
        let text = format!("{A}\n{B}\n");
        assert_eq!(dropped_paths(&text, &exists), paths(&[A, B]));
        let text = format!("{A}\r\n{B}\r\n");
        assert_eq!(dropped_paths(&text, &exists), paths(&[A, B]));
    }

    #[test]
    fn reads_one_unescaped_path() {
        // WezTerm's `quote_dropped_files = "None"` with one file.
        assert_eq!(dropped_paths(A, &only(&[A])), paths(&[A]));
        assert_eq!(dropped_paths(&format!("  {A}\n"), &only(&[A])), paths(&[A]));
    }

    #[test]
    fn reads_file_urls() {
        let exists = only(&[A, B, C]);
        let text = "file:///Users/me/My%20Docs/report%202026.pdf \
             file://localhost/Users/me/%E5%86%99%E7%9C%9F/%E6%B5%B7%20%E3%81%A8%20%E7%A9%BA.jpg\n\
             file:///tmp/plain.txt";
        assert_eq!(dropped_paths(text, &exists), paths(&[A, B, C]));
        // Another machine's file is not ours.
        assert_eq!(dropped_paths("file://server/tmp/plain.txt", &exists), None);
        // A broken escape.
        assert_eq!(dropped_paths("file:///tmp/plain%2.txt", &exists), None);
    }

    #[test]
    fn reads_a_uri_list() {
        let text = "# from a drag\r\nfile:///tmp/plain.txt\r\nfile:///Users/me/My%20Docs/report%202026.pdf\r\n";
        assert_eq!(uri_list(text), paths(&[C, A]));
        assert_eq!(uri_list("https://example.com/a.png\r\n"), None);
        assert_eq!(uri_list("# nothing\r\n"), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_url_may_name_a_file_that_is_not_utf8() {
        use std::os::unix::ffi::OsStrExt;
        let got = uri_list("file:///tmp/a%FF.txt").unwrap();
        assert_eq!(got[0].as_os_str().as_bytes(), b"/tmp/a\xff.txt");
    }

    #[test]
    fn is_a_drop_only_when_every_path_exists() {
        let exists = only(&[C]);
        assert_eq!(dropped_paths("/tmp/plain.txt /tmp/gone.txt", &exists), None);
        // Words and relative names are never files.
        assert_eq!(dropped_paths("hello world", &only(&["hello"])), None);
        assert_eq!(dropped_paths("plain.txt", &only(&["plain.txt"])), None);
        assert_eq!(dropped_paths("~/plain.txt", &exists), None);
        assert_eq!(dropped_paths("", &exists), None);
        assert_eq!(dropped_paths(" \n ", &exists), None);
        // An open quote is no shell word, and no file either.
        assert_eq!(dropped_paths("'/tmp/plain.txt", &exists), None);
        // The same file twice is one.
        assert_eq!(
            dropped_paths("/tmp/plain.txt /tmp/plain.txt", &exists),
            paths(&[C])
        );
    }

    #[test]
    fn prompts_take_pasted_text_as_typed() {
        let exists = only(&[C]);
        let search = Mode::Search {
            query: String::new(),
        };
        assert_eq!(
            route_paste(&search, "a b\r\nc\t", &exists),
            PasteUse::Type("a bc".into())
        );
        // A dropped file is typed as its path into a prompt.
        let rename = Mode::Rename {
            original: "x".into(),
            buffer: "x".into(),
        };
        assert_eq!(
            route_paste(&rename, "/tmp/plain.txt", &exists),
            PasteUse::Type("/tmp/plain.txt".into())
        );
        for mode in [
            Mode::MakeDir {
                buffer: String::new(),
            },
            Mode::Pattern {
                kind: crate::mode::PatternKind::Mark,
                buffer: String::new(),
            },
            Mode::Annotate {
                step: AnnotateStep::Note {
                    buffer: String::new(),
                },
            },
            Mode::Dirs {
                kind: crate::history::DirListKind::Zoxide,
                items: vec![],
                selected: 0,
            },
        ] {
            assert_eq!(
                route_paste(&mode, "ab", &exists),
                PasteUse::Type("ab".into())
            );
        }
    }

    #[test]
    fn the_file_list_takes_a_drop() {
        let exists = only(&[C]);
        assert_eq!(
            route_paste(&Mode::Filer, "/tmp/plain.txt\n", &exists),
            PasteUse::Drop(vec![PathBuf::from(C)])
        );
        assert_eq!(route_paste(&Mode::Filer, "dd", &exists), PasteUse::NotFiles);
    }

    #[test]
    fn questions_and_views_ignore_a_paste() {
        let exists = only(&[C]);
        for mode in [
            Mode::ConfirmDelete {
                items: vec![],
                kind: crate::delete_confirm::DeleteKind::Normal,
            },
            Mode::ConfirmUndo {
                question: String::new(),
            },
            Mode::Preview,
            Mode::Sort { selected: 0 },
            Mode::Visual {
                anchor: PathBuf::from(C),
            },
            Mode::Drop {
                offer: DropOffer {
                    paths: vec![],
                    from: DropFrom::Outside,
                    to: PaneType::Left,
                },
                selected: 0,
            },
        ] {
            assert_eq!(route_paste(&mode, "y", &exists), PasteUse::Ignore);
            assert_eq!(route_paste(&mode, C, &exists), PasteUse::Ignore);
        }
    }
}
