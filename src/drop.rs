//! Files dropped on kura: from outside (a file manager such as Finder, by
//! way of the terminal) or from the other pane (a mouse drag, see
//! [`crate::mouse`]).
//!
//! Terminals paste the paths of files dropped on them as text. kura asks
//! for pasted text as one event (bracketed paste, see
//! [`crate::terminal::enter`]) and [`route_paste`] decides what it is:
//! text for the prompt being typed in, a drop when every part of it is an
//! existing file ([`dropped_paths`]), or nothing. A drop opens the menu of
//! [`DropOffer`] (Copy / Move / Open their folder / Cancel), which does not depend on how the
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

impl DropOffer {
    /// The rows of the menu for this drop, in order: the first is the
    /// default (Enter) and the last is Cancel.
    ///
    /// Showing where the entries are is offered only for files from
    /// outside: entries dragged from a pane are already shown there.
    pub fn choices(&self) -> &'static [DropChoice] {
        match self.from {
            DropFrom::Outside => &[
                DropChoice::Copy,
                DropChoice::Move,
                DropChoice::Reveal,
                DropChoice::Cancel,
            ],
            DropFrom::Pane(_) => &[DropChoice::Copy, DropChoice::Move, DropChoice::Cancel],
        }
    }
}

/// The rows of the drop menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropChoice {
    Copy,
    Move,
    /// Not take them in: open the folder they are in, with the cursor on
    /// the first of them.
    Reveal,
    Cancel,
}

impl DropChoice {
    pub fn label(self) -> Tr {
        match self {
            DropChoice::Copy => Tr::new("Copy here", "ここへコピー"),
            DropChoice::Move => Tr::new("Move here", "ここへ移動"),
            DropChoice::Reveal => Tr::new("Open their folder here", "その場所をここで開く"),
            DropChoice::Cancel => Tr::new("Cancel", "やめる"),
        }
    }

    /// The key that chooses the row in the menu.
    pub fn key(self) -> &'static str {
        match self {
            DropChoice::Copy => "c",
            DropChoice::Move => "m",
            DropChoice::Reveal => "o",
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
    /// Not a drop, and a part of it is on a share of a file server
    /// (`\\host\share`, as given) that is not mounted in WSL.
    Unmounted(String),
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
pub fn route_paste(
    mode: &Mode,
    text: &str,
    exists: &dyn Fn(&Path) -> bool,
    wsl: Option<&WslDrop>,
) -> PasteUse {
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
                kind: crate::history::DirListKind::Zoxide | crate::history::DirListKind::Find,
                ..
            }
    );
    if typed {
        return PasteUse::Type(text.chars().filter(|c| !c.is_control()).collect());
    }
    if !matches!(mode, Mode::Filer) {
        return PasteUse::Ignore;
    }
    let found = dropped_paths(text, exists).or_else(|| windows_paths(text, wsl?, exists));
    match found {
        Some(paths) => PasteUse::Drop(paths),
        None => match wsl.and_then(|w| unmounted_share(text, w)) {
            Some(share) => PasteUse::Unmounted(share),
            None => PasteUse::NotFiles,
        },
    }
}

/// The files in text a terminal pasted for a drop, if every part of it is
/// an existing file or folder; `None` otherwise.
///
/// Terminals write the paths in different ways: escaped with backslashes
/// (Ghostty, iTerm2, Terminal.app, WezTerm by default), quoted (kitty,
/// WezTerm's other settings), separated by spaces or line breaks, or as
/// `file://` URLs. Read as shell words first, then with only the spaces
/// escaped ([`space_escaped_words`]), then one path per line, then split
/// where a new path starts after a space, then the whole text as one path;
/// the first reading whose parts all exist wins. Only absolute paths and
/// `file://` URLs count, so that ordinary words never name a file by
/// chance.
///
/// A name may end in a space, so the unescaped readings are tried as
/// written before the space around them is taken for a separator.
pub fn dropped_paths(text: &str, exists: &dyn Fn(&Path) -> bool) -> Option<Vec<PathBuf>> {
    let whole = text.trim();
    if whole.is_empty() {
        return None;
    }
    let starts_path = |s: &str| s.starts_with('/') || s.starts_with("file://");
    let readings = [
        shell_words(text),
        Some(space_escaped_words(text)),
        Some(
            whole
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect(),
        ),
        Some(split_before(text, starts_path)),
        Some(split_before(whole, starts_path)),
        Some(vec![text.to_string()]),
        Some(vec![whole.to_string()]),
    ];
    readings.into_iter().flatten().find_map(|words| {
        let paths: Option<Vec<PathBuf>> = words.iter().map(|w| to_path(w)).collect();
        let paths = dedup(paths?);
        (!paths.is_empty() && paths.iter().all(|p| exists(p))).then_some(paths)
    })
}

/// What WSL needs to turn the Windows paths a Windows app drops
/// (`C:\Users\…`, `\\wsl.localhost\<distro>\…`) into paths of this Linux.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WslDrop {
    /// Where Windows drives are mounted (`/mnt/` unless `/etc/wsl.conf`
    /// says otherwise): `C:\` is `<mount_root>c`.
    pub mount_root: PathBuf,
    /// This distribution's name (`WSL_DISTRO_NAME`): only
    /// `\\wsl.localhost\<it>\…` and `\\wsl$\<it>\…` are ours.
    pub distro: Option<String>,
    /// The shares of file servers mounted in WSL (from `/proc/mounts`,
    /// see [`share_mounts`]): `\\host\share\…` is under one of them.
    pub shares: Vec<ShareMount>,
}

/// A share of a file server mounted in WSL (with drvfs, or with Linux's
/// SMB client): `\\host\share` (or a folder in it) at `target`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareMount {
    /// The parts of the source: host, share and maybe folders in it.
    pub source: Vec<String>,
    /// Where it is mounted.
    pub target: PathBuf,
}

impl WslDrop {
    /// The context of this machine, `None` when it is not WSL. Reads the
    /// environment, `/proc/sys/kernel/osrelease`, `/etc/wsl.conf` and
    /// `/proc/mounts`.
    ///
    /// Called for each paste, so a share mounted while kura runs is
    /// followed. `/proc/mounts` is made by the kernel from what it has in
    /// memory (it does not touch the shares), and it is read with limits
    /// on its size and lines.
    pub fn detect() -> Option<WslDrop> {
        let distro = std::env::var("WSL_DISTRO_NAME").ok();
        let osrelease = std::fs::read_to_string("/proc/sys/kernel/osrelease").ok();
        if !crate::media::is_wsl(distro.as_deref(), osrelease.as_deref()) {
            return None;
        }
        let conf = std::fs::read_to_string("/etc/wsl.conf").ok();
        Some(WslDrop {
            mount_root: automount_root(conf.as_deref()),
            distro: distro.filter(|d| !d.trim().is_empty()),
            shares: std::fs::File::open("/proc/mounts")
                .ok()
                .and_then(read_mounts)
                .map_or_else(Vec::new, |m| share_mounts(&m)),
        })
    }
}

/// The most of `/proc/mounts` that is read, and the most lines taken.
const MOUNTS_MAX_BYTES: u64 = 256 * 1024;
const MOUNTS_MAX_LINES: usize = 4096;

/// The text of `/proc/mounts` from `source`, at most [`MOUNTS_MAX_BYTES`]
/// of it (without a cut last line). procfs gives no size, so it is read
/// with a limit.
fn read_mounts(source: impl std::io::Read) -> Option<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    source.take(MOUNTS_MAX_BYTES).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 >= MOUNTS_MAX_BYTES {
        let end = bytes.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        bytes.truncate(end);
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The shares of file servers in the text of `/proc/mounts`: lines of
/// drvfs (WSL1), of 9p with `aname=drvfs` (WSL2), and of Linux's SMB
/// client (cifs, smb3) whose source is a UNC path (`//host/share`,
/// `\\host\share`, or for drvfs else the `path=UNC\…` of the options).
/// Octal escapes (`\040`) are undone. At most [`MOUNTS_MAX_LINES`] lines
/// are read.
pub fn share_mounts(mounts: &str) -> Vec<ShareMount> {
    mounts
        .lines()
        .take(MOUNTS_MAX_LINES)
        .filter_map(|line| {
            let mut fields = line.split_ascii_whitespace();
            let (source, target, fstype, options) = (
                fields.next()?,
                fields.next()?,
                fields.next()?,
                fields.next()?,
            );
            let drvfs = fstype == "drvfs"
                || (fstype == "9p"
                    && options
                        .split(',')
                        .any(|o| o == "aname=drvfs" || o.starts_with("aname=drvfs;")));
            // Mounted by Linux's SMB client: the source is `//host/share`.
            let smb = fstype == "cifs" || fstype == "smb3";
            if !drvfs && !smb {
                return None;
            }
            let source = String::from_utf8_lossy(&octal_unescape(source)).into_owned();
            let source = unc_parts(&source).or_else(|| {
                if !drvfs {
                    return None;
                }
                let path = options
                    .split([',', ';'])
                    .find_map(|o| o.strip_prefix("path="))?;
                let path = String::from_utf8_lossy(&octal_unescape(path)).into_owned();
                let rest = path.strip_prefix("UNC").filter(|r| r.starts_with('\\'))?;
                unc_parts(&format!("\\{rest}"))
            })?;
            Some(ShareMount {
                source,
                target: path_from_bytes(octal_unescape(target)),
            })
        })
        .collect()
}

/// A field of `/proc/mounts` with its `\ooo` escapes (of space, tab, line
/// break and backslash) undone.
fn octal_unescape(field: &str) -> Vec<u8> {
    let b = field.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let octal = b.get(i + 1..i + 4).filter(|d| {
            b[i] == b'\\' && d.iter().all(|c| (b'0'..=b'7').contains(c)) && d[0] <= b'3'
        });
        if let Some(d) = octal {
            out.push((d[0] - b'0') * 64 + (d[1] - b'0') * 8 + (d[2] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// The parts of a UNC path (`\\host\share\…`, `//host/…`, with doubled
/// backslashes, or `\\?\UNC\host\share\…`): host, share, and the rest.
/// `None` when it does not start with two separators or has no host and
/// share.
fn unc_parts(word: &str) -> Option<Vec<String>> {
    let is_sep = |c: char| c == '\\' || c == '/';
    let rest = word.strip_prefix(is_sep)?;
    if !rest.starts_with(is_sep) {
        return None;
    }
    let mut parts: Vec<String> = rest
        .split(is_sep)
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    // The long form `\\?\UNC\host\share`.
    if parts.len() >= 2 && parts[0] == "?" && parts[1].eq_ignore_ascii_case("UNC") {
        parts.drain(..2);
    }
    (parts.len() >= 2).then_some(parts)
}

/// Whether a host is WSL's own (`\\wsl.localhost\<distro>`).
fn is_wsl_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("wsl.localhost") || host.eq_ignore_ascii_case("wsl$")
}

/// A UNC path (its [`unc_parts`]) as a path under the mounted share it is
/// in: the longest source that its parts start with, compared part by
/// part (`share-g` is not `share-gx`) and ignoring case, as Windows does.
/// `None` when no share holds it, or the rest has `.` or `..`.
fn under_share(parts: &[String], shares: &[ShareMount]) -> Option<PathBuf> {
    let same = |a: &str, b: &str| a == b || a.to_lowercase() == b.to_lowercase();
    let share = shares
        .iter()
        .filter(|m| {
            m.source.len() <= parts.len() && m.source.iter().zip(parts).all(|(a, b)| same(a, b))
        })
        .max_by_key(|m| m.source.len())?;
    let rest = &parts[share.source.len()..];
    if rest.iter().any(|p| p == "." || p == "..") {
        return None;
    }
    let mut path = share.target.clone();
    path.extend(rest);
    Some(path)
}

/// `text` with the shell escapes `\\` and `\$` undone (left to right, so
/// `\\\\` is `\\`), as some terminals write a dropped Windows path.
fn unescape_shell(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(&n @ ('\\' | '$')) = chars.peek() {
                out.push(n);
                chars.next();
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// The first share (`\\host\share`) named in pasted text that is not
/// mounted in WSL: for a hint when the text is not a drop. Only paths
/// that start with `\\` count (not `//…`, which may be a Linux path, nor
/// `\\?\C:\…` or `\\.\…`). Each is read as written and with the shell
/// escapes undone; a path that either reading puts under a mounted share
/// is not counted.
pub fn unmounted_share(text: &str, wsl: &WslDrop) -> Option<String> {
    text.lines().find_map(|line| {
        let line = line.trim();
        let words = if line.contains(['"', '\'']) {
            quoted_words(line).unwrap_or_else(|| vec![line.to_string()])
        } else {
            split_at_windows_starts(line)
        };
        words.iter().find_map(|word| {
            let word = unquote(word.trim());
            let readings: Vec<Vec<String>> = [unescape_shell(word), word.to_string()]
                .iter()
                .filter(|w| w.starts_with(r"\\"))
                .filter_map(|w| unc_parts(w))
                .filter(|p| !is_wsl_host(&p[0]) && p[0] != "?" && p[0] != ".")
                .collect();
            if readings
                .iter()
                .any(|p| under_share(p, &wsl.shares).is_some())
            {
                return None;
            }
            readings.first().map(|p| format!("\\\\{}\\{}", p[0], p[1]))
        })
    })
}

/// The `root` of `[automount]` in `/etc/wsl.conf`, or WSL's default
/// `/mnt/` when it is not set (or not an absolute path).
pub fn automount_root(conf: Option<&str>) -> PathBuf {
    let default = PathBuf::from("/mnt/");
    let Some(conf) = conf else {
        return default;
    };
    let mut in_automount = false;
    for line in conf.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_automount = line
                .trim_start_matches('[')
                .trim_end_matches(']')
                .trim()
                .eq_ignore_ascii_case("automount");
            continue;
        }
        if !in_automount || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("root") {
            continue;
        }
        // A comment after the value.
        let value = value.split(['#', ';']).next().unwrap_or("").trim();
        let value = value.trim_matches(|c| c == '"' || c == '\'');
        if value.starts_with('/') {
            return PathBuf::from(value);
        }
    }
    default
}

/// The files in text a Windows app dropped on the terminal under WSL, as
/// paths of this Linux, if every part of it is one that exists; `None`
/// otherwise.
///
/// Backslashes are separators here, not shell escapes (read as shell
/// words, `C:\Users` would lose them), and the terminal may double them
/// (Rio writes `C:\\Users\\…`). Read as words split by unquoted
/// whitespace (`"…"` and `'…'` keep everything), then one path per line,
/// then split where a new Windows path starts after a space, then the
/// whole text as one path. A part may also be a Linux path. Last, the same
/// readings with the shell escapes `\\` and `\$` undone in the parts that
/// have a doubled backslash (`\\\\server\\share-g\$\\a.txt`,
/// `C:\\dir\\a\$b.txt`, see [`unescape_shell`]); a drive path written
/// plainly (`C:\x\$y`) keeps its backslashes as written.
pub fn windows_paths(
    text: &str,
    wsl: &WslDrop,
    exists: &dyn Fn(&Path) -> bool,
) -> Option<Vec<PathBuf>> {
    let whole = text.trim();
    if whole.is_empty() {
        return None;
    }
    let readings = [
        quoted_words(whole),
        Some(whole.lines().map(str::to_string).collect()),
        Some(split_at_windows_starts(whole)),
        Some(vec![whole.to_string()]),
    ];
    let readings: Vec<Vec<String>> = readings.into_iter().flatten().collect();
    // As written first; then with the shell escapes undone in the parts
    // that a terminal escaped (UNC paths start with `\\`, and escaped
    // paths double their separators), when there are any.
    let unescape = [false, true];
    let passes = if unescape_shell(whole) == whole {
        &unescape[..1]
    } else {
        &unescape[..]
    };
    passes.iter().find_map(|&unescape| {
        readings.iter().find_map(|words| {
            let words = words
                .iter()
                .map(|w| unquote(w.trim()))
                .filter(|w| !w.is_empty());
            let paths: Option<Vec<PathBuf>> = words
                .map(|w| {
                    let w = if unescape && w.contains(r"\\") {
                        std::borrow::Cow::Owned(unescape_shell(w))
                    } else {
                        std::borrow::Cow::Borrowed(w)
                    };
                    from_windows(&w, wsl).or_else(|| to_path(&w))
                })
                .collect();
            let paths = dedup(paths?);
            (!paths.is_empty() && paths.iter().all(|p| exists(p))).then_some(paths)
        })
    })
}

/// A Windows path as a path of this Linux: `C:\…` (or `C:/…`, or with
/// doubled backslashes) under the mount root, `\\wsl.localhost\<distro>\…`
/// and `\\wsl$\<distro>\…` of this distribution under `/`, other
/// `\\host\share\…` under where the share is mounted ([`WslDrop::shares`]).
/// `None` for anything else (shares not mounted, `C:` without a
/// separator).
pub fn from_windows(word: &str, wsl: &WslDrop) -> Option<PathBuf> {
    let is_sep = |c: char| c == '\\' || c == '/';
    let parts = |rest: &str| -> Vec<String> {
        rest.split(is_sep)
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect()
    };
    let mut chars = word.chars();
    if let (Some(drive), Some(':'), Some(sep)) = (chars.next(), chars.next(), chars.next()) {
        if drive.is_ascii_alphabetic() && is_sep(sep) {
            let mut path = wsl.mount_root.join(drive.to_ascii_lowercase().to_string());
            path.extend(parts(chars.as_str()));
            return Some(path);
        }
    }
    // `\\host\…`, `\\\\host\\…` (doubled) or `//host/…`.
    let rest = word.strip_prefix(is_sep)?;
    if !rest.starts_with(is_sep) {
        return None;
    }
    let mut parts = parts(rest).into_iter();
    let host = parts.next()?;
    if !is_wsl_host(&host) {
        return under_share(&unc_parts(word)?, &wsl.shares);
    }
    let distro = parts.next()?;
    if !wsl
        .distro
        .as_deref()
        .is_some_and(|d| d.eq_ignore_ascii_case(&distro))
    {
        return None;
    }
    let mut path = PathBuf::from("/");
    path.extend(parts);
    Some(path)
}

/// `text` split at unquoted whitespace; `"…"` and `'…'` keep everything
/// (backslashes too). `None` when a quote is left open.
fn quoted_words(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' | '\'' => {
                in_word = true;
                loop {
                    match chars.next()? {
                        q if q == c => break,
                        o => word.push(o),
                    }
                }
            }
            c if is_separator(c) => {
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

/// Whether `c` separates the paths of a drop, as in a shell. Only ASCII:
/// other spaces (the full-width U+3000, the U+202F before AM / PM in the
/// names of macOS screenshots) are parts of names, and terminals do not
/// escape them.
fn is_separator(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r')
}

/// `text` split at each separator that `starts_path` holds after: several
/// unescaped names with spaces in one line.
fn split_before(text: &str, starts_path: impl Fn(&str) -> bool) -> Vec<String> {
    let mut words = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        let next = i + c.len_utf8();
        if is_separator(c) && starts_path(&text[next..]) {
            words.push(text[start..i].to_string());
            start = next;
        }
    }
    words.push(text[start..].to_string());
    words
}

/// `text` split before each space that a Windows path follows (`X:\`,
/// `X:/` or `\\`).
fn split_at_windows_starts(text: &str) -> Vec<String> {
    split_before(text, |s| {
        let b = s.as_bytes();
        (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/'))
            || s.starts_with(r"\\")
    })
}

/// `word` without one pair of quotes around it.
fn unquote(word: &str) -> &str {
    for q in ['"', '\''] {
        if let Some(inner) = word.strip_prefix(q).and_then(|w| w.strip_suffix(q)) {
            return inner;
        }
    }
    word
}

/// The local files of a `text/uri-list` (RFC 2483): one URI per line,
/// lines starting with `#` are comments. `None` when a line is not a
/// `file://` URL of this machine.
/// Not used yet: for a terminal drag and drop protocol (kitty's), whose
/// drops come as `text/uri-list`.
#[cfg_attr(not(test), expect(dead_code, reason = "not used yet, see above"))]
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
            // Two hex digits: below 256.
            out.push(u8::try_from(hi * 16 + lo).ok()?);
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

/// Split `text` into words as a POSIX shell does: unquoted ASCII
/// whitespace ([`is_separator`]) separates them, a backslash escapes the
/// next character, `'…'` keeps everything and `"…"` keeps all but `\"`,
/// `\\`, `` \` `` and `\$`.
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
            c if is_separator(c) => {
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

/// Split `text` at the spaces without a backslash before them, and undo
/// only `\ `: WezTerm's default (`quote_dropped_files = "SpacesOnly"`)
/// leaves quotes and other backslashes in a name as they are.
fn space_escaped_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.next_if_eq(&' ').is_some() {
            word.push(' ');
        } else if !is_separator(c) {
            word.push(c);
        } else if !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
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

    /// Ghostty's `Shell.escape` (Rex has the same table of characters).
    fn ghostty(path: &str) -> String {
        let special = "\\ ()[]{}<>\"'`!#$&;|*?\t";
        path.chars()
            .flat_map(|c| special.contains(c).then_some('\\').into_iter().chain([c]))
            .collect()
    }

    /// Each of `names` alone, then all of them, written by `quote` with
    /// `sep` between them and `end` after the last, is read back.
    fn read_back(names: &[&str], quote: impl Fn(&str) -> String, sep: &str, end: &str) {
        let exists = only(names);
        let sets = names.iter().map(std::slice::from_ref).chain([names]);
        for set in sets {
            let quoted: Vec<String> = set.iter().map(|n| quote(n)).collect();
            let text = quoted.join(sep) + end;
            assert_eq!(dropped_paths(&text, &exists), paths(set), "{text:?}");
        }
    }

    /// Spaces that terminals do not escape: full-width, and the narrow one
    /// in the names of macOS screenshots.
    const UNICODE_SPACES: [&str; 3] = [
        "/Users/me/全角\u{3000}空白.txt",
        "/Users/me/全角\u{3000}と 半角.txt",
        "/Users/me/Screenshot 2026-12-17 at 10.00.00\u{202f}AM.png",
    ];

    #[test]
    fn only_ascii_spaces_separate_paths() {
        read_back(&UNICODE_SPACES, ghostty, " ", "");
        // WSL: a Windows path and a Linux one.
        let w = "/mnt/c/全角\u{3000}空白.txt";
        assert_eq!(
            windows_paths(
                "C:\\全角\u{3000}空白.txt /tmp/plain.txt",
                &wsl(),
                &only(&[w, C])
            ),
            paths(&[w, C])
        );
    }

    #[test]
    fn keeps_the_spaces_at_the_end_of_a_name() {
        let names = ["/tmp/末尾 ", "/tmp/two  ", "/tmp/wide\u{3000}"];
        read_back(&names, ghostty, " ", "");
        // kitty: as they are, one per line.
        read_back(&names, str::to_string, "\n", "");
        // Also in a folder whose name ends in one.
        let odd = "/tmp/末尾 /a ";
        assert_eq!(dropped_paths(odd, &only(&[odd])), paths(&[odd]));
    }

    #[test]
    fn reads_paths_with_only_their_spaces_escaped() {
        // WezTerm's default, "SpacesOnly", with a space after each file.
        let names = [
            "/tmp/it's a.txt",
            "/tmp/say \"海 と 空\".txt",
            r"/tmp/back\slash \ a.txt",
            "/tmp/末尾 ",
        ];
        read_back(&names, |n| n.replace(' ', r"\ "), " ", " ");
    }

    #[test]
    fn reads_several_unescaped_paths_in_one_line() {
        // WezTerm's "None" adds a space at the end.
        let names = [A, B, C, "/tmp/it's a.txt", UNICODE_SPACES[1]];
        read_back(&names, str::to_string, " ", "");
        read_back(&names, str::to_string, " ", " ");
        // Still no drop when one of them is gone.
        assert_eq!(dropped_paths(&format!("{A} {B}"), &only(&[A])), None);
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
            route_paste(&search, "a b\r\nc\t", &exists, None),
            PasteUse::Type("a bc".into())
        );
        // A dropped file is typed as its path into a prompt.
        let rename = Mode::Rename {
            original: "x".into(),
            buffer: "x".into(),
        };
        assert_eq!(
            route_paste(&rename, "/tmp/plain.txt", &exists, None),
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
            Mode::Dirs {
                kind: crate::history::DirListKind::Find,
                items: vec![],
                selected: 0,
            },
        ] {
            assert_eq!(
                route_paste(&mode, "ab", &exists, None),
                PasteUse::Type("ab".into())
            );
        }
    }

    #[test]
    fn the_file_list_takes_a_drop() {
        let exists = only(&[C]);
        assert_eq!(
            route_paste(&Mode::Filer, "/tmp/plain.txt\n", &exists, None),
            PasteUse::Drop(vec![PathBuf::from(C)])
        );
        assert_eq!(
            route_paste(&Mode::Filer, "dd", &exists, None),
            PasteUse::NotFiles
        );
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
            assert_eq!(route_paste(&mode, "y", &exists, None), PasteUse::Ignore);
            assert_eq!(route_paste(&mode, C, &exists, None), PasteUse::Ignore);
        }
    }

    fn wsl() -> WslDrop {
        WslDrop {
            mount_root: PathBuf::from("/mnt/"),
            distro: Some("Ubuntu".into()),
            shares: Vec::new(),
        }
    }

    const W: &str = "/mnt/c/Users/me/My Docs/report 2026.pdf";
    const W2: &str = "/mnt/d/写真/海 と 空.jpg";

    #[test]
    fn converts_windows_drive_paths() {
        let w = wsl();
        let p = |s: &str| from_windows(s, &w);
        assert_eq!(
            p(r"C:\Users\me\a.txt"),
            Some("/mnt/c/Users/me/a.txt".into())
        );
        // Rio doubles the backslashes.
        assert_eq!(
            p(r"C:\\Users\\me\\a.txt"),
            Some("/mnt/c/Users/me/a.txt".into())
        );
        assert_eq!(p("C:/Users/me/a.txt"), Some("/mnt/c/Users/me/a.txt".into()));
        // The drive letter in either case; the root of a drive.
        assert_eq!(p(r"d:\x"), Some("/mnt/d/x".into()));
        assert_eq!(p(r"D:\"), Some("/mnt/d".into()));
        // Not paths of a drive.
        assert_eq!(p("C:"), None);
        assert_eq!(p("C:foo"), None);
        assert_eq!(p("1:/x"), None);
        assert_eq!(p("/tmp/x"), None);
        assert_eq!(p("hello"), None);
    }

    #[test]
    fn converts_paths_of_this_distribution() {
        let w = wsl();
        let p = |s: &str| from_windows(s, &w);
        let home = Some(PathBuf::from("/home/me/a b.txt"));
        assert_eq!(p(r"\\wsl.localhost\Ubuntu\home\me\a b.txt"), home);
        assert_eq!(p(r"\\wsl$\Ubuntu\home\me\a b.txt"), home);
        assert_eq!(p(r"\\\\wsl.localhost\\Ubuntu\\home\\me\\a b.txt"), home);
        assert_eq!(p(r"\\\\wsl$\\ubuntu\\home\\me\\a b.txt"), home);
        assert_eq!(p("//wsl.localhost/Ubuntu/home/me/a b.txt"), home);
        assert_eq!(p(r"\\WSL.LOCALHOST\Ubuntu\"), Some("/".into()));
        // Another distribution, another machine, or no distribution name.
        assert_eq!(p(r"\\wsl.localhost\Debian\home\me\a.txt"), None);
        assert_eq!(p(r"\\server\share\a.txt"), None);
        assert_eq!(p(r"\wsl.localhost\Ubuntu\a.txt"), None);
        let nameless = WslDrop {
            distro: None,
            ..wsl()
        };
        assert_eq!(from_windows(r"\\wsl$\Ubuntu\a.txt", &nameless), None);
    }

    #[test]
    fn follows_the_automount_root() {
        assert_eq!(automount_root(None), PathBuf::from("/mnt/"));
        assert_eq!(automount_root(Some("")), PathBuf::from("/mnt/"));
        let conf = "[boot]\nsystemd=true\nroot = /nope/\n\n[automount]\n# where\nenabled = true\nroot = /win  # drives\noptions = \"metadata\"\n";
        assert_eq!(automount_root(Some(conf)), PathBuf::from("/win"));
        assert_eq!(
            automount_root(Some("[automount]\nroot=\"/\"\n")),
            PathBuf::from("/")
        );
        // Not an absolute path: the default.
        assert_eq!(
            automount_root(Some("[automount]\nroot = win\n")),
            PathBuf::from("/mnt/")
        );
        let w = WslDrop {
            mount_root: automount_root(Some(conf)),
            distro: None,
            shares: Vec::new(),
        };
        assert_eq!(from_windows(r"C:\a", &w), Some("/win/c/a".into()));
        let w = WslDrop {
            mount_root: "/".into(),
            distro: None,
            shares: Vec::new(),
        };
        assert_eq!(from_windows(r"C:\a", &w), Some("/c/a".into()));
    }

    #[test]
    fn reads_windows_paths_dropped_under_wsl() {
        let w = wsl();
        let exists = only(&[W, W2, C]);
        let wp = |text: &str| windows_paths(text, &w, &exists);
        // One file, as Rio pastes it (doubled backslashes), and plain.
        assert_eq!(wp(r"C:\\Users\\me\\My Docs\\report 2026.pdf"), paths(&[W]));
        assert_eq!(wp(r"C:\Users\me\My Docs\report 2026.pdf "), paths(&[W]));
        // Quoted, alone or several separated by spaces.
        assert_eq!(wp(r#""C:\Users\me\My Docs\report 2026.pdf""#), paths(&[W]));
        assert_eq!(wp(r"'C:\Users\me\My Docs\report 2026.pdf'"), paths(&[W]));
        assert_eq!(
            wp(r#""C:\\Users\\me\\My Docs\\report 2026.pdf" "D:\\写真\\海 と 空.jpg""#),
            paths(&[W, W2])
        );
        // One per line, LF or CRLF.
        assert_eq!(
            wp("C:\\Users\\me\\My Docs\\report 2026.pdf\r\nD:\\写真\\海 と 空.jpg\r\n"),
            paths(&[W, W2])
        );
        // Unquoted names with spaces, separated by spaces.
        assert_eq!(
            wp(r"C:\Users\me\My Docs\report 2026.pdf D:\写真\海 と 空.jpg"),
            paths(&[W, W2])
        );
        // Without spaces, separated by spaces; mixed with a Linux path.
        let exists2 = only(&["/mnt/c/a.txt", "/mnt/c/b.txt", C]);
        assert_eq!(
            windows_paths(r"C:\\a.txt C:\\b.txt /tmp/plain.txt", &w, &exists2),
            paths(&["/mnt/c/a.txt", "/mnt/c/b.txt", C])
        );
        // A file in this distribution.
        let mine = "/home/me/a b.txt";
        assert_eq!(
            windows_paths(
                r"\\\\wsl.localhost\\Ubuntu\\home\\me\\a b.txt",
                &w,
                &only(&[mine])
            ),
            paths(&[mine])
        );
        // Every part must exist.
        assert_eq!(wp(r"C:\Users\me\gone.txt"), None);
        assert_eq!(
            wp(r"C:\\Users\\me\\My Docs\\report 2026.pdf C:\\gone"),
            None
        );
        assert_eq!(wp("hello world"), None);
        assert_eq!(wp(""), None);
    }

    #[test]
    fn windows_paths_are_a_drop_only_under_wsl() {
        let w = wsl();
        let exists = only(&[W, C]);
        let text = r"C:\\Users\\me\\My Docs\\report 2026.pdf";
        assert_eq!(
            route_paste(&Mode::Filer, text, &exists, Some(&w)),
            PasteUse::Drop(vec![PathBuf::from(W)])
        );
        // Not WSL (macOS, Linux): as before.
        assert_eq!(
            route_paste(&Mode::Filer, text, &exists, None),
            PasteUse::NotFiles
        );
        // Linux paths are read as before under WSL too.
        assert_eq!(
            route_paste(&Mode::Filer, "/tmp/plain.txt\n", &exists, Some(&w)),
            PasteUse::Drop(vec![PathBuf::from(C)])
        );
        assert_eq!(
            route_paste(&Mode::Filer, "dd", &exists, Some(&w)),
            PasteUse::NotFiles
        );
        // A prompt still takes the text as typed.
        let search = Mode::Search {
            query: String::new(),
        };
        assert_eq!(
            route_paste(&search, r"C:\a", &exists, Some(&w)),
            PasteUse::Type(r"C:\a".into())
        );
    }
    /// `/proc/mounts` of a WSL2 with shares mounted from `/etc/fstab`
    /// (9p, `aname=drvfs`), and lines that are not shares of a server.
    const MOUNTS: &str = "\
C:\\134 /mnt/c 9p rw,noatime,dirsync,aname=drvfs;path=C:\\;uid=1000;gid=1000,trans=fd 0 0
//fileserver.example/share-g$ /mnt/share-g 9p ro,noatime,aname=drvfs;path=UNC\\fileserver.example/share-g$;uid=1000,trans=fd 0 0
//FileServer.example/share-gx /mnt/gx 9p rw,aname=drvfs;path=UNC\\FileServer.example/share-gx,trans=fd 0 0
//fileserver.example/share-g$/深い\\040所 /mnt/deep 9p rw,aname=drvfs;path=UNC\\fileserver.example/share-g$/深い所,trans=fd 0 0
//nas/my\\040docs /mnt/my\\040docs 9p rw,aname=drvfs,trans=fd 0 0
//other/share /mnt/other 9p rw,aname=drvfsx;path=x,trans=fd 0 0
//cifs/share /mnt/cifs cifs rw,vers=3.0 0 0
//NAS2/Photos\\040Old /mnt/photos smb3 rw,vers=3.1.1 0 0
//nfs/share /mnt/nfs nfs4 rw 0 0
tmpfs /tmp tmpfs rw 0 0
";

    fn wsl_with_shares() -> WslDrop {
        WslDrop {
            shares: share_mounts(MOUNTS),
            ..wsl()
        }
    }

    #[test]
    fn reads_the_shares_in_proc_mounts() {
        let shares = share_mounts(MOUNTS);
        let found: Vec<(Vec<&str>, &str)> = shares
            .iter()
            .map(|m| {
                (
                    m.source.iter().map(String::as_str).collect(),
                    m.target.to_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            found,
            vec![
                (vec!["fileserver.example", "share-g$"], "/mnt/share-g"),
                (vec!["FileServer.example", "share-gx"], "/mnt/gx"),
                (
                    vec!["fileserver.example", "share-g$", "深い 所"],
                    "/mnt/deep"
                ),
                (vec!["nas", "my docs"], "/mnt/my docs"),
                (vec!["cifs", "share"], "/mnt/cifs"),
                (vec!["NAS2", "Photos Old"], "/mnt/photos"),
            ]
        );
        // WSL1 (drvfs), the source with escaped backslashes; a source
        // that is not a UNC path, with `path=UNC\…` in the options.
        let wsl1 = share_mounts(
            "\\134\\134srv\\134pub /mnt/pub drvfs rw,noatime 0 0\n\
             drvfs /mnt/z 9p rw,aname=drvfs;path=UNC\\srv\\z;uid=1000 0 0\n\
             C: /mnt/c drvfs rw 0 0\n\
             share /mnt/q cifs rw,path=UNC\\srv\\q 0 0\n",
        );
        assert_eq!(
            wsl1,
            vec![
                ShareMount {
                    source: vec!["srv".into(), "pub".into()],
                    target: "/mnt/pub".into(),
                },
                ShareMount {
                    source: vec!["srv".into(), "z".into()],
                    target: "/mnt/z".into(),
                },
            ]
        );
        assert_eq!(share_mounts(""), Vec::new());
        assert_eq!(share_mounts("garbage\n\n//a/b /x 9p\n"), Vec::new());
    }

    #[test]
    fn the_lines_of_proc_mounts_read_are_limited() {
        let line = "//srv/s /mnt/s drvfs rw 0 0\n";
        let many = line.repeat(MOUNTS_MAX_LINES + 10);
        assert_eq!(share_mounts(&many).len(), MOUNTS_MAX_LINES);
    }

    #[test]
    fn converts_paths_on_mounted_shares() {
        let w = wsl_with_shares();
        let p = |s: &str| from_windows(s, &w);
        let file = Some(PathBuf::from("/mnt/share-g/dir/file.xlsx"));
        assert_eq!(p(r"\\fileserver.example\share-g$\dir\file.xlsx"), file);
        // Doubled backslashes, slashes, and host and share in other case.
        assert_eq!(p(r"\\\\fileserver.example\\share-g$\\dir\\file.xlsx"), file);
        assert_eq!(p("//fileserver.example/share-g$/dir/file.xlsx"), file);
        assert_eq!(p(r"\\FILESERVER.EXAMPLE\Share-G$\dir\file.xlsx"), file);
        assert_eq!(
            p(r"\\fileserver.example\share-gx\a"),
            Some("/mnt/gx/a".into())
        );
        // The share itself.
        assert_eq!(
            p(r"\\fileserver.example\share-g$"),
            Some("/mnt/share-g".into())
        );
        // The longest source wins: a folder of the share mounted apart.
        assert_eq!(
            p(r"\\fileserver.example\share-g$\深い 所\海 と 空.jpg"),
            Some("/mnt/deep/海 と 空.jpg".into())
        );
        // `\040` in /proc/mounts is a space.
        assert_eq!(
            p(r"\\nas\my docs\a b.txt"),
            Some("/mnt/my docs/a b.txt".into())
        );
        // Parts are compared whole: `share-g` is neither `share-g$` nor
        // `share-gx`.
        assert_eq!(p(r"\\fileserver.example\share-g\a"), None);
        assert_eq!(p(r"\\fileserver.example\share-gxy\a"), None);
        // Not mounted, not a drvfs mount, or leaving the share.
        assert_eq!(p(r"\\elsewhere\share\a"), None);
        assert_eq!(p(r"\\nfs\share\a"), None);
        // Shares mounted with Linux's SMB client (cifs, smb3).
        assert_eq!(p(r"\\cifs\share\a"), Some("/mnt/cifs/a".into()));
        assert_eq!(
            p(r"\\nas2\photos old\海.jpg"),
            Some("/mnt/photos/海.jpg".into())
        );
        assert_eq!(p(r"\\other\share\a"), None);
        assert_eq!(p(r"\\fileserver.example\share-g$\..\..\etc\passwd"), None);
        assert_eq!(p(r"\\fileserver.example"), None);
        // Drives and this distribution, as before.
        assert_eq!(
            p(r"C:\Users\me\a.txt"),
            Some("/mnt/c/Users/me/a.txt".into())
        );
        assert_eq!(
            p(r"\\wsl.localhost\Ubuntu\home\me\a.txt"),
            Some("/home/me/a.txt".into())
        );
    }

    #[test]
    fn reads_shell_escaped_paths_on_shares() {
        let w = wsl_with_shares();
        let file = "/mnt/share-g/dir/file.xlsx";
        let spaced = "/mnt/share-g/My Docs/報告 2026.xlsx";
        let other = "/mnt/gx/a$b.txt";
        let exists = only(&[file, spaced, other, W]);
        let wp = |text: &str| windows_paths(text, &w, &exists);
        // As the terminal of the Issue writes it.
        assert_eq!(
            wp(r"\\\\fileserver.example\\share-g\$\\dir\\file.xlsx"),
            paths(&[file])
        );
        // Unescaped, plain and doubled, as before.
        assert_eq!(
            wp(r"\\fileserver.example\share-g$\dir\file.xlsx"),
            paths(&[file])
        );
        assert_eq!(
            wp(r"\\\\fileserver.example\\share-g$\\dir\\file.xlsx"),
            paths(&[file])
        );
        // Spaces, Japanese and `$` in the names; several on lines, and
        // mixed with a drive path.
        assert_eq!(
            wp(r"\\\\fileserver.example\\share-g\$\\My Docs\\報告 2026.xlsx"),
            paths(&[spaced])
        );
        assert_eq!(
            wp("\\\\\\\\fileserver.example\\\\share-g\\$\\\\dir\\\\file.xlsx\n\\\\\\\\FileServer.example\\\\share-gx\\\\a\\$b.txt\n"),
            paths(&[file, other])
        );
        assert_eq!(
            wp(
                r"\\\\fileserver.example\\share-g\$\\My Docs\\報告 2026.xlsx C:\\Users\\me\\My Docs\\report 2026.pdf"
            ),
            paths(&[spaced, W])
        );
        // On a mounted share, but missing.
        assert_eq!(wp(r"\\\\fileserver.example\\share-g\$\\gone.txt"), None);
    }

    #[test]
    fn tells_of_a_share_that_is_not_mounted() {
        let w = wsl_with_shares();
        let file = "/mnt/share-g/dir/file.xlsx";
        let exists = only(&[file, C]);
        let route = |text: &str| route_paste(&Mode::Filer, text, &exists, Some(&w));
        // The escaped share is mounted: a drop, though the text read as
        // written names `share-g`, which is not.
        assert_eq!(
            route(r"\\\\fileserver.example\\share-g\$\\dir\\file.xlsx"),
            PasteUse::Drop(vec![PathBuf::from(file)])
        );
        // Shares not mounted, written in any way.
        let unmounted = PasteUse::Unmounted(r"\\elsewhere\pub$".into());
        assert_eq!(route(r"\\elsewhere\pub$\a b.txt"), unmounted);
        assert_eq!(route(r"\\\\elsewhere\\pub\$\\a b.txt"), unmounted);
        assert_eq!(route(r#""\\elsewhere\pub$\a b.txt""#), unmounted);
        assert_eq!(
            route("\\\\fileserver.example\\share-g$\\dir\\file.xlsx\n\\\\elsewhere\\pub$\\a.txt\n"),
            unmounted
        );
        // Mounted, but the file is missing: not a list of existing files.
        assert_eq!(
            route(r"\\\\fileserver.example\\share-g\$\\gone.txt"),
            PasteUse::NotFiles
        );
        // WSL's own paths, drives and other text are not shares.
        assert_eq!(route(r"\\wsl.localhost\Debian\a.txt"), PasteUse::NotFiles);
        assert_eq!(route(r"C:\gone.txt"), PasteUse::NotFiles);
        assert_eq!(route("hello"), PasteUse::NotFiles);
        // Not WSL: as before.
        assert_eq!(
            route_paste(&Mode::Filer, r"\\elsewhere\pub$\a.txt", &exists, None),
            PasteUse::NotFiles
        );
    }

    #[test]
    fn undoes_only_the_shell_escapes_of_backslashes_and_dollars() {
        assert_eq!(unescape_shell(r"\\\\a\\b\$c"), r"\\a\b$c");
        assert_eq!(unescape_shell(r"\\\\\\"), r"\\\");
        assert_eq!(unescape_shell(r"C:\Users\a b"), r"C:\Users\a b");
        assert_eq!(unescape_shell(r"a\ b\'c"), r"a\ b\'c");
    }
    #[test]
    fn reads_paths_as_written_before_undoing_escapes() {
        let w = WslDrop {
            shares: share_mounts("//srv/s /mnt/s cifs rw 0 0\n"),
            ..wsl()
        };
        // A drive path keeps its backslashes: `\$` is a separator and a `$`.
        let both = only(&["/mnt/c/x/$y", "/mnt/c/x$y"]);
        assert_eq!(
            windows_paths(r"C:\x\$y", &w, &both),
            paths(&["/mnt/c/x/$y"])
        );
        assert_eq!(windows_paths(r"C:\x\$y", &w, &only(&["/mnt/c/x$y"])), None);
        // Escaped by the terminal, a drive path doubles its backslashes.
        let file = "/mnt/c/dir/a$b.txt";
        assert_eq!(
            windows_paths(r"C:\\dir\\a\$b.txt", &w, &only(&[file])),
            paths(&[file])
        );
        let both = only(&["/mnt/c/dir/a/$b.txt", file]);
        assert_eq!(
            windows_paths(r"C:\\dir\\a\$b.txt", &w, &both),
            paths(&["/mnt/c/dir/a/$b.txt"])
        );
        // On a share, the reading as written wins when both exist.
        let both = only(&["/mnt/s/x/$y", "/mnt/s/x$y"]);
        let text = r"\\\\srv\\s\\x\$y";
        assert_eq!(windows_paths(text, &w, &both), paths(&["/mnt/s/x/$y"]));
        assert_eq!(
            windows_paths(text, &w, &only(&["/mnt/s/x$y"])),
            paths(&["/mnt/s/x$y"])
        );
    }

    #[test]
    fn tells_of_unmounted_shares_only_for_unc_paths() {
        let w = wsl_with_shares();
        let exists = only(&[C]);
        let route = |text: &str| route_paste(&Mode::Filer, text, &exists, Some(&w));
        // Slashes may be a Linux path or plain text.
        assert_eq!(route("//usr/local/bin/foo"), PasteUse::NotFiles);
        assert_eq!(route("// see a/b"), PasteUse::NotFiles);
        // Device paths are not shares.
        assert_eq!(route(r"\\?\C:\a.txt"), PasteUse::NotFiles);
        assert_eq!(route(r"\\.\pipe\x"), PasteUse::NotFiles);
        // The long form of a UNC path is the share.
        assert_eq!(
            route(r"\\?\UNC\elsewhere\pub\a.txt"),
            PasteUse::Unmounted(r"\\elsewhere\pub".into())
        );
        let file = "/mnt/share-g/dir/file.xlsx";
        assert_eq!(
            windows_paths(
                r"\\?\UNC\fileserver.example\share-g$\dir\file.xlsx",
                &w,
                &only(&[file])
            ),
            paths(&[file])
        );
    }

    #[test]
    fn of_a_share_mounted_twice_the_later_line_wins() {
        let w = WslDrop {
            shares: share_mounts(
                "//srv/s /mnt/first cifs rw 0 0\n//SRV/S /mnt/second drvfs rw 0 0\n",
            ),
            ..wsl()
        };
        assert_eq!(
            from_windows(r"\\srv\s\a.txt", &w),
            Some("/mnt/second/a.txt".into())
        );
    }

    #[test]
    fn reads_at_most_the_limit_of_proc_mounts_without_a_cut_line() {
        let line = "//srv/share /mnt/share cifs rw 0 0\n";
        let limit = usize::try_from(MOUNTS_MAX_BYTES).unwrap();
        let big = line.repeat(limit / line.len() + 10);
        let read = read_mounts(big.as_bytes()).unwrap();
        assert!(read.len() <= limit);
        assert!(read.len() > limit - line.len());
        assert!(read.ends_with('\n'));
        assert!(read.lines().all(|l| format!("{l}\n") == line));
        // Below the limit: all of it, a last line without a line break too.
        assert_eq!(read_mounts("a b\nc d".as_bytes()).unwrap(), "a b\nc d");
    }
}
