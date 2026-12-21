use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};

use crate::i18n::{tf, tt, Tr};
use ratatui_image::picker::Picker;

use crate::fs_utils::{sort_entries, SortBy};
use crate::git::{FileStatus, GitStatus};
use crate::git_load::GitLoad;
use crate::history::DirHistory;
use crate::media;
use crate::mode::{Mode, PaneType};
use crate::pattern::Pattern;
use crate::preview::{self, Listed, Origin, Previewer};
use crate::text_view::{self, PanePreview, PreviewContent, TextDoc};
use crate::vfs::{Entry, FileKind, Fs, LocalFs, Location};
use crate::watch::{self, FsEvent};

pub struct Pane {
    pub items: Vec<Entry>,
    pub selected: usize,
    /// Where the pane looks: the listed directory and its filesystem kind.
    pub location: Location,
    /// Marked entries, by path, so marks survive refreshes and re-sorting.
    pub marked: HashSet<PathBuf>,
    /// Chosen sort order (`None` = by name, byte order). Kept across refreshes.
    pub sort: Option<SortBy>,
    /// Reverse the sort order (toggled from the sort menu). Kept across
    /// refreshes, like `sort`.
    pub reverse: bool,
    /// List directories before files (on by default).
    pub dirs_first: bool,
    /// Cached git status of the listed directory (`None` outside a
    /// repository, or not come yet). Read in the background when the
    /// directory is (re)loaded ([`crate::git_load`]); a refresh keeps the
    /// old one until the new one comes.
    pub git: Option<GitStatus>,
    /// Reads [`Pane::git`] in the background.
    pub git_load: GitLoad,
    /// The folder shown before was in a repository: the git status column
    /// is kept while the status of this one is read, so that the listing
    /// does not move sideways and back.
    git_expected: bool,
    /// `M` / `i` were pressed while the status was read and not known:
    /// their values before. Put back if it comes as none (not a
    /// repository), so that they do not act in the next one.
    filters_waiting: Option<(bool, bool)>,
    /// `M` / `i` were put back so: `Some(out_of_time)`, for the status
    /// line ([`App::poll_git`]).
    pub git_refused: Option<bool>,
    /// Set while the cursor is where a request of an AI, and what was
    /// read again by itself after it, put it ([`AgentCursor`]). Gone once
    /// the user moves the cursor or the folder of the pane themselves.
    pub agent_cursor: Option<AgentCursor>,
    /// Show only entries with git changes (toggled with `M`).
    pub git_filter: bool,
    /// What is hidden: the names of `[startup] hide` (default), nothing,
    /// or those and the dot files (goes round with `.`).
    pub hiding: Hiding,
    /// The names hidden with the dot files (`[startup] hide`, #214).
    pub hide: Vec<Pattern>,
    /// Hide entries ignored by git (toggled with `i`; only inside a repository).
    pub hide_ignored: bool,
    /// Show the size and modified-time columns (toggled with `L`; on by default).
    pub show_columns: bool,
    /// List only the entries whose name matches, and every folder (`|`).
    /// Kept when the pane moves to another folder, like the filters.
    pub mask: Option<Pattern>,
    /// The filesystem `location` is on; every file operation of the
    /// pane goes through it.
    pub fs: Arc<dyn Fs>,
    /// The last local directory the pane listed, where "Local" in the
    /// host list (`S`) brings a remote pane back to.
    pub last_local: Option<PathBuf>,
    /// Directories the pane showed, for `Ctrl-o` / `Ctrl-i` and `H`.
    pub history: DirHistory,
}

/// Read a directory's entries in the given order. Entries that cannot be
/// read are skipped so that a single bad entry does not hide the whole listing.
fn read_entries(
    fs: &dyn Fs,
    path: &Path,
    sort: Option<SortBy>,
    reverse: bool,
    dirs_first: bool,
) -> io::Result<Vec<Entry>> {
    let mut entries = fs.read_dir(path)?;
    sort_entries(&mut entries, sort, reverse, dirs_first);
    Ok(entries)
}

/// Git status of a listed entry (a symlink to a directory is looked up as
/// the link itself).
fn entry_status(git: Option<&GitStatus>, e: &Entry) -> Option<FileStatus> {
    git?.lookup(&e.file_name().to_string_lossy(), e.kind() == FileKind::Dir)
}

/// The names hidden when `[startup] hide` is not given (#214): what
/// Windows leaves next to a file put into WSL (its Mark of the Web).
pub const DEFAULT_HIDE: &[&str] = &["*:Zone.Identifier"];

/// The patterns of `[startup] hide` (each one a [`Pattern`]; one that
/// is not, which the config check reports, is left out).
pub fn hide_patterns<S: AsRef<str>>(sources: &[S]) -> Vec<Pattern> {
    sources
        .iter()
        .filter_map(|s| Pattern::parse(s.as_ref()))
        .collect()
}

/// What `.` hides. It goes round [`Hiding::Matches`] (the start) →
/// [`Hiding::Nothing`] → [`Hiding::All`] → [`Hiding::Matches`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hiding {
    /// Only the names of `[startup] hide`; dot files are listed.
    #[default]
    Matches,
    /// Nothing: dot files and the names of `[startup] hide` are listed.
    Nothing,
    /// Dot files and the names of `[startup] hide`.
    All,
}

impl Hiding {
    /// The next state of `.`. Without names to hide (`hide = []`) the
    /// first two are the same, so `.` only shows and hides dot files.
    pub fn next(self, has_patterns: bool) -> Hiding {
        match self {
            Hiding::Matches if has_patterns => Hiding::Nothing,
            Hiding::Matches | Hiding::Nothing => Hiding::All,
            Hiding::All => Hiding::Matches,
        }
    }
}

/// Whether the entry `e` is one of the names `patterns` hides. Inside an
/// archive a name shown changed ([`crate::archive_fs::safe_parts`]:
/// `!a：Zone.Identifier`) is matched as it is in the archive.
pub fn hidden_by(patterns: &[Pattern], e: &Entry, in_archive: bool, ignore_case: bool) -> bool {
    if patterns.is_empty() {
        return false;
    }
    let shown = e.file_name().to_string_lossy();
    let name = if in_archive {
        crate::archive_fs::name_in_archive(&shown)
    } else {
        std::borrow::Cow::Borrowed(&*shown)
    };
    patterns
        .iter()
        .any(|p| p.matches(&name, e.is_dir, ignore_case))
}

/// Which entries a pane lists. Every field is the filter actually in
/// effect (git filters are off outside a repository).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ListFilter {
    /// Only entries with git changes (`M`).
    pub changed_only: bool,
    /// Hide names starting with `.` (`.`).
    pub hide_hidden: bool,
    /// Hide the names of `[startup] hide` (`.`).
    pub hide_matches: bool,
    /// Hide entries ignored by git (`i`).
    pub hide_ignored: bool,
}

/// Whether an entry named `name` with git status `status` is listed.
pub fn is_visible(name: &str, status: Option<FileStatus>, filter: ListFilter) -> bool {
    if filter.hide_hidden && name.starts_with('.') {
        return false;
    }
    if filter.hide_ignored && status == Some(FileStatus::Ignored) {
        return false;
    }
    if filter.changed_only && !status.is_some_and(FileStatus::is_change) {
        return false;
    }
    true
}

/// Whether the display mask `mask` lists `e`: folders (and links to
/// them) always, other entries when the name matches.
pub fn mask_lists(mask: &Pattern, e: &Entry, ignore_case: bool) -> bool {
    e.is_dir || mask.matches(&e.file_name().to_string_lossy(), false, ignore_case)
}

/// Keep only the entries `filter`, the names to hide `hide` (with
/// [`ListFilter::hide_matches`]) and the display mask `mask` let through.
fn filter_entries(
    entries: Vec<Entry>,
    git: Option<&GitStatus>,
    filter: ListFilter,
    hide: HideNames,
    mask: Option<&Pattern>,
) -> Vec<Entry> {
    if filter == ListFilter::default() && mask.is_none() {
        return entries;
    }
    entries
        .into_iter()
        .filter(|e| {
            is_visible(
                &e.file_name().to_string_lossy(),
                entry_status(git, e),
                filter,
            ) && !(filter.hide_matches
                && hidden_by(hide.patterns, e, hide.in_archive, hide.ignore_case))
                && mask.is_none_or(|m| mask_lists(m, e, hide.ignore_case))
        })
        .collect()
}

/// How [`filter_entries`] matches names in the listed folder.
#[derive(Clone, Copy)]
struct HideNames<'a> {
    patterns: &'a [Pattern],
    in_archive: bool,
    ignore_case: bool,
}

/// The cursor of a pane is where a request of an AI put it, or where the
/// listing read again by itself afterwards (its git status come, the
/// watcher, the end of a task) left it: while the pane is the active one
/// and the preview is on, the entry under it is checked by the AI guard
/// whenever it is another one ([`App::guard_agent_cursor`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentCursor {
    /// The request, for the AI log.
    pub op: String,
    /// Not looked at since the request moved the pane.
    pub fresh: bool,
    /// The entry under the cursor when last looked at.
    pub seen: Option<PathBuf>,
}

impl AgentCursor {
    /// The request `op` moved the pane: to be looked at.
    pub fn fresh(op: &str) -> Self {
        AgentCursor {
            op: op.to_string(),
            fresh: true,
            seen: None,
        }
    }
}

/// Where the panes are (left, right): the folder and the entry under the
/// cursor.
pub type Cursors = [(Location, Option<PathBuf>); 2];

impl Pane {
    /// A pane listing the local directory `path`.
    pub fn new(path: PathBuf) -> io::Result<Self> {
        Self::with_fs(Arc::new(LocalFs), Location::Local(path))
    }

    /// A pane listing `location` through `fs`.
    pub fn with_fs(fs: Arc<dyn Fs>, location: Location) -> io::Result<Self> {
        let entries = read_entries(&*fs, location.path(), None, false, true)?;
        let git_load = GitLoad::default();
        // In tests, on the spot; else in the background, below.
        let git = location
            .local_path()
            .filter(|_| !git_load.threaded)
            .and_then(|dir| git_load.read_now(dir));
        let mut pane = Self {
            items: Vec::new(),
            selected: 0,
            marked: HashSet::new(),
            sort: None,
            reverse: false,
            dirs_first: true,
            git,
            git_load,
            git_expected: false,
            filters_waiting: None,
            git_refused: None,
            agent_cursor: None,
            git_filter: false,
            hiding: Hiding::default(),
            // `[startup] hide` (the default before the config is read).
            hide: crate::config::settings().hide_patterns(),
            hide_ignored: false,
            show_columns: true,
            mask: None,
            last_local: location.local_path().map(Path::to_path_buf),
            history: DirHistory::new(location.clone()),
            location,
            fs,
        };
        pane.items = pane.filtered(entries);
        if pane.git_load.threaded {
            pane.read_git();
        }
        Ok(pane)
    }

    /// Read the git status of the listed directory: in the background
    /// (kept as it is until it comes), or on the spot in tests. Outside
    /// the local filesystem there is none.
    fn read_git(&mut self) {
        let Some(dir) = self.location.local_path() else {
            self.git_load.forget();
            self.git = None;
            self.git_expected = false;
            self.settle_filters(false);
            return;
        };
        if self.git_load.threaded {
            let dir = dir.to_path_buf();
            self.git_load.request(&dir);
        } else {
            self.git = self.git_load.read_now(dir);
        }
    }

    /// Whether the git status of the listed directory is being read.
    pub fn git_loading(&self) -> bool {
        self.git_load.pending()
    }

    /// Whether the git status column is shown: inside a repository, and
    /// while the status of a folder entered from one is read.
    pub fn git_column(&self) -> bool {
        self.git.is_some() || (self.git_expected && self.git_loading())
    }

    /// Take the git status come in the background ([`GitLoad::poll`]).
    /// `Some(relisted)` when it came: `relisted` when the listing was
    /// filtered again (with `M` or `i`, the entries listed change), and
    /// `Err` if the directory could not be read again for that.
    pub fn poll_git(&mut self) -> Option<io::Result<bool>> {
        let came = self.git_load.poll()?;
        let before = self.list_filter();
        // Out of time in the same folder: unknown, not changed; the marks
        // it had stay.
        if came.status.is_some() || !came.out_of_time {
            self.git = came.status;
        }
        self.git_expected = false;
        self.settle_filters(came.out_of_time);
        let after = self.list_filter();
        // The filters using git list other entries now.
        if before == after && !after.changed_only && !after.hide_ignored {
            return Some(Ok(false));
        }
        Some(self.reload().map(|()| true))
    }

    /// `M` / `i` are about to be pressed: if the status is not known,
    /// they wait for it ([`Pane::filters_waiting`]).
    pub fn note_filter_toggle(&mut self) {
        if self.git.is_none() {
            self.filters_waiting
                .get_or_insert((self.git_filter, self.hide_ignored));
        }
    }

    /// The git status is known now: `M` / `i` waiting for it are put back
    /// if there is none (`out_of_time`: git took too long).
    fn settle_filters(&mut self, out_of_time: bool) {
        let Some((git_filter, hide_ignored)) = self.filters_waiting.take() else {
            return;
        };
        if self.git.is_some() {
            return;
        }
        if (git_filter, hide_ignored) != (self.git_filter, self.hide_ignored) {
            self.git_filter = git_filter;
            self.hide_ignored = hide_ignored;
            self.git_refused = Some(out_of_time);
        }
    }

    /// The entries of the listed folder the pane lists.
    fn filtered(&self, entries: Vec<Entry>) -> Vec<Entry> {
        let hide = HideNames {
            patterns: &self.hide,
            in_archive: self.location.archive().is_some(),
            ignore_case: self.ignores_case(),
        };
        filter_entries(
            entries,
            self.git.as_ref(),
            self.list_filter(),
            hide,
            self.mask.as_ref(),
        )
    }

    /// The listed directory, as a path on [`Pane::fs`].
    pub fn current_dir(&self) -> &Path {
        self.location.path()
    }

    /// The listed directory if it is on the local filesystem (git, the
    /// watcher, media previews, diff and the ADE integration need one).
    pub fn local_dir(&self) -> Option<&Path> {
        self.location.local_path()
    }

    /// Path of the entry under the cursor.
    pub fn selected_path(&self) -> Option<PathBuf> {
        self.items
            .get(self.selected)
            .map(|e| e.path().to_path_buf())
    }

    /// Re-read the directory. The cursor stays on the same file (or the
    /// same row if that file is gone) and marks on files that still exist.
    pub fn refresh(&mut self) -> io::Result<()> {
        self.read_git();
        self.reload()
    }

    /// Re-read the listing using the cached git status. The cursor stays on
    /// the same file (or row) and only marks on listed entries are kept, so
    /// entries hidden by the git filter are never acted on.
    fn reload(&mut self) -> io::Result<()> {
        let cursor = self.selected_path();
        let entries = read_entries(
            &*self.fs,
            self.current_dir(),
            self.sort,
            self.reverse,
            self.dirs_first,
        )?;
        self.items = self.filtered(entries);
        self.restore_cursor(cursor);
        let present: HashSet<&Path> = self.items.iter().map(crate::vfs::Entry::path).collect();
        self.marked.retain(|p| present.contains(p.as_path()));
        Ok(())
    }

    /// Git status of a listed entry (from the cached status).
    pub fn git_status_of(&self, e: &Entry) -> Option<FileStatus> {
        entry_status(self.git.as_ref(), e)
    }

    /// Whether the changed-only filter is currently in effect.
    pub fn git_filter_active(&self) -> bool {
        self.git_filter && self.git.is_some()
    }

    /// Whether ignored entries are currently hidden. Inside an ignored
    /// directory (e.g. after entering `target/`) nothing is hidden, since
    /// every entry there is ignored.
    pub fn ignore_filter_active(&self) -> bool {
        self.hide_ignored && self.git.as_ref().is_some_and(|g| !g.in_ignored_dir())
    }

    /// The filter in effect for the current directory.
    pub fn list_filter(&self) -> ListFilter {
        ListFilter {
            changed_only: self.git_filter_active(),
            hide_hidden: self.hiding == Hiding::All,
            hide_matches: self.hiding != Hiding::Nothing && !self.hide.is_empty(),
            hide_ignored: self.ignore_filter_active(),
        }
    }

    /// Flip one filter flag and re-list using the cached git status; the
    /// flag is restored if the directory cannot be read.
    fn toggle_flag(&mut self, flag: fn(&mut Pane) -> &mut bool) -> io::Result<()> {
        *flag(self) ^= true;
        let result = self.reload();
        if result.is_err() {
            *flag(self) ^= true;
        }
        result
    }

    /// Whether name patterns ignore case here: on the local filesystem as
    /// the OS does ([`crate::pattern::local_ignores_case`]); an ssh host is
    /// taken as case-sensitive, like the Linux it usually runs.
    pub fn ignores_case(&self) -> bool {
        self.local_dir().is_some() && crate::pattern::local_ignores_case()
    }

    /// Set the display mask (`None` lifts it) and re-list using the cached
    /// git status; the old mask is restored if the directory cannot be read.
    pub fn set_mask(&mut self, mask: Option<Pattern>) -> io::Result<()> {
        let old = std::mem::replace(&mut self.mask, mask);
        let result = self.reload();
        if result.is_err() {
            self.mask = old;
        }
        result
    }

    /// Toggle the changed-only filter using the cached git status.
    pub fn toggle_git_filter(&mut self) -> io::Result<()> {
        self.toggle_flag(|p| &mut p.git_filter)
    }

    /// `.`: go on to the next [`Hiding`] and re-list using the cached git
    /// status; the old one is kept if the directory cannot be read.
    pub fn toggle_hidden(&mut self) -> io::Result<()> {
        let old = self.hiding;
        self.hiding = old.next(!self.hide.is_empty());
        let result = self.reload();
        if result.is_err() {
            self.hiding = old;
        }
        result
    }

    /// Hide the names of `patterns` from now on (`[startup] hide`, read
    /// at startup and by `Ctrl-r`) and list the folder again.
    pub fn set_hide(&mut self, patterns: Vec<Pattern>) -> io::Result<()> {
        self.hide = patterns;
        self.reload()
    }

    /// Toggle hiding git-ignored entries using the cached git status.
    pub fn toggle_ignored(&mut self) -> io::Result<()> {
        self.toggle_flag(|p| &mut p.hide_ignored)
    }

    /// Re-order the listing with the current sort settings, keeping the
    /// cursor on the same file.
    pub fn resort(&mut self) {
        let cursor = self.selected_path();
        sort_entries(&mut self.items, self.sort, self.reverse, self.dirs_first);
        self.restore_cursor(cursor);
    }

    /// Put the cursor on `path`, or keep the row (clamped to the list) if
    /// it is not listed.
    fn restore_cursor(&mut self, path: Option<PathBuf>) {
        let found = path.and_then(|p| self.items.iter().position(|e| e.path() == p));
        self.selected = found
            .unwrap_or(self.selected)
            .min(self.items.len().saturating_sub(1));
    }

    /// Mark the entry at `index` (no-op if out of range).
    pub fn mark_index(&mut self, index: usize) {
        if let Some(e) = self.items.get(index) {
            self.marked.insert(e.path().to_path_buf());
        }
    }

    /// Move to `path` on the pane's filesystem. The pane is only updated if
    /// the directory can be read; on error the current directory and
    /// listing are left untouched.
    pub fn change_dir(&mut self, path: PathBuf) -> io::Result<()> {
        let location = self.location.with_path(path);
        // Out of an archive: back on the filesystem it is on.
        let fs = match (&self.location, &location) {
            (Location::Archive { .. }, Location::Archive { .. }) => Arc::clone(&self.fs),
            (Location::Archive { .. }, _) => self
                .fs
                .archive_base()
                .unwrap_or_else(|| Arc::clone(&self.fs)),
            _ => Arc::clone(&self.fs),
        };
        self.open(fs, location)
    }

    /// Move to the local directory `path` (a path from outside the pane:
    /// `kura msg`, the agent changes list, the worktree list). A pane on
    /// another filesystem switches back to the local one.
    pub fn change_dir_local(&mut self, path: PathBuf) -> io::Result<()> {
        if self.local_dir().is_some() {
            return self.change_dir(path);
        }
        self.open(Arc::new(LocalFs), Location::Local(path))
    }

    /// List `location` through `fs`, keeping the sort and filter settings.
    /// Nothing changes if the directory cannot be read.
    pub fn open(&mut self, fs: Arc<dyn Fs>, location: Location) -> io::Result<()> {
        let entries = fs.read_dir(location.path())?;
        self.show_read(fs, location, entries);
        Ok(())
    }

    /// Show `entries` read from `location` through `fs`, sorted and
    /// filtered with the pane's settings: the second half of
    /// [`Pane::open`], also for a folder read in the background
    /// ([`crate::dir_check`]). Its git status comes later
    /// ([`Pane::read_git`]); the marks of the folder shown before are
    /// not kept, and `M` / `i` waiting for a status go on waiting.
    pub fn show_read(&mut self, fs: Arc<dyn Fs>, location: Location, mut entries: Vec<Entry>) {
        let in_repo = self.git_column();
        sort_entries(&mut entries, self.sort, self.reverse, self.dirs_first);
        // What was asked for the folder shown before is not for this one.
        self.git_load.forget();
        // In tests, on the spot; else in the background, below.
        self.git = location
            .local_path()
            .filter(|_| !self.git_load.threaded)
            .and_then(|dir| self.git_load.read_now(dir));
        self.git_expected = false;
        if let Some(dir) = location.local_path() {
            self.last_local = Some(dir.to_path_buf());
        }
        if !Arc::ptr_eq(&self.fs, &fs) {
            self.fs.release_readers();
        }
        self.fs = fs;
        self.history.record(&location);
        self.location = location;
        self.items = self.filtered(entries);
        self.selected = 0;
        self.marked.clear();
        if self.git_load.threaded {
            self.git_expected = in_repo;
            self.read_git();
        } else {
            self.settle_filters(false);
        }
    }

    /// Move to the parent directory and put the cursor on the directory we
    /// came from. Does nothing at the filesystem root.
    pub fn go_parent(&mut self) -> io::Result<()> {
        let Some(parent) = self.current_dir().parent().map(Path::to_path_buf) else {
            return Ok(());
        };
        let came_from = self
            .current_dir()
            .file_name()
            .map(std::ffi::OsStr::to_os_string);
        self.change_dir(parent)?;
        if let Some(name) = came_from {
            if let Some(pos) = self.items.iter().position(|e| e.file_name() == name) {
                self.selected = pos;
            }
        }
        Ok(())
    }

    /// Number of marked entries.
    pub fn marked_count(&self) -> usize {
        self.marked.len()
    }
}

/// Format a filesystem error for the status line: the reason comes first and
/// only the last path component is shown, so the reason is not cut off at the
/// right edge by a long path. e.g. `Permission denied: a_locked`.
pub fn fs_error_message(err: &io::Error, path: &Path) -> String {
    let mut reason = err.to_string();
    if let Some(text) =
        crate::sftp::localized(&reason).or_else(|| crate::archive_fs::localized(&reason))
    {
        reason = text.to_string();
    }
    // Drop the trailing " (os error N)" that std appends to OS errors.
    if let Some(idx) = reason.rfind(" (os error ") {
        if reason.ends_with(')') {
            reason.truncate(idx);
        }
    }
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    format!("{reason}: {name}")
}

/// Whether `mode` is the text viewer (not a diff), or a view over it that
/// goes back to it (`?`, the quit question, the send target).
fn returns_to_viewer(mode: &Mode) -> bool {
    match mode {
        Mode::Viewer { diff, .. } => !diff,
        Mode::Help { back, .. }
        | Mode::ConfirmQuit { back, .. }
        | Mode::SendTarget { back, .. } => returns_to_viewer(back),
        _ => false,
    }
}

/// For each listed entry, whether it is an image, a video or a document
/// that can be previewed (folders are not; see [`media::is_previewable`]).
/// Files on an ssh host are fetched for it (see [`crate::preview`]).
pub fn media_flags(pane: &Pane) -> Vec<bool> {
    pane.items
        .iter()
        .map(|e| !e.is_dir && media::is_previewable(e.path()))
        .collect()
}

/// Where `pane`'s files are, for the media preview.
pub fn media_origin(pane: &Pane) -> Origin {
    // Inside an archive the files are read out of it, like from a host;
    // the archive (and its host) keys what was fetched.
    if let Some(outer) = pane.location.archive() {
        return Origin::Remote {
            host: format!("archive:{}", outer.display(&[])),
            fs: Arc::clone(&pane.fs),
        };
    }
    match (pane.local_dir(), pane.location.host()) {
        (None, Some(host)) => Origin::Remote {
            host: host.to_string(),
            fs: Arc::clone(&pane.fs),
        },
        _ => Origin::Local,
    }
}

/// `entry` for the media preview, with its listed time and size.
pub fn listed(entry: &Entry) -> Listed {
    Listed {
        path: entry.path().to_path_buf(),
        modified: entry.modified(),
        len: entry.len(),
    }
}

/// `pane`'s entries at `indices` worth prefetching (see
/// [`media::prefetchable`]).
pub fn prefetch_paths(pane: &Pane, indices: Vec<usize>) -> Vec<Listed> {
    indices
        .into_iter()
        .map(|i| listed(&pane.items[i]))
        .filter(|f| media::prefetchable(&f.path))
        .collect()
}

/// Status line text for a feature that needs a local directory (git,
/// diff, the editor, the ADE integration) used on another location.
pub const LOCAL_ONLY: Tr = Tr::new(
    "Only available for local directories",
    "ローカルのフォルダでのみ使える",
);

/// Largest file the text viewer (`Enter`) opens from an ssh host.
pub const REMOTE_VIEW_MAX: u64 = 8 * 1024 * 1024;

/// Whether the watcher's changed `paths` touch the directory `pane` lists
/// (only local panes are watched).
fn affects_pane(paths: &[PathBuf], pane: &Pane) -> bool {
    pane.local_dir()
        .is_some_and(|d| watch::affects_dir(paths, &watch::dir_keys(d)))
}

/// While a task writes in a folder a pane shows, the watcher reports a
/// change every moment: that pane is re-read at most once a
/// [`TaskReloads::EVERY`], without asking git (the task re-reads both
/// panes, git included, when it ends). Index 0 is the left pane.
#[derive(Default)]
pub struct TaskReloads {
    last: [Option<std::time::Instant>; 2],
    pending: [bool; 2],
}

impl TaskReloads {
    pub const EVERY: std::time::Duration = std::time::Duration::from_secs(1);
}

/// What runs behind the event loop, and what it brought back: each of
/// these starts work on a thread of its own (or a process), and the loop
/// asks it every turn whether something came (`run_app` in
/// [`crate::input`]). What is kept of the answers (folder totals, tables
/// of contents, free space, folders that are there) lives with the work
/// that brought it.
pub struct Background {
    /// Copies to the clipboard as files (`C`, see [`crate::clip_files`]).
    pub clip_files: crate::clip_files::ClipFiles,
    /// Copies and moves running in the background, and those waiting
    /// ([`crate::task`]).
    pub tasks: crate::task::Tasks,
    /// Folder totals (`I`) and the walk adding one up ([`crate::dir_size`]).
    pub sizes: crate::dir_size::Sizes,
    /// The archive being read to enter it, and the tables of contents
    /// kept ([`crate::archive_fs`]).
    pub archives: crate::archive_fs::Archives,
    /// The free space of the panes' disks ([`crate::free_space`]).
    pub free_space: crate::free_space::FreeSpace,
    /// Whether the folders of the lists (`H`, `B`, `z`) and of `Ctrl-o` /
    /// `Ctrl-i` are there, asked in the background ([`crate::dir_check`]).
    pub dir_checks: crate::dir_check::DirChecks,
    /// A local folder from those being read in the background to show it.
    pub dir_open: crate::dir_check::DirOpen,
    /// Watcher reloads of the panes a task writes in ([`TaskReloads`]):
    /// what the loop puts off while [`Background::tasks`] is busy.
    pub task_reloads: TaskReloads,
    /// Commands running in the background ([`crate::external`]).
    pub external_jobs: crate::external::Jobs,
}

/// What [`App::apply`] asks the event loop to do once it gets control back:
/// the loop owns the terminal, which an editor, a player, a command or `ssh`
/// needs meanwhile. The loop takes each (`run_command` in [`crate::input`]);
/// `dir` and `history` say where `connect` goes, and are taken once the
/// host is connected.
#[derive(Default)]
pub struct Pending {
    /// File to open in `$EDITOR` once the event loop gets control back
    /// (set by `e`; the loop owns the terminal, so it runs the editor).
    pub edit: Option<PathBuf>,
    /// Video to play once the event loop gets control back (set by `w`,
    /// see [`crate::video`]; the loop owns the terminal).
    pub play: Option<crate::video::Play>,
    /// Names to edit in `$EDITOR` once the event loop gets control back
    /// (set by `E`, see [`crate::bulk_rename`]).
    pub bulk_rename: Option<crate::bulk_rename::Request>,
    /// Host to connect the active pane to once the event loop gets control
    /// back (the loop owns the terminal, which `ssh` needs meanwhile).
    pub connect: Option<String>,
    /// Directory to list on [`Pending::connect`] instead of the home:
    /// a folder history entry on a host that was not connected.
    pub dir: Option<PathBuf>,
    /// History entry that [`Pending::dir`] is, made the current one
    /// once it is listed.
    pub history: Option<usize>,
    /// Command to run in the terminal once the event loop gets control
    /// back (the loop owns the terminal, like [`Pending::edit`]).
    pub run: Option<crate::external::Prepared>,
    /// The user said yes to [`App::ask`]: the event loop opens the editor
    /// (it owns the terminal, like [`Pending::edit`]).
    pub ask_edit: bool,
}

/// The two places kura shows a file's text, the pane preview (`P`) and the
/// viewer (`Enter`): what is shown, the background reads that bring it
/// ([`crate::text_load`]), and what the mouse chose in it
/// ([`crate::text_select`]). The viewer's text itself is in
/// [`Mode::Viewer`].
pub struct TextViews {
    /// Text preview of the entry under the cursor in the opposite pane
    /// (`P`); `None` while it is off.
    pub preview: Option<PanePreview>,
    /// Reads (and highlights) the files of the pane preview off the event
    /// loop; the entry is still looked up on it ([`crate::text_load`]).
    pub loads: crate::text_load::TextLoader,
    /// Reads (and highlights) the file of the text viewer (`Enter`) off
    /// the event loop; the entry is still looked up on it.
    pub viewer_load: crate::text_load::TextLoader,
    /// What [`TextViews::viewer_load`] brought while a view over the viewer
    /// (`?`) was open; shown when back in the viewer.
    pub viewer_ready: Option<crate::text_load::Loaded>,
    /// Width × height of the text viewer's text area at the last draw, so
    /// that scrolling can stop at the last wrapped row (`G`, `j`). `None`
    /// before the viewer was first drawn.
    pub viewer_size: Option<(u16, u16)>,
    /// Text chosen with the mouse in the text preview or viewer
    /// ([`crate::text_select`]).
    pub selection: Option<crate::text_select::Selection>,
}

impl TextViews {
    /// Whether a text is being read (the event loop then polls often).
    pub fn loading(&self) -> bool {
        self.loads.busy() || self.viewer_load.busy()
    }
}

/// How the screen is laid out: what the user chose (the share of the
/// panes, the preview over the whole screen), and where the last draw
/// put things, for the keys and the mouse that come after it.
pub struct ScreenLayout {
    /// Share of the width the left pane takes, in thousandths (`{`, `}`,
    /// `_`, dragging the border); kept while kura runs.
    pub pane_ratio: u16,
    /// The `Enter` preview covers the whole screen (`f`); kept for the
    /// next preview ([`crate::fullscreen`]).
    pub preview_fullscreen: bool,
    /// What [`ScreenLayout::preview_fullscreen`] was before `show` turned
    /// it on, given back when that preview closes.
    pub fullscreen_after_preview: Option<bool>,
    /// kura's pane zoom in herdr for the full-screen preview.
    pub pane_zoom: crate::fullscreen::PaneZoom,
    /// Clear the screen before the next draw (an image drawn at another
    /// size must not stay behind).
    pub clear_screen: bool,
    /// Where the last draw put the panes and lists, for the mouse
    /// ([`crate::mouse`]).
    pub screen: crate::mouse::ScreenMap,
    /// Rows of entries a file list shows at the last draw, for `PageDown`
    /// / `PageUp` there. `None` before the file list was first drawn.
    pub list_height: Option<u16>,
}

/// What kura keeps to work with coding agents: the agent terminal it runs
/// in and what `Y` sends there, the agents' own channels to kura (`kura
/// msg`, `kura mcp`, Claude Code's `/ide`), and what a request left to be
/// done or fetched later. Whether a request may touch a file is not here
/// but in [`AiGuard`].
pub struct AgentLinks {
    /// The agent terminal kura runs in (`Y` sends `@path` to its agents).
    pub ade: crate::ade::Ade,
    /// Log of the files the coding agent changed (`A`); `None` if no
    /// location could be worked out.
    pub changes_log: Option<PathBuf>,
    /// What `kura msg list` is told about this kura; its start folder is
    /// set when the AI guard allows it ([`App::publish_dir`]).
    pub ipc_info: Option<std::sync::Arc<crate::ipc::Info>>,
    /// Agents that finished their work, in herdr / Herdr.app
    /// ([`crate::agent_events`]); `None` elsewhere and in tests.
    pub events: Option<crate::agent_events::Watch>,
    /// `Y`'s background jobs in an ADE such as tmux ([`crate::ade::Sends`]).
    pub ade_sends: crate::ade::Sends,
    /// The agents of the worktree list (`W`), asked for in the background
    /// ([`crate::worktrees::AgentsLoad`]).
    pub worktree_agents: crate::worktrees::AgentsLoad,
    /// The red pen's requests saved since an AI last asked for them
    /// (`kura mcp` `get_annotations`), oldest first.
    pub annotations_sent: Vec<crate::agent_msg::SentAnnotation>,
    /// The page (0-based) of the shown document to turn to once its pages
    /// are known (`kura mcp` `show`).
    pub wanted_page: Option<(PathBuf, usize)>,
    /// Claude Code's IDE connection (`[agent] claude_ide`, see
    /// [`crate::claude_ide`]); started by `main` only, never in tests
    /// unless they start one.
    pub claude_ide: Option<crate::claude_ide::Ide>,
}

/// The AI guard: what requests from an AI may touch, and the record of
/// what they asked for. Every way to an agent asks
/// [`AiGuard::policy`] first; a request is then written to
/// [`AiGuard::log`], and a refusal remembered for the answer.
pub struct AiGuard {
    /// What requests from an AI may touch ([`crate::guard`]). Only the
    /// start folder until `main` builds it from the config file and
    /// Claude Code's settings (never in tests).
    pub policy: crate::guard::Policy,
    /// Log of the requests from an AI (`ai-actions.log`); `None` if no
    /// location could be worked out (and in tests, which set their own).
    pub log: Option<PathBuf>,
    /// Why the AI guard last refused a request (a word of
    /// [`crate::guard::Refusal::reason`]), for the answer to `kura msg`.
    pub last_refusal: Option<&'static str>,
    /// The request of an AI being carried out, by its name in the AI log:
    /// what it starts in the background is its own, not the user's
    /// ([`crate::archive_fs`]).
    pub agent_op: Option<String>,
    /// A request of an AI (or what it left to do) moved a pane during the
    /// user's key being handled: the move is not the user's
    /// ([`App::user_moved`]).
    pub agent_moved: bool,
}

/// Entries copied with `y`, and the filesystem they are on (a paste on
/// another one copies across, e.g. from an ssh host to the local disk).
pub struct Clipboard {
    pub paths: Vec<PathBuf>,
    pub location: Location,
    pub fs: Arc<dyn Fs>,
}

impl Default for Clipboard {
    fn default() -> Self {
        Clipboard {
            paths: Vec::new(),
            location: Location::Local(PathBuf::from("/")),
            fs: Arc::new(LocalFs),
        }
    }
}

/// An open SFTP session, shared by the panes (and the clipboard) on its
/// host; it ends when none of them uses it any more.
pub struct Connection {
    pub host: String,
    pub fs: std::sync::Weak<dyn Fs>,
    /// Where the session started (the remote home).
    pub home: PathBuf,
}

/// Where `~/.ssh/config` is read for the host list (`S`).
#[derive(Clone, Debug)]
pub struct SshConfig {
    pub config: PathBuf,
    pub home: PathBuf,
}

impl SshConfig {
    /// `$HOME/.ssh/config`, if there is a home.
    pub fn from_env() -> Option<Self> {
        let home = PathBuf::from(std::env::var_os("HOME")?);
        Some(SshConfig {
            config: crate::ssh_config::user_config(&home),
            home,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MessageLevel {
    Info,
    Error,
}

/// A message shown in the status line until the next key press.
pub struct Message {
    pub level: MessageLevel,
    /// As shown, in the language of the screen.
    pub text: String,
    /// In English, for `kura msg` replies.
    pub en: String,
}

impl Message {
    fn new(level: MessageLevel, text: crate::i18n::Text) -> Message {
        Message {
            level,
            // Names, paths and sftp servers' reasons go into messages:
            // made harmless for the screen ([`crate::archive::shown`]),
            // kept as they are for `kura msg`.
            text: crate::archive::shown(text.get()),
            en: text.en,
        }
    }
}

pub struct App {
    pub left: Pane,
    pub right: Pane,
    pub active: PaneType,
    pub mode: Mode,
    pub clipboard: Clipboard,
    /// Image / video preview (Mode::Preview) and its background loader.
    pub preview: Previewer,
    /// What the red pen draws on the preview (`Mode::Annotate`).
    pub annotation: Option<Box<crate::annotate::Session>>,
    /// Detected graphics protocol / font size (for the preview footer).
    pub graphics_info: String,
    /// The terminal gave no cell size at startup: try again on a resize
    /// (see [`crate::graphics::Retry`]).
    pub graphics_retry: Option<crate::graphics::Retry>,
    /// Message shown in the status line (errors, result counts).
    pub message: Option<Message>,
    /// Working directory kura was started in (the agent's project root);
    /// `@path` copies are made relative to it.
    pub launch_dir: PathBuf,
    /// Query of the last search, repeated by `n` / `N`.
    pub last_search: Option<String>,
    /// What the event loop is asked to do once it gets control back
    /// ([`Pending`]).
    pub pending: Pending,
    /// `PATH` the video player is looked up in (the environment's; tests
    /// set their own).
    pub video_path_var: Option<std::ffi::OsString>,
    /// Opens a file with the default application (`o`, and `e` on Office
    /// documents / PDF). [`crate::media::open_external`]; tests swap it so
    /// that no application is launched.
    pub open_external: fn(&Path) -> io::Result<()>,
    /// When kura started; files changed after it are highlighted.
    pub session_start: SystemTime,
    /// The text of the pane preview (`P`) and of the viewer (`Enter`)
    /// ([`TextViews`]).
    pub text: TextViews,
    /// How the screen is laid out, and where the last draw put things
    /// ([`ScreenLayout`]).
    pub layout: ScreenLayout,
    /// What kura keeps to work with coding agents ([`AgentLinks`]).
    pub agent: AgentLinks,
    /// Home directory, for showing paths in titles as `~/...`; see
    /// [`crate::home::home_dirs`].
    pub homes: Vec<PathBuf>,
    /// File of the bookmarked folders (`b`, `B`); `None` if no location
    /// could be worked out (and always in tests, which set their own).
    pub bookmarks_file: Option<PathBuf>,
    /// Reads and writes the folder history file ([`crate::history_file`]);
    /// off in tests and with `[general] history_persist = false`.
    pub history_store: crate::history_file::HistoryStore,
    /// Open SFTP sessions, reused when another pane opens the same host.
    pub connections: Vec<Connection>,
    /// The `~/.ssh/config` the host list (`S`) reads.
    pub ssh_config: Option<SshConfig>,
    /// The progress tasks report to when they run on the spot (tests,
    /// [`crate::task::Tasks::threaded`] off); a task on its thread reports
    /// to the status line instead.
    pub progress: Box<dyn crate::progress::Progress>,
    /// What runs behind the event loop, and what it brought back
    /// ([`Background`]).
    pub background: Background,
    /// Keys changed by the config file, shown by the key help (`?`); the
    /// key translation has its own copy. Empty (the defaults) in tests.
    pub keymap: crate::keymap::Keymap,
    /// What an AI may touch, and the record of what it asked for
    /// ([`AiGuard`]).
    pub guard: AiGuard,
    /// External commands of the config file (`[[commands]]`); none in
    /// tests unless they set their own.
    pub externals: Vec<crate::external::External>,
    /// The config file, read again by `Ctrl-r` ([`crate::reload`]); no
    /// file in tests unless they set one.
    pub config_file: crate::config::InUse,
    /// What kura did to files, for `u` ([`crate::undo`]).
    pub undo: crate::undo::UndoLog,
    /// The log of what the user did, for AI ([`crate::human_log`]); off
    /// until `main` starts it (and in tests, which set their own).
    pub journal: crate::human_log::Journal,
    /// The OS trash (replaced in tests).
    pub bin: std::sync::Arc<dyn crate::undo::Bin>,
    /// The plan from an AI waiting for the user, or being carried out
    /// ([`crate::plan`]).
    pub plan: Option<Box<crate::plan::Review>>,
    /// What the agent changes and a plan review show from the disk, read
    /// once instead of on every frame.
    pub draw_cache: crate::draw_cache::DrawCache,
    /// zoxide and its list (`z`), see [`crate::zoxide`].
    pub zoxide: crate::zoxide::Zoxide,
    /// The search for files by name and its list (`f`), see
    /// [`crate::find`].
    pub find: crate::find::Find,
    /// Romaji search of Japanese names, see [`crate::migemo`].
    pub migemo: crate::migemo::Migemo,
    /// The pane an entry dragged with the mouse would be dropped on, shown
    /// with a highlighted border ([`crate::command::Command::DragHover`]).
    pub drag_hover: Option<PaneType>,
    /// The file an AI asks the user to fill in ([`crate::ask_edit`]).
    pub ask: Option<Box<crate::ask_edit::Ask>>,
}

impl App {
    /// Start with both panes in `dir`.
    #[cfg(test)]
    pub fn with_dir(picker: Picker, dir: PathBuf) -> io::Result<Self> {
        Self::with_panes(picker, dir.clone(), dir.clone(), dir)
    }

    /// Start with the left / right panes in the given directories.
    /// `launch_dir` is the base for `@path` copies.
    pub fn with_panes(
        picker: Picker,
        left: PathBuf,
        right: PathBuf,
        launch_dir: PathBuf,
    ) -> io::Result<Self> {
        Ok(Self {
            left: Pane::new(left)?,
            right: Pane::new(right)?,
            active: PaneType::Left,
            mode: Mode::Filer,
            clipboard: Clipboard::default(),
            preview: Previewer::new(picker),
            annotation: None,
            graphics_info: String::new(),
            graphics_retry: None,
            message: None,
            launch_dir: launch_dir.clone(),
            last_search: None,
            pending: Pending::default(),
            video_path_var: std::env::var_os("PATH"),
            open_external: crate::media::open_external,
            session_start: SystemTime::now(),
            text: TextViews {
                preview: None,
                loads: crate::text_load::TextLoader::new(),
                viewer_load: crate::text_load::TextLoader::new(),
                viewer_ready: None,
                viewer_size: None,
                selection: None,
            },
            layout: ScreenLayout {
                pane_ratio: crate::mouse::EQUAL_RATIO,
                preview_fullscreen: false,
                fullscreen_after_preview: None,
                pane_zoom: crate::fullscreen::PaneZoom::default(),
                clear_screen: false,
                screen: crate::mouse::ScreenMap::default(),
                list_height: None,
            },
            agent: AgentLinks {
                ade: crate::ade::Ade::None,
                changes_log: crate::agent_changes::log_path_from_env(),
                ipc_info: None,
                events: None,
                ade_sends: crate::ade::Sends::default(),
                worktree_agents: crate::worktrees::AgentsLoad::default(),
                annotations_sent: Vec::new(),
                wanted_page: None,
                claude_ide: None,
            },
            homes: crate::home::home_dirs_from_env(),
            bookmarks_file: if cfg!(test) {
                None
            } else {
                crate::bookmarks::bookmarks_path_from_env()
            },
            history_store: crate::history_file::HistoryStore::off(),
            connections: Vec::new(),
            ssh_config: SshConfig::from_env(),
            progress: Box::new(crate::progress::Silent),
            background: Background {
                clip_files: crate::clip_files::ClipFiles::default(),
                tasks: crate::task::Tasks::default(),
                sizes: crate::dir_size::Sizes::default(),
                archives: crate::archive_fs::Archives::default(),
                free_space: crate::free_space::FreeSpace::default(),
                dir_checks: crate::dir_check::DirChecks::default(),
                dir_open: crate::dir_check::DirOpen::default(),
                task_reloads: TaskReloads::default(),
                external_jobs: crate::external::Jobs::default(),
            },
            keymap: crate::keymap::Keymap::default(),
            guard: AiGuard {
                policy: crate::guard::Policy::only(&launch_dir),
                log: if cfg!(test) {
                    None
                } else {
                    crate::guard::log_path_from_env()
                },
                last_refusal: None,
                agent_op: None,
                agent_moved: false,
            },
            externals: Vec::new(),
            config_file: crate::config::InUse::default(),
            undo: crate::undo::UndoLog::default(),
            journal: crate::human_log::Journal::off(),
            bin: crate::undo::default_bin(),
            plan: None,
            draw_cache: crate::draw_cache::DrawCache::default(),
            zoxide: crate::zoxide::Zoxide::default(),
            find: crate::find::Find::default(),
            migemo: crate::migemo::Migemo::default(),
            drag_hover: None,
            ask: None,
        })
    }

    /// The terminal was resized: if the cell size was unknown at startup and
    /// the window size now has pixels, switch to the real image protocol.
    pub fn on_resize(&mut self) {
        if self.graphics_retry.is_some() {
            self.on_cell_size(crate::graphics::cell_size_from_winsize());
        }
    }

    /// The cell size the window size now tells (`None`: still unknown):
    /// replace the stand-in picker (half blocks, or Kitty with
    /// [`crate::graphics::GUESSED_CELL`]) with the real one.
    fn on_cell_size(&mut self, cell: Option<(u16, u16)>) {
        let upgraded = self
            .graphics_retry
            .as_ref()
            .zip(cell)
            .map(|(retry, cell)| retry.with_cell_size(cell));
        if let Some((picker, info)) = upgraded {
            self.set_picker(picker, info);
        }
    }

    /// Make preview images with `picker` from now on, described by `info`.
    pub fn set_picker(&mut self, picker: Picker, info: String) {
        self.preview.set_picker(picker);
        self.graphics_info = info;
        self.graphics_retry = None;
    }

    /// Show an informational message in the status line.
    pub fn notify_info(&mut self, text: impl Into<crate::i18n::Text>) {
        self.message = Some(Message::new(MessageLevel::Info, text.into()));
    }

    /// Show an error message in the status line.
    pub fn notify_error(&mut self, text: impl Into<crate::i18n::Text>) {
        self.message = Some(Message::new(MessageLevel::Error, text.into()));
    }

    pub fn current_pane(&self) -> &Pane {
        match self.active {
            PaneType::Left => &self.left,
            PaneType::Right => &self.right,
        }
    }

    pub fn current_pane_mut(&mut self) -> &mut Pane {
        match self.active {
            PaneType::Left => &mut self.left,
            PaneType::Right => &mut self.right,
        }
    }

    pub fn switch_pane(&mut self) {
        self.active = match self.active {
            PaneType::Left => PaneType::Right,
            PaneType::Right => PaneType::Left,
        };
    }

    /// `<` (`send` = false): open the opposite pane's directory in the
    /// active pane; `>` (`send` = true): open the active pane's directory
    /// in the opposite pane. A directory on an ssh host is listed on the
    /// same session. The pane that moves puts its cursor on the entry
    /// under the other pane's cursor (the first entry if it is not
    /// listed). The focus stays.
    pub fn sync_panes(&mut self, send: bool) {
        // The preview hides the opposite pane (like `D` and `c` / `m`).
        if self.text.preview.is_some() {
            self.notify_info(Tr::new("Close the preview first", "先にプレビューを閉じる"));
            return;
        }
        let (current, other) = match self.active {
            PaneType::Left => (&mut self.left, &mut self.right),
            PaneType::Right => (&mut self.right, &mut self.left),
        };
        let (from, to) = if send {
            (current, other)
        } else {
            (other, current)
        };
        if from.location == to.location {
            self.notify_info(Tr::new(
                "Already in the same directory",
                "すでに同じフォルダ",
            ));
            return;
        }
        let location = from.location.clone();
        let cursor = from.selected_path();
        match to.open(Arc::clone(&from.fs), location) {
            Ok(()) => {
                let found = cursor.and_then(|p| to.items.iter().position(|e| e.path() == p));
                to.selected = found.unwrap_or(0);
            }
            Err(e) => {
                let text = fs_error_message(&e, from.location.path());
                self.notify_error(text);
            }
        }
    }

    pub fn on_up(&mut self) {
        let pane = self.current_pane_mut();
        if pane.selected > 0 {
            pane.selected -= 1;
        }
    }

    pub fn on_down(&mut self) {
        let pane = self.current_pane_mut();
        if pane.selected + 1 < pane.items.len() {
            pane.selected += 1;
        }
    }

    pub fn on_left(&mut self) {
        let pane = self.current_pane_mut();
        if let Err(e) = pane.go_parent() {
            let target = pane
                .current_dir()
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default();
            self.notify_error(fs_error_message(&e, &target));
        }
    }

    /// Toggle the changed-only filter of the active pane (`M`).
    pub fn toggle_git_filter(&mut self) {
        let pane = self.current_pane_mut();
        // While the status is read, the filter is set and works once it
        // comes.
        if pane.git.is_none() && !pane.git_loading() {
            self.notify_info(Tr::new("Not a git repository", "git のリポジトリではない"));
            return;
        }
        pane.note_filter_toggle();
        if let Err(e) = pane.toggle_git_filter() {
            let dir = pane.current_dir().to_path_buf();
            self.notify_error(fs_error_message(&e, &dir));
            return;
        }
        let text = if pane.git_filter {
            Tr::new("Showing changed files only", "変更のあるファイルだけ表示")
        } else {
            Tr::new("Showing all files", "すべてのファイルを表示")
        };
        self.notify_info(text);
    }

    /// Toggle listing hidden (dot) entries in the active pane (`.`).
    pub fn toggle_hidden(&mut self) {
        let pane = self.current_pane_mut();
        if let Err(e) = pane.toggle_hidden() {
            let dir = pane.current_dir().to_path_buf();
            self.notify_error(fs_error_message(&e, &dir));
            return;
        }
        let text = match (pane.hiding, pane.hide.is_empty()) {
            (Hiding::Matches, false) => Tr::new(
                "Showing hidden files, hiding the names of [startup] hide",
                "隠しファイルを表示 (設定で隠す名前は隠す)",
            ),
            (Hiding::Matches | Hiding::Nothing, true) => {
                Tr::new("Showing hidden files", "隠しファイルを表示")
            }
            (Hiding::Nothing, false) => Tr::new(
                "Showing everything, also the names of [startup] hide",
                "すべて表示 (設定で隠す名前も)",
            ),
            (Hiding::All, false) => Tr::new(
                "Hiding hidden files and the names of [startup] hide",
                "隠しファイルと設定で隠す名前を隠す",
            ),
            (Hiding::All, true) => Tr::new("Hiding hidden files", "隠しファイルを隠す"),
        };
        self.notify_info(text);
    }

    /// Toggle the size and modified-time columns in the active pane (`L`).
    pub fn toggle_columns(&mut self) {
        let pane = self.current_pane_mut();
        pane.show_columns = !pane.show_columns;
        let text = if pane.show_columns {
            Tr::new("Showing size and date", "サイズと日時を表示")
        } else {
            Tr::new("Hiding size and date", "サイズと日時を隠す")
        };
        self.notify_info(text);
    }

    /// Toggle hiding git-ignored entries in the active pane (`i`).
    pub fn toggle_ignored(&mut self) {
        let pane = self.current_pane_mut();
        if pane.git.is_none() && !pane.git_loading() {
            self.notify_info(Tr::new("Not a git repository", "git のリポジトリではない"));
            return;
        }
        pane.note_filter_toggle();
        if let Err(e) = pane.toggle_ignored() {
            let dir = pane.current_dir().to_path_buf();
            self.notify_error(fs_error_message(&e, &dir));
            return;
        }
        let text = if pane.hide_ignored && pane.git.is_some() && !pane.ignore_filter_active() {
            // Everything here is ignored, so the filter hides nothing.
            Tr::new(
                "Already inside an ignored directory",
                "すでに無視されるフォルダの中",
            )
        } else if pane.hide_ignored {
            Tr::new("Hiding git-ignored files", "git に無視されるファイルを隠す")
        } else {
            Tr::new(
                "Showing git-ignored files",
                "git に無視されるファイルを表示",
            )
        };
        self.notify_info(text);
    }

    /// Directories the watcher should follow (both panes, once if equal).
    /// A shown directory that was removed is dropped, so the watcher does
    /// not keep reporting it (it is watched again once it exists). While
    /// the agent changes are listed (`A`), the log's directory is watched too.
    pub fn watch_targets(&self) -> Vec<PathBuf> {
        let mut targets = match (self.left.local_dir(), self.right.local_dir()) {
            (Some(l), Some(r)) => watch::watch_targets(l, r),
            (Some(d), None) | (None, Some(d)) => vec![d.to_path_buf()],
            (None, None) => Vec::new(),
        };
        targets.retain(|d| d.is_dir());
        if let Some(dir) = self.agent_log_watch_dir() {
            if !targets.contains(&dir) {
                targets.push(dir);
            }
        }
        targets
    }

    /// React to a change reported by the directory watcher: re-read the
    /// panes showing an affected directory (cursor, marks and the Visual
    /// range stay on the same files; the git status is re-read too).
    pub fn handle_fs_event(&mut self, event: &FsEvent) {
        let (left, right) = match event {
            FsEvent::Changed(paths) => (
                affects_pane(paths, &self.left),
                affects_pane(paths, &self.right),
            ),
            FsEvent::Rescan => (
                self.left.local_dir().is_some(),
                self.right.local_dir().is_some(),
            ),
            FsEvent::Error(e) => {
                self.notify_error(tt!("Watch error: {e}", "監視のエラー: {e}"));
                return;
            }
        };
        // Whatever changed may be shown outside the panes too.
        self.draw_cache.clear();
        match event {
            FsEvent::Changed(paths) => {
                for p in paths {
                    let place = Location::Local(p.clone());
                    // The watched folder itself: something in it changed,
                    // not (necessarily) the folders in it.
                    if [&self.left, &self.right]
                        .iter()
                        .any(|pane| pane.location == place)
                    {
                        self.background.sizes.touched(&place);
                    } else {
                        self.background.sizes.invalidate(&place);
                    }
                }
            }
            _ => self.background.sizes.clear(),
        }
        let log = match event {
            FsEvent::Changed(paths) => self.agent.touches_changes_log(paths),
            _ => true,
        };
        if log {
            self.reload_agent_changes();
        }
        let now = std::time::Instant::now();
        let left = left && !self.reload_under_task(0, now);
        let right = right && !self.reload_under_task(1, now);
        self.refresh_panes(left, right);
    }

    /// The watcher reported a change in pane `i` (0: left): if a task
    /// writes there, re-read it without git, or later if it was re-read
    /// less than [`TaskReloads::EVERY`] ago. Whether it was handled so.
    fn reload_under_task(&mut self, i: usize, now: std::time::Instant) -> bool {
        let pane = if i == 0 { &self.left } else { &self.right };
        if !self.background.tasks.busy(&pane.location, false) {
            return false;
        }
        let r = &mut self.background.task_reloads;
        if r.last[i].is_some_and(|t| now.duration_since(t) < TaskReloads::EVERY) {
            r.pending[i] = true;
            return true;
        }
        r.last[i] = Some(now);
        r.pending[i] = false;
        let pane = if i == 0 {
            &mut self.left
        } else {
            &mut self.right
        };
        let reloaded = pane.reload();
        self.background.sizes.listed(&pane.location, &pane.items);
        if let Err(e) = reloaded {
            let msg = fs_error_message(&e, pane.current_dir());
            self.notify_error(msg);
        }
        self.update_visual_marks();
        self.cancel_rename_if_target_gone();
        true
    }

    /// Re-read a pane whose re-reading [`App::reload_under_task`] put off,
    /// once it is due (called by the event loop). Whether one was.
    pub fn reload_put_off(&mut self, now: std::time::Instant) -> bool {
        let mut any = false;
        for i in 0..2 {
            let r = &self.background.task_reloads;
            let due = r.pending[i]
                && r.last[i].is_none_or(|t| now.duration_since(t) >= TaskReloads::EVERY);
            if !due {
                continue;
            }
            self.background.task_reloads.pending[i] = false;
            any = true;
            if !self.reload_under_task(i, now) {
                // The task ended meanwhile: as usual, git too.
                self.refresh_panes(i == 0, i == 1);
            }
        }
        any
    }

    /// Re-read both panes by hand (`R`), e.g. with `KURA_WATCH=off`.
    pub fn refresh_all(&mut self) {
        self.draw_cache.clear();
        self.background.sizes.clear();
        self.background.free_space.forget();
        if self.refresh_panes(true, true) {
            self.notify_info(Tr::new("Refreshed", "読み直した"));
        }
    }

    /// Re-read the chosen panes, keeping cursor, marks and the Visual
    /// range on the same files. Reports the first error; returns whether
    /// all succeeded.
    pub(crate) fn refresh_panes(&mut self, left: bool, right: bool) -> bool {
        let mut first_err = None;
        for (hit, pane) in [(left, &mut self.left), (right, &mut self.right)] {
            if hit {
                if let Err(e) = pane.refresh() {
                    first_err.get_or_insert_with(|| fs_error_message(&e, pane.current_dir()));
                }
                self.background.sizes.listed(&pane.location, &pane.items);
            }
        }
        let ok = first_err.is_none();
        if let Some(msg) = first_err {
            self.notify_error(msg);
        }
        self.update_visual_marks();
        self.cancel_rename_if_target_gone();
        ok
    }

    /// Take the git status read in the background for each pane
    /// ([`crate::git_load`]). Called in the event loop; whether the
    /// screen changed.
    pub fn poll_git(&mut self) -> bool {
        let now = Instant::now();
        let mut changed = false;
        let mut relisted = false;
        let mut first_err = None;
        let mut refused = None;
        for pane in [&mut self.left, &mut self.right] {
            // The line of a git running long (or waiting) comes or goes.
            changed |= pane.git_load.wait_changed(now);
            let got = pane.poll_git();
            if let Some(out_of_time) = pane.git_refused.take() {
                refused = Some(out_of_time);
                changed = true;
            }
            let Some(got) = got else {
                continue;
            };
            changed = true;
            match got {
                Ok(true) => {
                    relisted = true;
                    self.background.sizes.listed(&pane.location, &pane.items);
                }
                Ok(false) => {}
                Err(e) => {
                    first_err.get_or_insert_with(|| fs_error_message(&e, pane.current_dir()));
                }
            }
        }
        match refused {
            Some(false) => {
                self.notify_info(Tr::new("Not a git repository", "git のリポジトリではない"));
            }
            Some(true) => self.notify_info(Tr::new(
                "The git status did not come in time",
                "git の状態が時間内に届かなかった",
            )),
            None => {}
        }
        if let Some(msg) = first_err {
            self.notify_error(msg);
        }
        if relisted {
            self.update_visual_marks();
            self.cancel_rename_if_target_gone();
        }
        changed
    }

    /// Whether a pane waits for its git status (the event loop then polls
    /// often).
    pub fn git_loading(&self) -> bool {
        let now = Instant::now();
        self.left.git_load.busy(now) || self.right.git_load.busy(now)
    }

    /// The status line while git runs long for a pane
    /// ([`crate::git_load::SLOW`]), or waits for a thread.
    pub fn git_line(&self) -> Option<String> {
        use crate::git_load::Wait;
        let now = Instant::now();
        let wait = self
            .left
            .git_load
            .wait(now)
            .or_else(|| self.right.git_load.wait(now))?;
        let (Wait::Slow(dir) | Wait::Queued(dir)) = wait;
        let name = crate::archive::shown(&dir.file_name().map_or_else(
            || dir.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        ));
        Some(match wait {
            Wait::Slow(_) => tf!(
                "Reading the git status of {name}…  Esc: cancel",
                "{name} の git の状態を読んでいる…  Esc: 止める"
            ),
            Wait::Queued(_) => tf!(
                "Waiting for git to read {name}: too many are running…  Esc: cancel",
                "{name} の git の状態を読む順番を待っている（git が多すぎる）…  Esc: 止める"
            ),
        })
    }

    /// `Esc`: stop the git running long (or waiting) for the panes;
    /// whether one was.
    /// The marks stay as they were (none in a folder just entered).
    pub fn cancel_slow_git(&mut self) -> bool {
        let now = Instant::now();
        let mut stopped = false;
        let mut put_back = false;
        for pane in [&mut self.left, &mut self.right] {
            if pane.git_load.wait(now).is_some() {
                pane.git_load.stop();
                stopped = true;
                // `M` / `i` waiting for it: not known to be a repository.
                pane.settle_filters(false);
                put_back |= pane.git_refused.take().is_some();
            }
        }
        if put_back {
            self.notify_info(Tr::new(
                "Stopped reading the git status: M and i are off again",
                "git の状態を読むのを止めた（M と i は元に戻した）",
            ));
        } else if stopped {
            self.notify_info(Tr::new(
                "Stopped reading the git status",
                "git の状態を読むのを止めた",
            ));
        }
        stopped
    }

    /// Renaming acts on the entry under the cursor; if a refresh moved the
    /// cursor off the file being renamed (it was removed or renamed from
    /// outside), stop instead of renaming another file.
    fn cancel_rename_if_target_gone(&mut self) {
        let Mode::Rename { original, .. } = &self.mode else {
            return;
        };
        let pane = self.current_pane();
        let still_there = pane
            .items
            .get(pane.selected)
            .is_some_and(|e| e.file_name().to_string_lossy() == original.as_str());
        if !still_there {
            let text = tt!(
                "Rename cancelled: {original} is gone",
                "名前の変更をやめた: {original} が消えた"
            );
            self.mode = Mode::Filer;
            self.notify_error(text);
        }
    }

    /// In Visual mode, mark the range between the anchor and the cursor.
    /// If the anchor file is gone, the selection restarts at the cursor.
    pub fn update_visual_marks(&mut self) {
        let Mode::Visual { anchor } = &self.mode else {
            return;
        };
        let anchor = anchor.clone();
        let pane = self.current_pane_mut();
        let end = pane.selected;
        let start = match pane.items.iter().position(|e| e.path() == anchor) {
            Some(i) => i,
            None => {
                if let Some(p) = pane.selected_path() {
                    self.mode = Mode::Visual { anchor: p };
                }
                end
            }
        };
        let pane = self.current_pane_mut();
        pane.marked.clear();
        for i in start.min(end)..=start.max(end) {
            pane.mark_index(i);
        }
    }

    /// Time until a "just changed" highlight in either pane expires.
    pub fn next_highlight_expiry(&self, now: SystemTime) -> Option<Duration> {
        let mtimes = [&self.left, &self.right]
            .into_iter()
            .flat_map(|p| p.items.iter())
            .filter_map(Entry::modified)
            .chain(self.change_mtimes());
        watch::next_expiry(mtimes, now, self.session_start)
    }

    /// Path of the entry under the cursor in the active pane.
    pub fn selected_path(&self) -> Option<PathBuf> {
        self.current_pane().selected_path()
    }

    /// Show an image/video preview in the opposite pane. Returns false if
    /// the path is not a previewable media file. The preview loads in the
    /// background (see [`crate::preview`]).
    pub fn open_preview(&mut self, path: &std::path::Path) -> bool {
        if !self.show_media(path) {
            return false;
        }
        self.mode = Mode::Preview;
        true
    }

    /// Show `path` in [`App::preview`] and prefetch the media entries
    /// around the cursor. False if `path` is not an image / video / a
    /// document that can be previewed. Cheap to repeat: cached entries are
    /// reused unless their file changed.
    fn show_media(&mut self, path: &std::path::Path) -> bool {
        if !media::is_previewable(path) || self.is_dir_in_pane(path) {
            return false;
        }
        let pane = self.current_pane();
        let shown = pane
            .items
            .get(pane.selected)
            .filter(|e| e.path() == path)
            .map_or_else(
                || Listed {
                    path: path.to_path_buf(),
                    modified: None,
                    len: 0,
                },
                listed,
            );
        let flags = media_flags(pane);
        let around = preview::prefetch_around(&flags, pane.selected, true);
        let prefetch = prefetch_paths(pane, around);
        let origin = media_origin(pane);
        self.preview.set_guard(&self.journal.sensitive);
        self.preview.show_from(origin, shown, prefetch);
        true
    }

    /// Whether `path` in the active pane is a directory (or, on a host,
    /// not the entry under the cursor). Locally the disk is asked; on a
    /// host the listing is used, so that a draw costs no round trip.
    pub(crate) fn is_dir_in_pane(&self, path: &std::path::Path) -> bool {
        let pane = self.current_pane();
        if pane.local_dir().is_some() {
            return path.is_dir();
        }
        pane.items
            .get(pane.selected)
            .filter(|e| e.path() == path)
            .is_none_or(|e| e.is_dir)
    }

    /// What to install to preview `path`, if it is a document this
    /// machine has no commands for (documents on an ssh host are
    /// converted here too).
    pub fn missing_preview_hint(&self, path: &std::path::Path) -> Option<String> {
        let kind = crate::document::kind(path).filter(|_| !self.is_dir_in_pane(path))?;
        let tools = crate::document::Tools::get();
        crate::document::choose_backend(kind, tools)
            .is_none()
            .then(|| crate::document::missing_hint(kind, tools))
    }

    /// `P`: turn the pane preview in the opposite pane on or off.
    pub fn toggle_text_preview(&mut self) {
        self.text.preview = match self.text.preview {
            Some(_) => {
                // Turned off from the file list, so the gallery is not open.
                self.preview.close();
                self.text.loads.cancel();
                None
            }
            None => Some(PanePreview::new()),
        };
        self.sync_text_preview();
    }

    /// Whether the `P` pane preview shows an image / video (drawn by
    /// [`App::preview`]) rather than text.
    pub fn pane_preview_shows_media(&self) -> bool {
        self.text.preview.is_some() && self.preview.current().is_some()
    }

    /// Load the entry under the cursor into the pane preview, if it is on
    /// and the entry changed. Called before every draw. Images / videos
    /// load in the background in [`App::preview`] (shared with the `Enter`
    /// gallery); other entries are read as text in the background too
    /// ([`TextViews::loads`]), shown by [`App::poll_text_loads`] ("Loading…"
    /// meanwhile, unless they are read within [`crate::text_load::GRACE`]).
    pub fn sync_text_preview(&mut self) {
        // Before what the preview shows is decided: not an entry an AI's
        // request left under the cursor that an AI may not use.
        self.guard_agent_cursor();
        if self.text.preview.is_none() || matches!(self.mode, Mode::Preview) {
            return;
        }
        let path = self.selected_path();
        let html_source = self.text.preview.as_ref().is_some_and(|p| p.html_source);
        let is_media = path
            .as_deref()
            .is_some_and(|p| !(html_source && crate::html::is_html(p)) && self.show_media(p));
        if !is_media {
            self.preview.hide();
        }
        let pane = self.current_pane();
        let fs = Arc::clone(&pane.fs);
        let host = pane.location.host().map(str::to_string);
        let listed_mtime = pane.items.get(pane.selected).and_then(Entry::modified);
        // A copy holds the host's only connection: reading it here would
        // keep kura waiting ([`crate::task`]). Read once the copy is done.
        if host
            .as_deref()
            .is_some_and(|h| self.background.tasks.uses_host(h))
        {
            self.hold_text_preview();
            return;
        }
        let Some(path) = path else {
            self.text.loads.cancel();
            if let Some(preview) = self.text.preview.as_mut() {
                preview.show(None, PreviewContent::Message(String::new()));
            }
            return;
        };
        // On an ssh host the modification time of the listing is used, so
        // that a draw costs no round trip. Here the file is looked up on
        // the event loop (only reading it is not).
        let (mtime, special) = match pane.local_dir() {
            None => (listed_mtime, false),
            Some(_) => match std::fs::metadata(&path) {
                Ok(m) => (m.modified().ok(), crate::text_load::is_special(&m)),
                Err(_) => (None, false),
            },
        };
        let key = (host, path.clone(), mtime);
        let Some(preview) = self.text.preview.as_ref() else {
            return;
        };
        if preview.has(&key) {
            return;
        }
        let markdown_source = preview.markdown_source;
        // Shown by `App::preview`, or the commands to install: nothing to read.
        let instead = if is_media {
            Some(String::new())
        } else if special {
            // A FIFO, a device: reading it may never end.
            Some(crate::text_load::NOT_REGULAR.get().to_string())
        } else {
            self.missing_preview_hint(&path)
        };
        if let Some(text) = instead {
            self.text.loads.cancel();
            if let Some(preview) = self.text.preview.as_mut() {
                preview.show(Some(key), PreviewContent::Message(text));
            }
            return;
        }
        let request = crate::text_load::Request {
            fs,
            stream_max: self.stream_max(),
            path,
            limit: Some(text_view::PREVIEW_MAX_BYTES),
            markdown_source,
        };
        if let Some(preview) = self.text.preview.as_mut() {
            preview.wait_for(key, crate::text_load::LOADING.get());
        }
        if let Some(loaded) = self.text.loads.start(request) {
            self.show_text_preview(loaded);
        }
    }

    /// Largest archive the active pane reads from start to end to list it:
    /// `[preview] remote_max_size` on an ssh host, else no limit.
    fn stream_max(&self) -> Option<u64> {
        let pane = self.current_pane();
        pane.local_dir()
            .is_none()
            .then(|| self.preview.remote_max())
    }

    /// The pane preview waits for a copy using its ssh host.
    fn hold_text_preview(&mut self) {
        self.text.loads.cancel();
        if let Some(preview) = self.text.preview.as_mut() {
            let busy = Tr::new(
                "Busy: a copy is using this host; the preview follows when it is done",
                "使用中: この接続先はコピーに使っている。終わったらプレビューする",
            );
            preview.hold(busy.get().to_string());
        }
    }

    /// Show what was read for the pane preview's wanted entry.
    fn show_text_preview(&mut self, loaded: crate::text_load::Loaded) {
        use crate::text_load::Loaded;
        let Some(preview) = self.text.preview.as_mut() else {
            return;
        };
        let Some(key) = preview.wanted().cloned() else {
            return;
        };
        let content = match loaded {
            Loaded::Text(doc) => PreviewContent::Text(doc),
            Loaded::Message(text) => PreviewContent::Message(text),
            // A copy took the host meanwhile: read when it is done.
            Loaded::Failed(e) if crate::sftp::is_busy(&e) => {
                self.hold_text_preview();
                return;
            }
            Loaded::Failed(e) => {
                // Made harmless where it is drawn (the preview) and by
                // the status line.
                let text = fs_error_message(&e, &key.1);
                preview.show(Some(key), PreviewContent::Message(text.clone()));
                self.notify_error(text);
                return;
            }
        };
        preview.show(Some(key), content);
    }

    /// Show what the background reads of the pane preview and the viewer
    /// brought ([`crate::text_load`]). Called in the event loop; whether
    /// the screen changed.
    pub fn poll_text_loads(&mut self) -> bool {
        let mut changed = false;
        if self.text.preview.is_none() {
            self.text.loads.cancel();
        } else if let Some(loaded) = self.text.loads.poll() {
            self.show_text_preview(loaded);
            changed = true;
        }
        // Left (or another viewer opened) before the file was read. Over
        // the viewer (`?`) it is kept and shown once back.
        if !returns_to_viewer(&self.mode) {
            self.text.viewer_load.cancel();
            self.text.viewer_ready = None;
            return changed;
        }
        if let Some(loaded) = self.text.viewer_load.poll() {
            self.text.viewer_ready = Some(loaded);
        }
        if matches!(self.mode, Mode::Viewer { .. }) {
            if let Some(loaded) = self.text.viewer_ready.take() {
                self.show_in_viewer(loaded);
                changed = true;
            }
        }
        changed
    }

    /// Put why the shown file on an ssh host could not be fetched for the
    /// preview (too large, connection lost, ...) in the status line, once
    /// per file shown. Called before every draw.
    pub fn report_fetch_error(&mut self) {
        if let Some(reason) = self.preview.take_fetch_error() {
            let name = self
                .preview
                .current()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let reason = crate::sftp::localized(&reason).unwrap_or(&reason);
            let text = format!("{reason}: {name}");
            self.notify_error(text);
        }
    }

    /// Leave the `Enter` gallery. With `P` on, the pane preview keeps the
    /// loader and cache and goes on showing the entry under the cursor.
    pub fn close_preview(&mut self) {
        if self.text.preview.is_none() {
            self.preview.close();
        } else {
            // Turned and zoomed for this preview only (`r` / `R`, `+`).
            self.preview.unrotate();
            self.preview.unzoom();
        }
        self.mode = Mode::Filer;
        // `show` of `kura mcp` asked for the full screen for this preview only.
        if let Some(before) = self.layout.fullscreen_after_preview.take() {
            if self.layout.preview_fullscreen != before {
                self.layout.preview_fullscreen = before;
                self.layout.clear_screen = true;
            }
        }
    }

    pub fn on_enter(&mut self) {
        let Some(path) = self.current_pane().selected_path() else {
            return;
        };
        // A FIFO, a device: reading it may never end (not even to enter
        // it as an archive).
        let special = self.current_pane().local_dir().is_some()
            && std::fs::metadata(&path).is_ok_and(|m| crate::text_load::is_special(&m));
        if special {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let text = tt!(
                "Not a regular file: {name}",
                "通常のファイルではない: {name}"
            );
            self.notify_info(text);
            return;
        }
        // Into an archive, like into a folder.
        if self.enter_archive(&path) {
            return;
        }
        let pane = self.current_pane_mut();
        if pane.fs.is_dir(&path) {
            if let Err(e) = pane.change_dir(path.clone()) {
                self.notify_error(fs_error_message(&e, &path));
            }
            return;
        }
        // The viewer reads the whole file; over ssh that could take long.
        // An archive is listed instead, within its own limits.
        let size = pane.items.get(pane.selected).map_or(0, Entry::len);
        let archive = crate::archive::kind(&path).is_some();
        if pane.local_dir().is_none() && size > REMOTE_VIEW_MAX && !archive {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let text = match pane.location.archive() {
                Some(_) => tt!(
                    "Too large to view inside an archive: {name}",
                    "圧縮ファイルの中で見るには大きすぎる: {name}"
                ),
                None => tt!(
                    "Too large to view over ssh: {name}",
                    "ssh 越しに見るには大きすぎる: {name}"
                ),
            };
            self.notify_info(text);
            return;
        }
        let title = path
            .file_name()
            .map(|os_str| os_str.to_string_lossy().into_owned())
            .unwrap_or_default();
        let fs = Arc::clone(&pane.fs);
        let request = crate::text_load::Request {
            fs,
            stream_max: self.stream_max(),
            path,
            limit: None,
            markdown_source: false,
        };
        self.text.viewer_ready = None;
        match self.text.viewer_load.start(request) {
            Some(loaded) => {
                // Read at once: no "Loading…" first.
                self.mode = Mode::Viewer {
                    doc: TextDoc::plain(title, ""),
                    offset: 0,
                    at_end: false,
                    diff: false,
                };
                self.show_in_viewer(loaded);
            }
            None => {
                let loading = crate::text_load::LOADING.get();
                self.mode = Mode::Viewer {
                    doc: TextDoc::plain(title, loading),
                    offset: 0,
                    at_end: false,
                    diff: false,
                };
            }
        }
    }

    /// Show the file read for the text viewer, or leave it with why it
    /// could not be read.
    fn show_in_viewer(&mut self, loaded: crate::text_load::Loaded) {
        use crate::text_load::Loaded;
        let Mode::Viewer {
            doc,
            offset,
            at_end,
            diff: false,
        } = &mut self.mode
        else {
            return;
        };
        // Scrolled in "Loading…": start at the top.
        (*offset, *at_end) = (0, false);
        match loaded {
            Loaded::Text(text) => *doc = text,
            Loaded::Message(text) => *doc = TextDoc::plain(doc.title.clone(), &text),
            Loaded::Failed(e) => {
                let path = PathBuf::from(&doc.title);
                self.mode = Mode::Filer;
                self.notify_error(fs_error_message(&e, &path));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Create a fresh, empty directory under the system temp dir.
    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kura-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_new_picker_replaces_the_graphics_info_and_the_retry() {
        let dir = temp_dir("set-picker");
        let mut app = App::with_dir(Picker::halfblocks(), dir.clone()).unwrap();
        app.graphics_info = "Halfblocks: no cell size".into();
        app.graphics_retry = Some(crate::graphics::Retry {
            replied: Some(ratatui_image::picker::ProtocolType::Kitty),
            forced: None,
        });
        let (picker, info) = app.graphics_retry.clone().unwrap().with_cell_size((12, 32));
        app.set_picker(picker, info);
        assert_eq!(app.graphics_info, "Kitty 12x32px");
        assert!(app.graphics_retry.is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_guessed_cell_size_is_replaced_once_the_window_size_tells_the_real_one() {
        // #242: a herdr plugin pane, Kitty with a guessed cell size.
        let dir = temp_dir("guessed-cell");
        let (picker, info, retry) = crate::graphics::detected_in_a_herdr_plugin_pane();
        let mut app = App::with_dir(picker, dir.clone()).unwrap();
        app.graphics_info = info;
        app.graphics_retry = retry;
        let font = |app: &App| {
            let fs = app.preview.picker().font_size();
            (fs.width, fs.height)
        };
        assert_eq!(
            app.preview.picker().protocol_type(),
            ratatui_image::picker::ProtocolType::Kitty,
            "Kitty from the start, not half blocks"
        );
        assert_eq!(font(&app), crate::graphics::GUESSED_CELL);

        // A resize that brings no pixels keeps the guess.
        app.on_cell_size(None);
        assert_eq!(font(&app), crate::graphics::GUESSED_CELL);
        assert!(app.graphics_info.contains("cell size guessed"));
        assert!(app.graphics_retry.is_some());

        // Pixels in the window size: the real cell size.
        app.on_cell_size(Some((12, 32)));
        assert_eq!(
            app.preview.picker().protocol_type(),
            ratatui_image::picker::ProtocolType::Kitty
        );
        assert_eq!(font(&app), (12, 32));
        assert_eq!(app.graphics_info, "Kitty 12x32px");
        assert!(app.graphics_retry.is_none());

        // Known since: later sizes do not replace it.
        app.on_cell_size(Some((10, 20)));
        assert_eq!(font(&app), (12, 32));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn is_visible_combines_the_filters() {
        let all = ListFilter::default();
        let no_hidden = ListFilter {
            hide_hidden: true,
            ..all
        };
        let no_ignored = ListFilter {
            hide_ignored: true,
            ..all
        };
        let changed = ListFilter {
            changed_only: true,
            ..all
        };
        let ignored = Some(FileStatus::Ignored);
        let modified = Some(FileStatus::Modified);

        assert!(is_visible(".env", ignored, all));
        assert!(!is_visible(".env", None, no_hidden));
        assert!(is_visible("a.env", None, no_hidden));
        assert!(!is_visible("target", ignored, no_ignored));
        assert!(is_visible("src", Some(FileStatus::DirtyDir), no_ignored));
        assert!(is_visible("new", Some(FileStatus::Untracked), no_ignored));
        assert!(is_visible("a", None, no_ignored));
        assert!(!is_visible("a", None, changed));
        assert!(!is_visible("target", ignored, changed));
        // Combined with `M`: a changed dot file is hidden by `.`.
        let both = ListFilter {
            hide_hidden: true,
            ..changed
        };
        assert!(!is_visible(".github", modified, both));
        assert!(is_visible("src", modified, both));
    }

    #[test]
    fn hiding_goes_round_three_states_or_two_without_names() {
        assert_eq!(Hiding::default(), Hiding::Matches);
        assert_eq!(Hiding::Matches.next(true), Hiding::Nothing);
        assert_eq!(Hiding::Nothing.next(true), Hiding::All);
        assert_eq!(Hiding::All.next(true), Hiding::Matches);
        // `hide = []`: only the dot files.
        assert_eq!(Hiding::Matches.next(false), Hiding::All);
        assert_eq!(Hiding::All.next(false), Hiding::Matches);
        assert_eq!(Hiding::Nothing.next(false), Hiding::All);
    }

    #[test]
    fn hide_patterns_match_names_like_the_marking_patterns() {
        let entry =
            |name: &str, is_dir: bool| Entry::new(PathBuf::from("/d").join(name), None, is_dir);
        let default = hide_patterns(DEFAULT_HIDE);
        let hides = |ps: &[Pattern], name: &str| hidden_by(ps, &entry(name, false), false, false);
        assert!(hides(&default, "photo.png:Zone.Identifier"));
        assert!(hides(&default, ":Zone.Identifier"));
        assert!(!hides(&default, "photo.png"));
        assert!(!hides(&default, "Zone.Identifier"));
        assert!(!hides(&default, "a:Zone.Identifier.txt"));
        // Case as the filesystem has it.
        assert!(!hides(&default, "a:zone.identifier"));
        assert!(hidden_by(
            &default,
            &entry("a:zone.identifier", false),
            false,
            true
        ));
        // Several, `;` and folders (`/`).
        let ps = hide_patterns(&[".DS_Store", "*.tmp;~$*", "__MACOSX/"]);
        assert!(hides(&ps, ".DS_Store"));
        assert!(hides(&ps, "x.tmp") && hides(&ps, "~$a.docx"));
        assert!(!hides(&ps, "__MACOSX"));
        assert!(hidden_by(&ps, &entry("__MACOSX", true), false, false));
        assert!(!hidden_by(&ps, &entry(".DS_Store", true), false, false));
        // Nothing to hide.
        assert!(!hides(&[], "a:Zone.Identifier"));
        // A source that is not a pattern is left out.
        assert_eq!(hide_patterns(&[";", "a"]).len(), 1);
        // Inside an archive, the name as it is there.
        assert!(hidden_by(
            &default,
            &entry("!a\u{ff1a}Zone.Identifier", false),
            true,
            false
        ));
        assert!(!hidden_by(
            &default,
            &entry("!a\u{ff1a}Zone.Identifier", false),
            false,
            false
        ));
    }

    #[test]
    fn a_new_pane_hides_the_default_names() {
        let root = temp_dir("hide-default");
        for n in [".env", "a", "a:Zone.Identifier"] {
            fs::write(root.join(n), "").unwrap();
        }
        let mut pane = Pane::new(root.clone()).unwrap();
        let names = |p: &Pane| -> Vec<String> {
            p.items
                .iter()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        };
        assert_eq!(names(&pane), [".env", "a"]);
        pane.toggle_hidden().unwrap();
        assert_eq!(names(&pane), [".env", "a", "a:Zone.Identifier"]);
        pane.toggle_hidden().unwrap();
        assert_eq!(names(&pane), ["a"]);
        pane.toggle_hidden().unwrap();
        assert_eq!(names(&pane), [".env", "a"]);
        // Kept when moving to another folder.
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub/b:Zone.Identifier"), "").unwrap();
        pane.change_dir(root.join("sub")).unwrap();
        assert!(pane.items.is_empty());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn change_dir_moves_into_readable_directory() {
        let root = temp_dir("change-ok");
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub").join("a.txt"), "a").unwrap();

        let mut pane = Pane::new(root.clone()).unwrap();
        pane.selected = 0;
        pane.change_dir(root.join("sub")).unwrap();

        assert_eq!(pane.current_dir(), root.join("sub"));
        assert_eq!(pane.items.len(), 1);
        assert_eq!(pane.selected, 0);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn change_dir_failure_keeps_current_state() {
        let root = temp_dir("change-fail");
        fs::write(root.join("a.txt"), "a").unwrap();
        fs::write(root.join("b.txt"), "b").unwrap();

        let mut pane = Pane::new(root.clone()).unwrap();
        pane.selected = 1;
        pane.mark_index(0);
        assert!(pane.change_dir(root.join("missing")).is_err());

        assert_eq!(pane.current_dir(), root);
        assert_eq!(pane.items.len(), 2);
        assert_eq!(pane.selected, 1);
        assert!(pane.marked.contains(&root.join("a.txt")));
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn change_dir_into_unreadable_directory_fails() {
        use std::os::unix::fs::PermissionsExt;

        let root = temp_dir("change-perm");
        let locked = root.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

        // Running as root bypasses permissions; nothing to check then.
        if fs::read_dir(&locked).is_err() {
            let mut pane = Pane::new(root.clone()).unwrap();
            assert!(pane.change_dir(locked.clone()).is_err());
            assert_eq!(pane.current_dir(), root);
        }

        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn fs_error_message_puts_reason_first_with_file_name_only() {
        let err = io::Error::from_raw_os_error(libc::EACCES);
        let msg = fs_error_message(&err, Path::new("/very/long/path/to/a_locked"));
        assert_eq!(msg, "Permission denied: a_locked");
    }

    #[test]
    fn the_status_line_makes_the_reason_and_the_name_harmless() {
        let _lang = crate::i18n::use_lang(crate::i18n::Lang::En);
        // A reason as an sftp server may send it, and a name to match.
        let err = io::Error::other("no\u{1b}[2J\u{202e}way");
        let path = Path::new("/x/a\u{1b}]0;t\u{7}b\u{2066}c");
        let raw = fs_error_message(&err, path);
        let msg = Message::new(MessageLevel::Error, raw.clone().into());
        assert!(!msg.text.chars().any(char::is_control), "{:?}", msg.text);
        assert!(
            !msg.text.contains(['\u{202e}', '\u{2066}']),
            "{:?}",
            msg.text
        );
        assert_eq!(msg.text, "no?[2J?way: a?]0;t?b?c");
        // What goes back to `kura msg`, or to an agent, is as it was.
        assert_eq!(msg.en, raw);
        assert_eq!(raw, "no\u{1b}[2J\u{202e}way: a\u{1b}]0;t\u{7}b\u{2066}c");
    }

    #[test]
    fn fs_error_message_keeps_custom_reason() {
        let custom = io::Error::new(io::ErrorKind::InvalidInput, "bad input");
        assert_eq!(fs_error_message(&custom, Path::new("/")), "bad input: /");
    }

    #[test]
    fn go_parent_selects_previous_directory() {
        let root = temp_dir("go-parent");
        for name in ["a", "b", "c"] {
            fs::create_dir(root.join(name)).unwrap();
        }

        let mut pane = Pane::new(root.join("b")).unwrap();
        pane.go_parent().unwrap();

        assert_eq!(pane.current_dir(), root);
        assert_eq!(pane.items[pane.selected].file_name(), "b");
        fs::remove_dir_all(&root).unwrap();
    }

    /// Run git in `dir` for test setup; returns false if git is unavailable.
    fn git(dir: &Path, args: &[&str]) -> bool {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .env_remove("GIT_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_WORK_TREE")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    #[test]
    fn git_filter_shows_only_changed_entries() {
        let root = temp_dir("git-filter");
        if !git(&root, &["init", "-q", "-b", "main"]) {
            fs::remove_dir_all(&root).unwrap();
            return;
        }
        fs::create_dir(root.join("clean")).unwrap();
        fs::write(root.join("clean").join("c"), "c").unwrap();
        fs::create_dir(root.join("dirty")).unwrap();
        fs::write(root.join("dirty").join("d"), "d").unwrap();
        fs::write(root.join("same"), "s").unwrap();
        fs::write(root.join("changed"), "1").unwrap();
        assert!(git(&root, &["add", "."]));
        assert!(git(&root, &["commit", "-qm", "init"]));
        fs::write(root.join("changed"), "2").unwrap();
        fs::write(root.join("dirty").join("d"), "2").unwrap();
        fs::write(root.join("new"), "n").unwrap();

        let mut pane = Pane::new(root.clone()).unwrap();
        let git_status = pane.git.as_ref().expect("inside a repository");
        assert_eq!(git_status.branch.as_deref(), Some("main"));
        let status = |pane: &Pane, name: &str| {
            let e = pane.items.iter().find(|e| e.file_name() == name).unwrap();
            pane.git_status_of(e)
        };
        assert_eq!(status(&pane, "changed"), Some(FileStatus::Modified));
        assert_eq!(status(&pane, "new"), Some(FileStatus::Untracked));
        assert_eq!(status(&pane, "dirty"), Some(FileStatus::DirtyDir));
        assert_eq!(status(&pane, "same"), None);

        pane.selected = pane
            .items
            .iter()
            .position(|e| e.file_name() == "new")
            .unwrap();
        pane.marked.insert(root.join("same"));
        pane.marked.insert(root.join("new"));
        pane.toggle_git_filter().unwrap();
        let names: Vec<_> = pane
            .items
            .iter()
            .map(crate::vfs::Entry::file_name)
            .collect();
        assert_eq!(names, ["dirty", "changed", "new"]); // directories first
        assert_eq!(pane.items[pane.selected].file_name(), "new");
        // Marks on hidden entries are dropped so they are never acted on.
        assert_eq!(pane.marked, HashSet::from([root.join("new")]));

        // Paths resolve against the shown subdirectory, not the repo root.
        pane.change_dir(root.join("dirty")).unwrap();
        assert_eq!(status(&pane, "d"), Some(FileStatus::Modified));

        pane.go_parent().unwrap();
        pane.toggle_git_filter().unwrap();
        assert_eq!(pane.items.len(), 6); // .git, changed, clean, dirty, new, same
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_failed_text_preview_keeps_the_reason_for_kura_msg() {
        let _lang = crate::i18n::use_lang(crate::i18n::Lang::En);
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::with_dir(Picker::halfblocks(), tmp.path().into()).unwrap();
        let mut preview = PanePreview::new();
        let key: crate::text_view::PreviewKey = (Some("web".into()), PathBuf::from("/a"), None);
        preview.wait_for(key, "");
        app.text.preview = Some(preview);
        let reason = "no\u{1b}[2J\u{202e}way";
        app.show_text_preview(crate::text_load::Loaded::Failed(io::Error::other(reason)));
        // Made harmless where it is drawn: the status line and the preview.
        let msg = app.message.as_ref().unwrap();
        assert!(msg.text.contains("no?[2J?way"), "{:?}", msg.text);
        assert!(msg.en.contains(reason), "{:?}", msg.en);
        match &app.text.preview.as_ref().unwrap().content {
            PreviewContent::Message(m) => assert!(m.contains(reason), "{m:?}"),
            PreviewContent::Text(_) => panic!("not a message"),
        }
    }

    #[test]
    fn a_failed_fetch_is_harmless_on_screen_and_as_it_came_for_kura_msg() {
        let _lang = crate::i18n::use_lang(crate::i18n::Lang::En);
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::with_dir(Picker::halfblocks(), tmp.path().into()).unwrap();
        let fs = crate::vfs::mem::MemFs::with(&["/srv"], &[("/srv/a.png", "x")]);
        let reason = "lost \u{1b}[2J\u{202e}gnp.exe";
        fs.fail_reads_with("/srv/a.png", reason);
        let origin = crate::preview::Origin::Remote {
            host: "web".into(),
            fs: Arc::<crate::vfs::mem::MemFs>::clone(&fs),
        };
        let listed = crate::preview::Listed {
            path: PathBuf::from("/srv/a.png"),
            modified: None,
            len: 1,
        };
        app.preview.show_from(origin, listed, vec![]);
        app.preview.wait_idle();
        app.report_fetch_error();
        let msg = app.message.as_ref().unwrap();
        assert_eq!(msg.text, "Cannot fetch over ssh: lost ?[2J?gnp.exe: a.png");
        assert_eq!(msg.en, format!("Cannot fetch over ssh: {reason}: a.png"));
    }
}
