//! Commands: every user-visible operation as a value.
//!
//! `input.rs` turns key presses into [`Command`]s; [`App::apply`] carries
//! them out. Keeping the two apart lets key bindings, IPC and tests drive
//! the same operations without a terminal.

use crate::i18n::{tt, Tr};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use crate::app::{App, LOCAL_ONLY};
use crate::compare::CompareBy;
use crate::delete_confirm::DeleteKind;
use crate::guard::Origin;
use crate::mode::{Mode, PaneType};
use crate::paste::ConflictChoice;

mod copy;
mod drops;
mod files;
mod listing;
mod marks;
mod moves;
mod open;
mod places;
mod prompt;
mod search;
mod view;

#[expect(
    clippy::enum_variant_names,
    reason = "`CommandMenu` keeps the action name `command_menu`"
)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Exit kura.
    Quit,
    /// Move down `n` rows: the cursor (file list / Visual), the scroll
    /// offset (text viewer), the highlighted option (sort menu) or to the
    /// `n`-th next image / video (preview).
    MoveDown(usize),
    /// Move up `n` rows; see [`Command::MoveDown`].
    MoveUp(usize),
    /// Scroll the text viewer down `n` screens (`PageDown`, `Ctrl-f`),
    /// move the file list cursor down `n` screens (`PageDown`), or show the
    /// `n`-th next page of a document in the preview (`PageDown`, `]`).
    PageDown(usize),
    /// Scroll the text viewer up `n` screens (`PageUp`, `Ctrl-b`), move
    /// the file list cursor up `n` screens (`PageUp`), or show the `n`-th
    /// previous page in the preview (`PageUp`, `[`).
    PageUp(usize),
    /// Scroll the text viewer down `n` half screens (`Ctrl-d`).
    HalfPageDown(usize),
    /// Scroll the text viewer up `n` half screens (`Ctrl-u`).
    HalfPageUp(usize),
    /// Jump to the first entry (file list) or the top (text viewer).
    GoTop,
    /// Jump to the last entry (file list) or the bottom (text viewer).
    GoBottom,
    /// `h`: parent directory in the left pane, focus the left pane from the right one.
    MoveLeft,
    /// `l`: focus the right pane from the left one, parent directory in the right pane.
    MoveRight,
    /// Open the entry under the cursor: media preview, directory or text viewer.
    Open,
    /// Open the entry under the cursor with the system's default application.
    OpenExternal,
    /// Open the entry (file or directory) under the cursor in `$VISUAL` / `$EDITOR` / `vi`.
    OpenEditor,
    /// Play the video under the cursor in the terminal with mpv (`w`);
    /// see [`crate::video`].
    PlayVideo,
    /// Mark / unmark the entry under the cursor.
    ToggleMark,
    /// Ask for a name pattern and mark the matching entries (`+`).
    MarkPattern,
    /// Ask for a name pattern and unmark the matching entries (`-`).
    UnmarkPattern,
    /// Mark the unmarked entries and unmark the marked ones (`*`).
    InvertMarks,
    /// Ask for a name pattern and list only the matching entries and the
    /// folders; an empty pattern lifts it (`|`).
    Mask,
    /// Open the menu of how to compare the two panes' folders (`=`), or
    /// close it.
    CompareDirs,
    /// Compare the two panes' folders and mark what differs in both; see
    /// [`crate::compare`].
    Compare(CompareBy),
    /// Apply the typed pattern ([`Command::MarkPattern`],
    /// [`Command::UnmarkPattern`], [`Command::Mask`]).
    PatternCommit,
    /// Start a Visual (range) selection at the cursor.
    VisualStart,
    /// Copy the marked entries (or the one under the cursor) to the clipboard.
    Yank,
    /// Paste the clipboard into the current directory.
    Paste,
    /// Copy the marked entries (or the one under the cursor) to the
    /// directory of the opposite pane (`c` / `F5`).
    CopyToOther,
    /// Move the marked entries (or the one under the cursor) to the
    /// directory of the opposite pane (`m` / `F6`).
    MoveToOther,
    /// Cancel the task running in the background: a copy, move, delete,
    /// move to the Trash or comparison (`Esc` in the file list); those
    /// waiting go on ([`crate::task`]).
    CancelTask,
    /// Open the opposite pane's directory in the active pane (`<`).
    SyncFromOther,
    /// Open the active pane's directory in the opposite pane (`>`).
    SyncToOther,
    /// Hand the marked entries (or the one under the cursor) to a coding
    /// agent as `@path` references: typed into an agent pane in herdr,
    /// copied to the system clipboard elsewhere.
    CopyAtPaths,
    /// Put the marked entries (or the one under the cursor) on the system
    /// clipboard as files, for pasting in Finder, Slack, a mail... (`C`,
    /// [`crate::clip_files`]).
    CopyFiles,
    /// Open the menu to copy the names or paths of the marked entries (or
    /// the one under the cursor) to the system clipboard as text (`t`,
    /// [`crate::copy_names`]).
    CopyNames,
    /// An answer in that menu (`n` / `r` / `f`).
    CopyNamesAs(crate::copy_names::CopyAs),
    /// Quit although external commands still run in the background, or
    /// cancel the copies running and waiting (`y` in the quit dialog;
    /// other keys cancel).
    ConfirmQuit,
    /// Send to the agent highlighted in the target dialog.
    SendConfirm,
    /// Ask for confirmation to delete the marked entries (or the one under the cursor).
    Delete(DeleteKind),
    /// Confirm the pending deletion.
    ConfirmDelete,
    /// Answer the current paste collision.
    ResolvePaste(ConflictChoice),
    /// Go on with a copy that brings a place denied to AI into a folder
    /// AI may use (`y` in its dialog; other keys cancel).
    ConfirmTransfer,
    /// Local files dropped on kura from outside (their paths pasted by the
    /// terminal): ask whether to copy or move them into the active pane's
    /// folder; see [`crate::drop`].
    OfferDrop(Vec<PathBuf>),
    /// The mouse dragged the marked entries (or the one under the cursor)
    /// of the pane `from` onto the other pane and let go there: ask
    /// whether to copy or move them.
    DragToPane { from: PaneType },
    /// While an entry is dragged: the pane it would be dropped on, to show
    /// it (`None` when it would not be dropped anywhere).
    DragHover(Option<PaneType>),
    /// The left button went down on the text of the viewer or the `P`
    /// preview: text may be chosen from here ([`crate::text_select`]).
    SelectTextStart { col: u16, row: u16 },
    /// The mouse moved there with the button down: choose up to here.
    SelectTextTo { col: u16, row: u16 },
    /// The button went up: copy what was chosen.
    SelectTextEnd,
    /// Answer the drop menu.
    DropChoose(crate::drop::DropChoice),
    /// In the menu of files dropped from outside: put them into this
    /// pane's folder instead (kura cannot tell where in its window they
    /// were dropped).
    DropInto(PaneType),
    /// Read the config file again (`Ctrl-r`); see [`crate::reload`].
    ReloadConfig,
    /// Ask to undo the last file operation (`u`); see [`crate::undo`].
    Undo,
    /// Undo it (`y` in its question; other keys keep it).
    ConfirmUndo,
    /// Run the chosen steps of the plan on the approval screen (`y` /
    /// `Enter`); see [`crate::plan`].
    ConfirmPlan,
    /// Use the config file read again although it changes `[ai]` or the
    /// external commands (`y` in its dialog; other keys cancel).
    ConfirmReload,
    /// Start renaming the entry under the cursor.
    RenameStart,
    /// Rename to the edited name.
    RenameCommit,
    /// Rename the marked entries (or every listed one) by editing their
    /// names in `$VISUAL` / `$EDITOR` (`E`); see [`crate::bulk_rename`].
    BulkRename,
    /// Carry out the renames listed (`y` in its question; other keys
    /// cancel).
    ConfirmBulkRename,
    /// Open the editor for the file an AI asks the user to fill in (`y`
    /// in its question; other keys decline); see [`crate::ask_edit`].
    ConfirmAskEdit,
    /// Start an incremental search.
    SearchStart,
    /// Jump to the next match of the current query (while searching) or of
    /// the last search (`n` in the file list).
    SearchNext,
    /// Jump to the previous match of the last search (`N`).
    SearchPrev,
    /// Leave the search and open the entry under the cursor.
    SearchConfirm,
    /// Open the sort menu.
    SortMenu,
    /// Show only entries with git changes in the current pane, or all again.
    ToggleGitFilter,
    /// Show or hide hidden (dot) entries in the current pane.
    ToggleHidden,
    /// Hide or show entries ignored by git in the current pane.
    ToggleIgnored,
    /// Show or hide the size and modified-time columns in the current pane.
    ToggleColumns,
    /// Add up what the folder under the cursor (or the marked folders)
    /// holds, in the background ([`crate::dir_size`]).
    CountSizes,
    /// Show the diff between the files under the cursors of both panes
    /// (or of the active file against HEAD).
    Diff,
    /// Show or hide the text preview of the entry under the cursor in the
    /// opposite pane.
    ToggleTextPreview,
    /// Show the image / document preview (`Enter`) over the whole screen,
    /// hiding the file list, or back in the opposite pane.
    ToggleFullscreen,
    /// Turn the previewed image a quarter turn clockwise (`r`), for the
    /// eyes only: the file is not changed.
    RotateRight,
    /// Turn the previewed image a quarter turn counterclockwise (`R`).
    RotateLeft,
    /// Zoom the previewed image in a step (`+`, #227).
    ZoomIn,
    /// Zoom it out a step (`-`).
    ZoomOut,
    /// Show the whole image again (`=`).
    ZoomReset,
    /// Move the zoomed view left (`H`).
    PanLeft,
    /// Move the zoomed view down (`J`).
    PanDown,
    /// Move the zoomed view up (`K`).
    PanUp,
    /// Move the zoomed view right (`L`).
    PanRight,
    /// Switch a Markdown file between the rendered and the source view, in
    /// the text viewer or in the text preview.
    ToggleMarkdown,
    /// Re-read both panes from disk (also works with `KURA_WATCH=off`).
    Refresh,
    /// List the files the coding agent changed in the active pane (`A`),
    /// or go back to the file list.
    ToggleAgentChanges,
    /// Switch between the agent changes list and the list of what the
    /// user did ([`crate::human_log`]).
    ToggleMyChanges,
    /// Private mode on / off: whether this kura logs what the user does.
    TogglePrivate,
    /// List the git worktrees of the active pane's repository (`W`), or
    /// go back to the file list.
    ToggleWorktrees,
    /// List the ssh hosts of `~/.ssh/config` in the active pane (`S`), or
    /// go back to the file list.
    ToggleHosts,
    /// Go `n` directories back in the active pane's history (`Ctrl-o`).
    HistoryBack(usize),
    /// Go `n` directories forward in the active pane's history (`Ctrl-i`,
    /// `Tab`).
    HistoryForward(usize),
    /// List the active pane's folder history (`H`), or go back to the
    /// file list.
    ToggleHistory,
    /// Bookmark the active pane's directory, or remove its bookmark (`b`).
    ToggleBookmark,
    /// List the bookmarked folders (`B`), or go back to the file list.
    ToggleBookmarks,
    /// List the folders zoxide knows (`z`); see [`crate::zoxide`].
    Zoxide,
    /// Find files by name under the active pane's folder (`f`); see
    /// [`crate::find`].
    Find,
    /// List the external commands of the config file (`:`), or go back
    /// to the file list.
    CommandMenu,
    /// Run the external command with this index of the config file
    /// (`[[commands]]`, bound to its `key`).
    RunExternal(usize),
    /// Remove the highlighted bookmark in the bookmark list (`d`).
    RemoveBookmark,
    /// Ask for the name of a new folder in the active pane (`F`).
    MakeDirStart,
    /// Create the folder with the typed name.
    MakeDirCommit,
    /// Sort by the highlighted option.
    SortConfirm,
    /// Reverse the current sort order (`r` in the sort menu).
    SortReverse,
    /// Type a character into the search query or rename buffer.
    InsertChar(char),
    /// Delete the last character of the search query or rename buffer.
    DeleteChar,
    /// Leave the current mode or dialog without committing anything.
    Back,
    /// List the keys of the current mode (`?`), with the config file's
    /// changes.
    Help,
    /// Show `path` in the active pane: go to its parent directory and put
    /// the cursor on it (`kura msg reveal`). The path must be absolute.
    Reveal(PathBuf),
    /// Move the active pane to the directory `path` (`kura msg cd`). The
    /// path must be absolute.
    ChangeDir(PathBuf),
    /// Make the active pane narrower (`{`), the other one wider.
    NarrowPane,
    /// Make the active pane wider (`}`), the other one narrower.
    WidenPane,
    /// Give both panes the same width again (`_`).
    EqualPanes,
    /// Let the left pane take this many thousandths of the width (dragging
    /// the border between the panes with the mouse); see [`crate::mouse`].
    SetPaneRatio(u16),
    /// Start marking up the image or page shown in the preview (`a`); see
    /// [`crate::annotate`].
    Annotate,
    /// Make the red pen's frame narrower / wider / shorter / taller (`H`
    /// / `L` / `K` / `J`).
    ResizeFrame(crate::annotate::Dir),
    /// Switch the red pen's frame between a box and an ellipse (`o`).
    ToggleShape,
    /// Put the red pen's frame down, or end its note (`Enter`); with no
    /// frame out, save and send like [`Command::AnnotateSave`].
    AnnotateConfirm,
    /// Save the marked-up image and send it to the agent (`s`).
    AnnotateSave,
    /// Take back every mark of the red pen (`U`).
    AnnotateClear,
    /// Leave the red pen, throwing away what was drawn (`y` when asked).
    DiscardAnnotation,
    /// The mouse button went down on a cell of the image (red pen).
    PenDown { col: u16, row: u16 },
    /// The mouse moved with the button down (red pen).
    PenDrag { col: u16, row: u16 },
    /// The mouse button went up (red pen).
    PenUp,
    /// A click on a file list: make that pane the active one and put the
    /// cursor on `row` (none: below the last entry).
    ClickPane { pane: PaneType, row: Option<usize> },
    /// A click on a row of the list of the current mode (`A`, `W`, `S`,
    /// `H`, `B`, `z`, `f`, `:`, `=`, the sort menu, the agent choice, the plan).
    SelectRow(usize),
    /// The mouse wheel over a file list: move that pane's cursor `rows`
    /// down or up, without making it the active one.
    ScrollPane {
        pane: PaneType,
        rows: usize,
        down: bool,
    },
}

impl Command {
    /// Apply a numeric prefix (`5j`) to commands that take a count.
    pub fn with_count(self, count: usize) -> Self {
        match self {
            Command::MoveDown(n) => Command::MoveDown(n.saturating_mul(count)),
            Command::MoveUp(n) => Command::MoveUp(n.saturating_mul(count)),
            Command::PageDown(n) => Command::PageDown(n.saturating_mul(count)),
            Command::PageUp(n) => Command::PageUp(n.saturating_mul(count)),
            Command::HalfPageDown(n) => Command::HalfPageDown(n.saturating_mul(count)),
            Command::HalfPageUp(n) => Command::HalfPageUp(n.saturating_mul(count)),
            Command::HistoryBack(n) => Command::HistoryBack(n.saturating_mul(count)),
            Command::HistoryForward(n) => Command::HistoryForward(n.saturating_mul(count)),
            other => other,
        }
    }
}

/// Status line text after `e` opened a document with the default app
/// instead of the editor.
pub const OPENED_WITH_DEFAULT_APP: Tr =
    Tr::new("Opened with the default app", "既定のアプリで開いた");

impl App {
    /// Carry out a command. Returns `Break` when kura should exit.
    ///
    /// Commands that make no sense in the current mode are ignored.
    ///
    /// This only hands the command to the function for its kind
    /// (`apply_moves`, `apply_files`, …): every arm for one command is in
    /// one of them, in the order they are tried.
    pub fn apply(&mut self, cmd: Command) -> ControlFlow<()> {
        // The approval screen of a plan takes its own keys only.
        // (`kura msg reveal` / `cd` are refused below while it is open.)
        if matches!(self.mode, Mode::Plan)
            && !matches!(cmd, Command::Reveal(_) | Command::ChangeDir(_))
        {
            self.apply_plan(cmd);
            return ControlFlow::Continue(());
        }
        // So does the red pen.
        if matches!(self.mode, Mode::Annotate { .. }) {
            self.apply_annotate(cmd);
            return ControlFlow::Continue(());
        }
        if self.refuse_here(&cmd) {
            return ControlFlow::Continue(());
        }
        match cmd {
            Command::Quit | Command::ConfirmQuit => return self.apply_quit(cmd),
            Command::MoveDown(_)
            | Command::MoveUp(_)
            | Command::PageDown(_)
            | Command::PageUp(_)
            | Command::HalfPageDown(_)
            | Command::HalfPageUp(_)
            | Command::GoTop
            | Command::GoBottom
            | Command::MoveLeft
            | Command::MoveRight
            | Command::NarrowPane
            | Command::WidenPane
            | Command::EqualPanes
            | Command::SetPaneRatio(_)
            | Command::ClickPane { .. }
            | Command::SelectRow(_)
            | Command::ScrollPane { .. } => self.apply_moves(cmd),
            Command::Open
            | Command::OpenExternal
            | Command::OpenEditor
            | Command::PlayVideo
            | Command::CommandMenu
            | Command::RunExternal(_) => self.apply_open(cmd),
            Command::Annotate
            | Command::ToggleFullscreen
            | Command::RotateRight
            | Command::RotateLeft
            | Command::ZoomIn
            | Command::ZoomOut
            | Command::ZoomReset
            | Command::PanLeft
            | Command::PanDown
            | Command::PanUp
            | Command::PanRight
            | Command::ToggleTextPreview
            | Command::ToggleMarkdown => self.apply_view(cmd),
            Command::ToggleMark
            | Command::MarkPattern
            | Command::UnmarkPattern
            | Command::Mask
            | Command::InvertMarks
            | Command::CompareDirs
            | Command::Compare(_)
            | Command::PatternCommit
            | Command::VisualStart => self.apply_marks(cmd),
            Command::Yank
            | Command::Paste
            | Command::CopyToOther
            | Command::MoveToOther
            | Command::CancelTask
            | Command::SyncFromOther
            | Command::SyncToOther
            | Command::Delete(_)
            | Command::ConfirmDelete
            | Command::ResolvePaste(_)
            | Command::ConfirmTransfer
            | Command::RenameStart
            | Command::RenameCommit
            | Command::BulkRename
            | Command::ConfirmBulkRename
            | Command::MakeDirStart
            | Command::MakeDirCommit
            | Command::Undo
            | Command::ConfirmUndo => self.apply_files(cmd),
            Command::CopyAtPaths
            | Command::CopyFiles
            | Command::CopyNames
            | Command::CopyNamesAs(_)
            | Command::SendConfirm
            | Command::SelectTextStart { .. }
            | Command::SelectTextTo { .. }
            | Command::SelectTextEnd => self.apply_copy(cmd),
            Command::OfferDrop(_)
            | Command::DragToPane { .. }
            | Command::DragHover(_)
            | Command::DropChoose(_)
            | Command::DropInto(_) => self.apply_drops(cmd),
            Command::SearchStart
            | Command::SearchNext
            | Command::SearchPrev
            | Command::SearchConfirm => self.apply_search(cmd),
            Command::SortMenu
            | Command::SortConfirm
            | Command::SortReverse
            | Command::ToggleGitFilter
            | Command::ToggleHidden
            | Command::ToggleIgnored
            | Command::ToggleColumns
            | Command::CountSizes
            | Command::Diff
            | Command::Refresh => self.apply_listing(cmd),
            Command::ToggleAgentChanges
            | Command::ToggleMyChanges
            | Command::TogglePrivate
            | Command::ToggleWorktrees
            | Command::ToggleHosts
            | Command::HistoryBack(_)
            | Command::HistoryForward(_)
            | Command::ToggleHistory
            | Command::ToggleBookmark
            | Command::ToggleBookmarks
            | Command::RemoveBookmark
            | Command::Zoxide
            | Command::Find
            | Command::Reveal(_)
            | Command::ChangeDir(_) => self.apply_places(cmd),
            Command::InsertChar(_)
            | Command::DeleteChar
            | Command::Back
            | Command::Help
            | Command::ReloadConfig
            | Command::ConfirmReload
            | Command::ConfirmAskEdit => self.apply_prompt(cmd),
            // Keys of the plan's approval screen and of the red pen: taken
            // above, nothing in another mode.
            Command::ConfirmPlan
            | Command::ResizeFrame(_)
            | Command::ToggleShape
            | Command::AnnotateConfirm
            | Command::AnnotateSave
            | Command::AnnotateClear
            | Command::DiscardAnnotation
            | Command::PenDown { .. }
            | Command::PenDrag { .. }
            | Command::PenUp => {}
        }
        ControlFlow::Continue(())
    }

    /// Say why `cmd` cannot work where the cursor is: inside an archive,
    /// on an ssh host. Whether it was refused.
    fn refuse_here(&mut self, cmd: &Command) -> bool {
        let filer = matches!(self.mode, Mode::Filer);
        let local = self.current_pane().local_dir().is_some();
        let in_archive = self.current_pane().location.archive().is_some();
        let both_local = self.left.local_dir().is_some() && self.right.local_dir().is_some();
        match cmd {
            // `Y` to Claude Code (#25): local files only, said as such.
            Command::CopyAtPaths
                if filer
                    && !local
                    && self.agent.claude_ide_route() == crate::claude_ide::Route::Ide =>
            {
                self.notify_error(crate::claude_ide::LOCAL_ONLY);
            }
            // Inside an archive (#204): read-only, and its files are not
            // files on the disk that a program could open.
            Command::Delete(_)
            | Command::RenameStart
            | Command::BulkRename
            | Command::MakeDirStart
            | Command::MoveToOther
            | Command::Paste
                if filer && in_archive =>
            {
                self.notify_error(crate::archive_fs::READ_ONLY);
            }
            Command::OpenExternal
            | Command::OpenEditor
            | Command::PlayVideo
            | Command::CopyAtPaths
            | Command::CopyFiles
            | Command::ToggleWorktrees
            | Command::Find
            | Command::CommandMenu
            | Command::RunExternal(_)
                if (filer || matches!(self.mode, Mode::Preview)) && in_archive =>
            {
                self.notify_info(crate::archive_fs::NOT_INSIDE);
            }
            Command::ToggleBookmark if filer && in_archive => {
                self.notify_info(crate::archive_fs::NOT_BOOKMARKED);
            }
            // Features that work on local files only (`x` uses the OS trash).
            Command::OpenEditor
            | Command::CopyAtPaths
            | Command::CopyFiles
            | Command::ToggleWorktrees
            | Command::Find
                if filer && !local =>
            {
                self.notify_info(LOCAL_ONLY);
            }
            Command::OpenExternal if (filer || matches!(self.mode, Mode::Preview)) && !local => {
                self.notify_info(LOCAL_ONLY);
            }
            Command::Diff if filer && !both_local => self.notify_info(LOCAL_ONLY),
            _ => return false,
        }
        true
    }

    /// Carry out a command sent from outside (`kura msg`) and tell the
    /// sender how it went: the error shown in the status line, if any.
    /// Like a key press, it replaces the status message. Such commands
    /// never quit kura.
    pub fn apply_external(&mut self, cmd: Command) -> Result<(), String> {
        self.message = None;
        let _ = self.apply_from(Origin::Agent, cmd);
        match &self.message {
            Some(m) if m.level == crate::app::MessageLevel::Error => Err(m.en.clone()),
            _ => Ok(()),
        }
    }

    /// Carry out a command from `origin`. A command from an AI is first
    /// checked by the AI guard ([`crate::guard`]) and logged; a refused
    /// one is not carried out and the reason (which never names the
    /// place) goes to the status line.
    pub fn apply_from(&mut self, origin: Origin, cmd: Command) -> ControlFlow<()> {
        match origin {
            Origin::User => {
                let before = self.local_dirs();
                let flow = self.apply(cmd);
                self.zoxide_add_moves(&before);
                flow
            }
            Origin::Agent => match self.authorize_agent(cmd) {
                Ok(cmd) => {
                    // What it does to files is logged as the AI's.
                    let by = std::mem::replace(&mut self.journal.by, "agent");
                    let flow = self.apply(cmd);
                    self.journal.by = by;
                    flow
                }
                Err(text) => {
                    self.notify_error(text);
                    ControlFlow::Continue(())
                }
            },
        }
    }

    /// Check a command from an AI against [`crate::app::AiGuard::policy`]
    /// and log it. On success, the command to run, with the checked
    /// (resolved) path.
    fn authorize_agent(&mut self, cmd: Command) -> Result<Command, crate::i18n::Text> {
        let (op, path) = match &cmd {
            Command::Reveal(p) => ("reveal", p.clone()),
            Command::ChangeDir(p) => ("cd", p.clone()),
            // Nothing else comes from an AI yet; refuse what is not checked.
            _ => {
                let refused = Err(crate::guard::Refusal::Unresolvable);
                let _ = self.guard.record("other", Path::new(""), &refused);
                return Err(crate::i18n::Tr::new(
                    "AI guard refused the request: not an operation AI may use",
                    "AI ガードが依頼を拒否: AI が使える操作ではない",
                )
                .into());
            }
        };
        let result = self.guard.policy.check_local(&path).and_then(|r| {
            // `reveal` lists the folder the entry is in: it must be allowed too.
            match (&cmd, r.apparent.parent()) {
                (Command::Reveal(_), Some(parent)) if !self.guard.policy.allowed(parent) => {
                    Err(crate::guard::Refusal::Outside)
                }
                (Command::Reveal(_), None) => Err(crate::guard::Refusal::Outside),
                _ => Ok(r),
            }
        });
        let logged = self.guard.record(
            op,
            &path,
            &result.as_ref().map(|_| ()).map_err(Clone::clone),
        );
        if let (Ok(_), Err(e)) = (&result, logged) {
            // Nothing from an AI runs unrecorded.
            return Err(crate::i18n::tt!(
                "AI guard refused {op}: cannot write the AI log ({e})",
                "AI ガードが {op} を拒否: AI のログを書けない ({e})"
            ));
        }
        match result {
            Ok(r) => Ok(match cmd {
                Command::Reveal(_) => Command::Reveal(r.apparent),
                _ => Command::ChangeDir(r.real),
            }),
            Err(refusal) => Err(refusal.message(op)),
        }
    }

    /// Get back to the file list for a command sent from outside
    /// (`kura msg`). Views and menus are closed; a prompt or dialog that
    /// holds the user's input is kept and the command is refused.
    pub(crate) fn leave_for_external(&mut self, what: &str) -> bool {
        match self.mode {
            // What was typed to find a file is the user's input.
            Mode::Dirs {
                kind: crate::history::DirListKind::Find,
                ..
            } => self.refuse_external(what),
            Mode::Filer => true,
            Mode::Preview => {
                self.close_preview();
                true
            }
            Mode::Viewer { .. }
            | Mode::Sort { .. }
            | Mode::Compare { .. }
            | Mode::Visual { .. }
            | Mode::Changes { .. }
            | Mode::MyChanges { .. }
            | Mode::Hosts { .. }
            | Mode::Dirs { .. }
            | Mode::Commands { .. } => {
                self.mode = Mode::Filer;
                true
            }
            Mode::Worktrees { .. } => {
                self.forget_worktree_agents();
                self.mode = Mode::Filer;
                true
            }
            Mode::Help { .. } => {
                self.close_help();
                self.leave_for_external(what)
            }
            Mode::Search { .. }
            | Mode::Rename { .. }
            | Mode::MakeDir { .. }
            | Mode::Pattern { .. }
            | Mode::ConfirmDelete { .. }
            | Mode::PasteConflict { .. }
            | Mode::ConfirmTransfer { .. }
            | Mode::Drop { .. }
            | Mode::CopyNames { .. }
            | Mode::ConfirmReload { .. }
            | Mode::ConfirmQuit { .. }
            | Mode::SendTarget { .. }
            | Mode::Plan
            | Mode::Annotate { .. }
            | Mode::ConfirmUndo { .. }
            | Mode::ConfirmBulkRename { .. }
            | Mode::AskEdit => self.refuse_external(what),
        }
    }

    /// A prompt or dialog is open: say that `what` has to wait.
    fn refuse_external(&mut self, what: &str) -> bool {
        self.notify_error(tt!(
            "Cannot {what}: finish the current prompt first",
            "{what} できない: 先に入力を終える"
        ));
        false
    }
}

impl crate::app::AiGuard {
    /// Append a request from an AI to [`crate::app::AiGuard::log`] (nothing
    /// without one). The error says why the log could not be written.
    pub(crate) fn record(
        &mut self,
        op: &str,
        path: &Path,
        result: &Result<(), crate::guard::Refusal>,
    ) -> Result<(), String> {
        if let Err(r) = result {
            // For `kura msg` to say why ([`crate::ipc::Failure`]).
            self.last_refusal = Some(r.reason());
        }
        let Some(log) = &self.log else {
            return Ok(());
        };
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let line = crate::guard::log_line(
            &crate::guard::utc_timestamp(secs),
            op,
            &path.to_string_lossy(),
            result,
        );
        crate::guard::append_log(log, &line).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests;
