//! Commands: every user-visible operation as a value.
//!
//! `input.rs` turns key presses into [`Command`]s; [`App::apply`] carries
//! them out. Keeping the two apart lets key bindings, IPC and tests drive
//! the same operations without a terminal.

use crate::i18n::{tf, tt, Tr};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use crate::actions::{
    copy_selection, delete_items, paste, rename_selected, resolve_paste_conflict, target_paths,
    toggle_mark, transfer_to_other_pane,
};
use crate::app::{
    fs_error_message, listed, media_flags, media_origin, prefetch_paths, App, Pane, LOCAL_ONLY,
};
use crate::compare::CompareBy;
use crate::copy_names::CopyAs;
use crate::delete_confirm::DeleteKind;
use crate::diff;
use crate::drop::{DropChoice, DropFrom, DropOffer};
use crate::fs_utils::{
    apply_sort, find_match_by, SearchFrom, DIRS_FIRST_ROW, REVERSE_ROW, SORT_MENU_ROWS,
    SORT_OPTIONS,
};
use crate::guard::Origin;
use crate::media::opens_in_default_app;
use crate::mode::{Mode, PaneType, PatternKind};
use crate::paste::ConflictChoice;
use crate::pattern::Pattern;
use crate::preview::{prefetch_around, step_media, ZoomStop};
use crate::text_view::{self, TextDoc};
use crate::zoom::{Pan, Zoom};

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
    /// `H`, `B`, `z`, `:`, `=`, the sort menu, the agent choice, the plan).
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

    /// The cursor, the pages and the widths of the panes.
    fn apply_moves(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        match cmd {
            Command::MoveDown(n) => self.move_by(n, true),
            Command::MoveUp(n) => self.move_by(n, false),
            Command::NarrowPane | Command::WidenPane => {
                // The left pane's share grows when the right one narrows.
                let grow_left =
                    matches!(cmd, Command::WidenPane) == (self.active == PaneType::Left);
                self.pane_ratio = crate::mouse::clamp_ratio(if grow_left {
                    self.pane_ratio.saturating_add(crate::mouse::RATIO_STEP)
                } else {
                    self.pane_ratio.saturating_sub(crate::mouse::RATIO_STEP)
                });
            }
            Command::EqualPanes => self.pane_ratio = crate::mouse::EQUAL_RATIO,
            Command::SetPaneRatio(ratio) => self.pane_ratio = crate::mouse::clamp_ratio(ratio),
            Command::ClickPane { pane, row } if filer => {
                if self.active != pane {
                    self.switch_pane();
                }
                if let Some(row) = row {
                    let pane = self.current_pane_mut();
                    pane.selected = row.min(pane.items.len().saturating_sub(1));
                }
            }
            Command::SelectRow(row) => self.select_row(row),
            Command::ScrollPane { pane, rows, down } if filer => {
                if self.active == pane {
                    self.move_by(rows, down);
                } else {
                    let pane = match pane {
                        PaneType::Left => &mut self.left,
                        PaneType::Right => &mut self.right,
                    };
                    let last = pane.items.len().saturating_sub(1);
                    pane.selected = if down {
                        pane.selected.saturating_add(rows).min(last)
                    } else {
                        pane.selected.saturating_sub(rows)
                    };
                }
            }
            Command::PageDown(n) if matches!(self.mode, Mode::Preview) => {
                self.preview_page(n, true);
            }
            Command::PageUp(n) if matches!(self.mode, Mode::Preview) => self.preview_page(n, false),
            Command::PageDown(n) => self.scroll_pages(n, false, true),
            Command::PageUp(n) => self.scroll_pages(n, false, false),
            Command::HalfPageDown(n) => self.scroll_pages(n, true, true),
            Command::HalfPageUp(n) => self.scroll_pages(n, true, false),
            Command::GoTop => match &mut self.mode {
                Mode::Filer => self.current_pane_mut().selected = 0,
                Mode::Changes { selected, .. } => *selected = 0,
                Mode::MyChanges { selected, .. } => *selected = 0,
                Mode::Worktrees { selected, .. } => *selected = 0,
                Mode::Hosts { selected, .. } => *selected = 0,
                Mode::Dirs { selected, .. } => *selected = 0,
                Mode::Commands { selected } => *selected = 0,
                Mode::Compare { selected } => *selected = 0,
                Mode::Drop { selected, .. } | Mode::CopyNames { selected, .. } => *selected = 0,
                Mode::Help { selected, .. } => *selected = 0,
                Mode::Viewer { offset, at_end, .. } => {
                    *offset = 0;
                    *at_end = false;
                }
                Mode::Preview => self.preview_to_end(false),
                _ => {}
            },
            Command::GoBottom => match &mut self.mode {
                Mode::Filer => {
                    let pane = self.current_pane_mut();
                    pane.selected = pane.items.len().saturating_sub(1);
                }
                Mode::Changes { .. } => self.select_change(usize::MAX),
                Mode::MyChanges { items, selected } => *selected = items.len().saturating_sub(1),
                Mode::Worktrees { .. } => self.move_worktree_cursor(usize::MAX, true),
                Mode::Hosts { .. } => self.move_host_cursor(usize::MAX, true),
                Mode::Dirs { .. } => self.move_dir_cursor(usize::MAX, true),
                Mode::Commands { .. } => self.move_external_cursor(usize::MAX, true),
                Mode::Help { selected, rows, .. } => *selected = rows.len().saturating_sub(1),
                Mode::Compare { selected } => *selected = CompareBy::ALL.len() - 1,
                Mode::Drop { offer, selected } => *selected = offer.choices().len() - 1,
                Mode::CopyNames { selected, .. } => *selected = CopyAs::ROWS - 1,
                Mode::Preview => self.preview_to_end(true),
                Mode::Viewer {
                    offset,
                    doc,
                    at_end,
                    ..
                } => {
                    *at_end = true;
                    // The last wrapped row at the bottom of the screen; the
                    // draw limits the offset when the size is not known yet.
                    *offset = match self.viewer_size {
                        Some((w, h)) => text_view::max_offset(doc, w, h),
                        None => usize::MAX,
                    };
                }
                _ => {}
            },
            Command::MoveLeft if filer => match self.active {
                PaneType::Left => self.on_left(),
                PaneType::Right => self.switch_pane(),
            },
            Command::MoveRight if filer => match self.active {
                PaneType::Left => self.switch_pane(),
                PaneType::Right => self.on_left(),
            },
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// Opening what is under the cursor: in kura, in a program, from a menu.
    fn apply_open(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        let changes = matches!(self.mode, Mode::Changes { .. });
        let mine = matches!(self.mode, Mode::MyChanges { .. });
        let worktrees = matches!(self.mode, Mode::Worktrees { .. });
        let hosts = matches!(self.mode, Mode::Hosts { .. });
        let dirs = matches!(self.mode, Mode::Dirs { .. });
        let commands = matches!(self.mode, Mode::Commands { .. });
        let compare = matches!(self.mode, Mode::Compare { .. });
        match cmd {
            Command::Open if filer => self.open_selected(),
            Command::Open if changes => self.jump_to_change(),
            Command::Open if mine => self.jump_to_my_change(),
            Command::Open if worktrees => self.open_selected_worktree(),
            Command::Open if hosts => self.open_selected_host(),
            Command::Open if dirs => self.open_selected_dir(),
            Command::Open if commands => self.run_selected_external(),
            Command::Open if compare => {
                if let Mode::Compare { selected } = std::mem::replace(&mut self.mode, Mode::Filer) {
                    if let Some(&by) = CompareBy::ALL.get(selected) {
                        self.compare_dirs(by, Origin::User);
                    }
                }
            }
            Command::OpenExternal if filer || matches!(self.mode, Mode::Preview) => {
                if let Some(p) = self.selected_path() {
                    if let Err(e) = (self.open_external)(&p) {
                        self.notify_error(fs_error_message(&e, &p));
                    }
                }
            }
            Command::PlayVideo if filer || matches!(self.mode, Mode::Preview) => {
                self.play_selected();
            }
            Command::OpenEditor if filer => self.edit_selected(),
            Command::OpenEditor if changes => self.edit_change(),
            Command::Open if matches!(self.mode, Mode::CopyNames { .. }) => {
                self.choose_copy_names_row();
            }
            Command::Open if matches!(self.mode, Mode::Drop { .. }) => {
                if let Mode::Drop { offer, selected } = &self.mode {
                    let choices = offer.choices();
                    let choice = choices[(*selected).min(choices.len() - 1)];
                    crate::actions::choose_drop(self, choice);
                }
            }
            Command::CommandMenu if filer => self.open_externals(),
            Command::CommandMenu if commands => self.mode = Mode::Filer,
            Command::RunExternal(i) if filer => self.run_external(Origin::User, i),
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// The preview and the viewer: zoom, turn, pan, the red pen, Markdown.
    fn apply_view(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        match cmd {
            Command::Annotate if matches!(self.mode, Mode::Preview) => self.start_annotation(),
            Command::ToggleFullscreen if matches!(self.mode, Mode::Preview) => {
                self.toggle_fullscreen();
            }
            Command::RotateRight if matches!(self.mode, Mode::Preview) => self.rotate_preview(true),
            Command::RotateLeft if matches!(self.mode, Mode::Preview) => self.rotate_preview(false),
            Command::ZoomIn if matches!(self.mode, Mode::Preview) => {
                let done = self.preview.zoom_in();
                self.zoomed(done);
            }
            Command::ZoomOut if matches!(self.mode, Mode::Preview) => {
                let done = self.preview.zoom_out();
                self.zoomed(done);
            }
            Command::ZoomReset if matches!(self.mode, Mode::Preview) => {
                if self.preview.zoom_reset() {
                    self.notify_info(Tr::new("Whole image", "全体を表示"));
                }
            }
            Command::PanLeft if matches!(self.mode, Mode::Preview) => self.pan_preview(Pan::Left),
            Command::PanDown if matches!(self.mode, Mode::Preview) => self.pan_preview(Pan::Down),
            Command::PanUp if matches!(self.mode, Mode::Preview) => self.pan_preview(Pan::Up),
            Command::PanRight if matches!(self.mode, Mode::Preview) => self.pan_preview(Pan::Right),
            Command::ToggleTextPreview if filer => self.toggle_text_preview(),
            Command::ToggleMarkdown => self.toggle_markdown(),
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// Marks: one entry, by pattern, by comparing the folders, a range.
    fn apply_marks(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        let compare = matches!(self.mode, Mode::Compare { .. });
        match cmd {
            Command::ToggleMark if filer => toggle_mark(self.current_pane_mut()),
            Command::MarkPattern if filer => self.start_pattern(PatternKind::Mark),
            Command::UnmarkPattern if filer => self.start_pattern(PatternKind::Unmark),
            Command::Mask if filer => self.start_pattern(PatternKind::Mask),
            Command::InvertMarks if filer => self.invert_marks(),
            // The preview hides the other pane, whose marks would change.
            Command::CompareDirs | Command::Compare(_) if filer && self.text_preview.is_some() => {
                self.notify_info(Tr::new("Close the preview first", "先にプレビューを閉じる"));
            }
            Command::CompareDirs if filer => self.mode = Mode::Compare { selected: 0 },
            Command::CompareDirs if compare => self.mode = Mode::Filer,
            Command::Compare(by) if filer || compare => {
                self.mode = Mode::Filer;
                self.compare_dirs(by, Origin::User);
            }
            Command::PatternCommit => {
                if let Mode::Pattern { kind, buffer } = &mut self.mode {
                    let (kind, text) = (*kind, std::mem::take(buffer));
                    self.mode = Mode::Filer;
                    self.apply_pattern(kind, &text);
                }
            }
            Command::VisualStart if filer => {
                if let Some(anchor) = self.selected_path() {
                    self.mode = Mode::Visual { anchor };
                    self.update_visual_marks();
                }
            }
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// What changes files: copy, move, delete, rename, new folder, undo.
    fn apply_files(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        let local = self.current_pane().local_dir().is_some();
        match cmd {
            Command::Yank if filer => copy_selection(self),
            Command::Paste if filer => paste(self),
            Command::CopyToOther if filer => transfer_to_other_pane(self, false),
            Command::MoveToOther if filer => transfer_to_other_pane(self, true),
            Command::CancelTask if filer => self.cancel_task(),
            Command::SyncFromOther if filer => self.sync_panes(false),
            Command::SyncToOther if filer => self.sync_panes(true),
            Command::Delete(kind) if filer => {
                // An ssh host has no Trash: `x` asks like `X` there.
                let kind = if local { kind } else { DeleteKind::Permanent };
                let items = target_paths(self);
                if !items.is_empty() && !crate::actions::refuse_busy(self, &items, true) {
                    self.mode = Mode::ConfirmDelete { items, kind };
                }
            }
            Command::ConfirmDelete => {
                if let Mode::ConfirmDelete { items, kind } = &mut self.mode {
                    let to_delete = std::mem::take(items);
                    let kind = *kind;
                    self.mode = Mode::Filer;
                    delete_items(self, &to_delete, kind);
                }
            }
            Command::ResolvePaste(choice) => resolve_paste_conflict(self, choice),
            Command::ConfirmTransfer => crate::actions::confirm_transfer(self, false),
            Command::RenameStart if filer => {
                let busy = self.selected_path().into_iter().collect::<Vec<_>>();
                if crate::actions::refuse_busy(self, &busy, true) {
                    return;
                }
                let pane = self.current_pane();
                if let Some(entry) = pane.items.get(pane.selected) {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    self.mode = Mode::Rename {
                        original: name.clone(),
                        buffer: name,
                    };
                }
            }
            Command::RenameCommit => {
                if let Mode::Rename { buffer, .. } = &mut self.mode {
                    let new_name = std::mem::take(buffer);
                    self.mode = Mode::Filer;
                    rename_selected(self, &new_name);
                }
            }
            Command::BulkRename if filer => {
                // The names of the folder are edited: none may be in use.
                let dir = vec![self.current_pane().current_dir().to_path_buf()];
                if !crate::actions::refuse_busy(self, &dir, true) {
                    self.start_bulk_rename();
                }
            }
            Command::ConfirmBulkRename => self.confirm_bulk_rename(),
            // What undo checks may be changing meanwhile.
            // Errors: an info would be hidden by the copy's progress.
            Command::Undo if filer && self.tasks.active() => {
                self.notify_error(self.tasks.wait_text());
            }
            Command::ConfirmUndo
                if matches!(self.mode, Mode::ConfirmUndo { .. }) && self.tasks.active() =>
            {
                self.mode = Mode::Filer;
                self.notify_error(self.tasks.wait_text());
            }
            Command::Undo if filer => match self.undo.last() {
                Some(record) => {
                    self.mode = Mode::ConfirmUndo {
                        question: record.question(),
                    }
                }
                None => self.notify_info(Tr::new("Nothing to undo", "取り消すものがない")),
            },
            Command::ConfirmUndo if matches!(self.mode, Mode::ConfirmUndo { .. }) => {
                self.mode = Mode::Filer;
                if let Some((ok, text)) = self.undo_last() {
                    let _ = self.refresh_panes(true, true);
                    if ok {
                        self.notify_info(text);
                    } else {
                        self.notify_error(text);
                    }
                }
            }
            Command::MakeDirStart if filer => self.start_make_dir(),
            Command::MakeDirCommit => {
                if let Mode::MakeDir { buffer } = &mut self.mode {
                    let name = std::mem::take(buffer);
                    self.mode = Mode::Filer;
                    self.make_dir(&name);
                }
            }
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// What is handed over as text: to the agent, to the clipboard.
    fn apply_copy(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        let changes = matches!(self.mode, Mode::Changes { .. });
        match cmd {
            Command::CopyAtPaths if filer || changes => crate::ade::send_at_paths(self),
            Command::CopyFiles if filer => self.copy_files_to_clipboard(),
            Command::CopyNames if filer => self.open_copy_names(),
            Command::CopyNamesAs(how) => self.choose_copy_names(Some(how)),
            Command::SendConfirm => crate::ade::confirm_send_target(self),
            Command::SelectTextStart { col, row } => self.select_text_start(col, row),
            Command::SelectTextTo { col, row } => self.select_text_to(col, row),
            Command::SelectTextEnd => self.select_text_end(),
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// Files dropped on kura and dragged between the panes.
    fn apply_drops(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        match cmd {
            Command::OfferDrop(paths) if filer && !paths.is_empty() => {
                self.drag_hover = None;
                let to = self.active;
                self.mode = Mode::Drop {
                    offer: DropOffer {
                        paths,
                        from: DropFrom::Outside,
                        to,
                    },
                    selected: 0,
                };
            }
            Command::DragToPane { from } if filer => {
                self.drag_hover = None;
                // The preview hides the other pane, the destination.
                if self.text_preview.is_some() {
                    return;
                }
                if self.active != from {
                    self.switch_pane();
                }
                let paths = target_paths(self);
                if !paths.is_empty() {
                    let to = match from {
                        PaneType::Left => PaneType::Right,
                        PaneType::Right => PaneType::Left,
                    };
                    self.mode = Mode::Drop {
                        offer: DropOffer {
                            paths,
                            from: DropFrom::Pane(from),
                            to,
                        },
                        selected: 0,
                    };
                }
            }
            Command::DragToPane { .. } => self.drag_hover = None,
            Command::DragHover(pane) => self.drag_hover = pane.filter(|_| filer),
            Command::DropChoose(choice) => {
                // A key for a row this menu does not show does nothing.
                let shown = match &self.mode {
                    Mode::Drop { offer, .. } => offer.choices().contains(&choice),
                    _ => false,
                };
                if shown {
                    crate::actions::choose_drop(self, choice);
                }
            }
            Command::DropInto(pane) => {
                // The text preview hides the other pane.
                let hidden = self.text_preview.is_some() && pane != self.active;
                if let Mode::Drop { offer, .. } = &mut self.mode {
                    if offer.from == DropFrom::Outside && !hidden {
                        offer.to = pane;
                    }
                }
            }
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// Search in the file list.
    fn apply_search(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        match cmd {
            Command::SearchStart if filer => {
                self.mode = Mode::Search {
                    query: String::new(),
                };
                // Load cmigemo's dictionary while the query is typed.
                if has_japanese(&entry_names(self.current_pane())) {
                    if let Some(note) = self.migemo.warm_up() {
                        self.notify_error(note);
                    }
                }
            }
            Command::SearchNext if filer => self.repeat_search(SearchFrom::Next),
            Command::SearchPrev if filer => self.repeat_search(SearchFrom::Prev),
            Command::SearchNext => self.search_step(SearchFrom::Next),
            Command::SearchConfirm => {
                if matches!(self.mode, Mode::Search { .. }) {
                    self.end_search();
                    self.open_selected();
                }
            }
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// How the list is shown: sort, filters, columns, sizes, diff, refresh.
    fn apply_listing(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        let changes = matches!(self.mode, Mode::Changes { .. });
        let mine = matches!(self.mode, Mode::MyChanges { .. });
        let worktrees = matches!(self.mode, Mode::Worktrees { .. });
        match cmd {
            Command::SortMenu if filer => self.mode = Mode::Sort { selected: 0 },
            Command::ToggleGitFilter if filer => self.toggle_git_filter(),
            Command::ToggleHidden if filer => self.toggle_hidden(),
            Command::ToggleIgnored if filer => self.toggle_ignored(),
            Command::ToggleColumns if filer => self.toggle_columns(),
            Command::CountSizes if filer => self.count_sizes(),
            // The preview hides the other pane's cursor, so diffing against
            // it would be a surprise.
            Command::Diff if filer && self.text_preview.is_some() => {
                self.notify_info(Tr::new("Close the preview first", "先にプレビューを閉じる"));
            }
            Command::Diff if filer => self.show_diff(),
            Command::Refresh if filer => self.refresh_all(),
            Command::Refresh if changes => {
                self.reload_agent_changes();
                self.refresh_all();
            }
            Command::Refresh if mine => self.reload_my_changes(),
            Command::Refresh if worktrees => self.reload_worktrees(),
            Command::SortConfirm => {
                if let Mode::Sort { selected } = self.mode {
                    self.mode = Mode::Filer;
                    let pane = self.current_pane_mut();
                    if selected == DIRS_FIRST_ROW {
                        pane.dirs_first = !pane.dirs_first;
                        pane.resort();
                    } else if selected == REVERSE_ROW {
                        pane.reverse = !pane.reverse;
                        pane.resort();
                    } else if let Some(&(by, _)) = SORT_OPTIONS.get(selected) {
                        apply_sort(pane, by);
                    }
                }
            }
            Command::SortReverse => {
                if matches!(self.mode, Mode::Sort { .. }) {
                    self.mode = Mode::Filer;
                    let pane = self.current_pane_mut();
                    pane.reverse = !pane.reverse;
                    pane.resort();
                }
            }
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// Other places: the lists that lead there, history, bookmarks, `kura msg`.
    fn apply_places(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        let changes = matches!(self.mode, Mode::Changes { .. });
        let mine = matches!(self.mode, Mode::MyChanges { .. });
        let worktrees = matches!(self.mode, Mode::Worktrees { .. });
        let hosts = matches!(self.mode, Mode::Hosts { .. });
        let dirs = matches!(self.mode, Mode::Dirs { .. });
        match cmd {
            Command::ToggleAgentChanges if filer || mine => self.open_agent_changes(),
            Command::ToggleAgentChanges if changes => self.mode = Mode::Filer,
            Command::ToggleMyChanges if changes => self.open_my_changes(),
            Command::ToggleMyChanges if mine => self.open_agent_changes(),
            Command::TogglePrivate if mine => self.toggle_private(),
            Command::ToggleWorktrees if filer => self.open_worktrees(),
            Command::ToggleWorktrees if worktrees => self.mode = Mode::Filer,
            Command::ToggleHosts if filer => self.open_hosts(),
            Command::ToggleHosts if hosts => self.mode = Mode::Filer,
            Command::HistoryBack(n) if filer => self.history_step(n, true),
            Command::HistoryForward(n) if filer => self.history_step(n, false),
            Command::ToggleHistory if filer => self.open_history(),
            Command::ToggleHistory if dirs => self.mode = Mode::Filer,
            Command::ToggleBookmark if filer => self.toggle_bookmark(),
            Command::ToggleBookmarks if filer => self.open_bookmarks(),
            Command::ToggleBookmarks if dirs => self.mode = Mode::Filer,
            Command::RemoveBookmark if dirs => self.remove_selected_bookmark(),
            Command::Zoxide if filer => self.open_zoxide(),
            // Sent from outside (`kura msg`); refused (with a message) while
            // a prompt or dialog is open.
            Command::Reveal(path) if self.leave_for_external("reveal") => {
                self.reveal(&path);
            }
            Command::ChangeDir(path) if self.leave_for_external("cd") => self.change_dir_to(&path),
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// Prompts and dialogs: typing, going back, help, reloading the settings.
    fn apply_prompt(&mut self, cmd: Command) {
        let filer = matches!(self.mode, Mode::Filer);
        match cmd {
            Command::ReloadConfig if filer => self.reload_config(),
            Command::ConfirmReload => self.confirm_reload(),
            Command::ConfirmAskEdit => self.confirm_ask_edit(),
            Command::InsertChar(c) => match &mut self.mode {
                Mode::Search { query } => {
                    query.push(c);
                    self.search_step(SearchFrom::Here);
                }
                Mode::Rename { buffer, .. }
                | Mode::MakeDir { buffer }
                | Mode::Pattern { buffer, .. } => buffer.push(c),
                Mode::Dirs { .. } => self.zoxide_edit(Some(c)),
                _ => {}
            },
            Command::DeleteChar => match &mut self.mode {
                Mode::Search { query } => {
                    query.pop();
                    self.search_step(SearchFrom::Here);
                }
                Mode::Rename { buffer, .. }
                | Mode::MakeDir { buffer }
                | Mode::Pattern { buffer, .. } => {
                    buffer.pop();
                }
                Mode::Dirs { .. } => self.zoxide_edit(None),
                _ => {}
            },
            Command::Back => match self.mode {
                Mode::Filer => {}
                Mode::Preview => self.close_preview(),
                Mode::ConfirmDelete { .. } => {
                    self.mode = Mode::Filer;
                    self.notify_info(Tr::new("Delete cancelled", "削除をやめた"));
                }
                Mode::PasteConflict { .. } => resolve_paste_conflict(self, ConflictChoice::Cancel),
                Mode::ConfirmTransfer { .. } => crate::actions::confirm_transfer(self, true),
                Mode::Drop { .. } => crate::actions::choose_drop(self, DropChoice::Cancel),
                Mode::CopyNames { .. } => self.choose_copy_names(None),
                Mode::ConfirmReload { .. } => {
                    self.mode = Mode::Filer;
                    self.notify_info(crate::reload::NOT_RELOADED);
                }
                Mode::ConfirmUndo { .. } => {
                    self.mode = Mode::Filer;
                    self.notify_info(Tr::new("Not undone", "取り消さなかった"));
                }
                Mode::AskEdit => self.decline_ask_edit(),
                Mode::ConfirmBulkRename { .. } => {
                    self.mode = Mode::Filer;
                    self.notify_info(Tr::new("Rename cancelled", "名前の変更をやめた"));
                }
                Mode::Search { .. } => self.end_search(),
                Mode::SendTarget { .. } => {
                    if let Mode::SendTarget { back, .. } =
                        std::mem::replace(&mut self.mode, Mode::Filer)
                    {
                        self.mode = *back;
                    }
                }
                Mode::Help { .. } => self.close_help(),
                Mode::ConfirmQuit { .. } => {
                    if let Mode::ConfirmQuit { back, .. } =
                        std::mem::replace(&mut self.mode, Mode::Filer)
                    {
                        self.mode = *back;
                    }
                }
                _ => self.mode = Mode::Filer,
            },
            Command::Help => self.open_help(),
            // In a mode where the command does nothing.
            _ => {}
        }
    }

    /// `q`, and the answer to its question. `Break` when kura should exit.
    fn apply_quit(&mut self, cmd: Command) -> ControlFlow<()> {
        match cmd {
            Command::Quit if !matches!(self.mode, Mode::ConfirmQuit { .. }) => {
                if self.ask_before_quit() {
                    return ControlFlow::Break(());
                }
            }
            Command::Quit | Command::ConfirmQuit
                if matches!(self.mode, Mode::ConfirmQuit { .. }) =>
            {
                return ControlFlow::Break(())
            }
            _ => {}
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
                if filer && !local && self.claude_ide_route() == crate::claude_ide::Route::Ide =>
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

    /// Check a command from an AI against [`App::guard`] and log it. On
    /// success, the command to run, with the checked (resolved) path.
    fn authorize_agent(&mut self, cmd: Command) -> Result<Command, crate::i18n::Text> {
        let (op, path) = match &cmd {
            Command::Reveal(p) => ("reveal", p.clone()),
            Command::ChangeDir(p) => ("cd", p.clone()),
            // Nothing else comes from an AI yet; refuse what is not checked.
            _ => {
                let refused = Err(crate::guard::Refusal::Unresolvable);
                let _ = self.log_agent("other", Path::new(""), &refused);
                return Err(crate::i18n::Tr::new(
                    "AI guard refused the request: not an operation AI may use",
                    "AI ガードが依頼を拒否: AI が使える操作ではない",
                )
                .into());
            }
        };
        let result = self.guard.check_local(&path).and_then(|r| {
            // `reveal` lists the folder the entry is in: it must be allowed too.
            match (&cmd, r.apparent.parent()) {
                (Command::Reveal(_), Some(parent)) if !self.guard.allowed(parent) => {
                    Err(crate::guard::Refusal::Outside)
                }
                (Command::Reveal(_), None) => Err(crate::guard::Refusal::Outside),
                _ => Ok(r),
            }
        });
        let logged = self.log_agent(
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

    /// Append a request from an AI to [`App::ai_log`] (nothing without
    /// one). The error says why the log could not be written.
    pub(crate) fn log_agent(
        &mut self,
        op: &str,
        path: &Path,
        result: &Result<(), crate::guard::Refusal>,
    ) -> Result<(), String> {
        if let Err(r) = result {
            // For `kura msg` to say why ([`crate::ipc::Failure`]).
            self.last_refusal = Some(r.reason());
        }
        let Some(log) = &self.ai_log else {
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

    /// Get back to the file list for a command sent from outside
    /// (`kura msg`). Views and menus are closed; a prompt or dialog that
    /// holds the user's input is kept and the command is refused.
    pub(crate) fn leave_for_external(&mut self, what: &str) -> bool {
        match self.mode {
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
            | Mode::Worktrees { .. }
            | Mode::Hosts { .. }
            | Mode::Dirs { .. }
            | Mode::Commands { .. } => {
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
            | Mode::AskEdit => {
                self.notify_error(tt!(
                    "Cannot {what}: finish the current prompt first",
                    "{what} できない: 先に入力を終える"
                ));
                false
            }
        }
    }

    /// Open the pattern prompt for `kind`; the mask prompt starts with
    /// the mask in effect, to edit it.
    fn start_pattern(&mut self, kind: PatternKind) {
        let buffer = match kind {
            PatternKind::Mask => self
                .current_pane()
                .mask
                .as_ref()
                .map(|m| m.as_str().to_string())
                .unwrap_or_default(),
            PatternKind::Mark | PatternKind::Unmark => String::new(),
        };
        self.mode = Mode::Pattern { kind, buffer };
    }

    /// Carry out the pattern `text` typed for `kind` on the active pane.
    /// Marks act on the listed entries only, never on ones a filter hides,
    /// and on files only unless the pattern ends in `/` ([`Pattern`]).
    fn apply_pattern(&mut self, kind: PatternKind, text: &str) {
        let pattern = Pattern::parse(text);
        if kind == PatternKind::Mask {
            self.set_mask(pattern);
            return;
        }
        // Nothing typed: nothing to do.
        let Some(pattern) = pattern else {
            return;
        };
        let pane = self.current_pane_mut();
        let ignore_case = pane.ignores_case();
        let matching: Vec<PathBuf> = pane
            .items
            .iter()
            .filter(|e| pattern.matches(&e.file_name().to_string_lossy(), e.is_dir, ignore_case))
            .map(|e| e.path().to_path_buf())
            .collect();
        let n = matching.len();
        let p = pattern.as_str();
        if n == 0 {
            self.notify_info(tt!("No match: {p}", "合うものがない: {p}"));
            return;
        }
        let pane = self.current_pane_mut();
        if kind == PatternKind::Mark {
            pane.marked.extend(matching);
            self.notify_info(tt!("Marked {n} item(s)", "{n} 件に印を付けた"));
        } else {
            for path in &matching {
                pane.marked.remove(path);
            }
            self.notify_info(tt!("Unmarked {n} item(s)", "{n} 件の印を外した"));
        }
    }

    /// `*`: mark every listed entry that is not marked and unmark the rest.
    fn invert_marks(&mut self) {
        let pane = self.current_pane_mut();
        let listed: Vec<PathBuf> = pane.items.iter().map(|e| e.path().to_path_buf()).collect();
        for path in listed {
            if !pane.marked.remove(&path) {
                pane.marked.insert(path);
            }
        }
        let n = pane.marked_count();
        self.notify_info(tt!("{n} marked", "印は {n} 件"));
    }

    /// `=`: compare the folders of the two panes by `by` and mark what
    /// differs in both (the marks there before are dropped); see
    /// [`crate::compare`]. Contents are compared in local folders only,
    /// with the progress in the status line and `Esc` to stop.
    ///
    /// Asked by an AI (`origin`), the counts leave out the entries the AI
    /// guard keeps from it, so that they do not tell of names it may not
    /// see; the marks, for the user's screen, are the same.
    pub(crate) fn compare_dirs(&mut self, by: CompareBy, origin: Origin) {
        let local = self.left.local_dir().is_some() && self.right.local_dir().is_some();
        if by == CompareBy::Contents && !local {
            self.notify_info(Tr::new(
                "Contents are compared in local folders only",
                "中身はローカルのフォルダどうしでだけ比べられる",
            ));
            return;
        }
        let ignore_case = self.left.ignores_case() && self.right.ignores_case();
        let out = crate::compare::compare(&self.left.items, &self.right.items, by, ignore_case);
        if out.to_read.is_empty() {
            self.mark_compared(out, by, origin);
            return;
        }
        // Reading the files is a task ([`crate::task`]); the marks come
        // when it is done.
        let (left, right) = (self.left.location.clone(), self.right.location.clone());
        let written = [&left, &right]
            .into_iter()
            .find(|p| self.tasks.busy(p, false));
        if let Some(place) = written {
            let name = crate::actions::display_name(place.path());
            self.notify_error(tt!(
                "Busy: {name} is being copied, moved or deleted",
                "使用中: {name} はコピー・移動・削除の途中"
            ));
            return;
        }
        let (left_fs, right_fs) = (
            std::sync::Arc::clone(&self.left.fs),
            std::sync::Arc::clone(&self.right.fs),
        );
        let files = out.to_read.len();
        let touches = crate::task::Touches {
            reads: vec![left.clone(), right.clone()],
            writes: Vec::new(),
        };
        // Marks there before go, like any `=`; those set meanwhile stay.
        let before = (self.left.marked.clone(), self.right.marked.clone());
        let work: crate::task::Work = Box::new(move |progress| {
            let mut out = out;
            let res = crate::compare::compare_contents(&mut out, &*left_fs, &*right_fs, progress);
            crate::task::Outcome::Done(Box::new(move |app| {
                app.finish_compare(out, res, (left, right), files, before)
            }))
        });
        let task = self
            .tasks
            .task(crate::progress::Job::Compare, files, touches, work);
        self.queue_task(task);
    }

    /// Comparing contents is done: mark what differs, if both panes still
    /// show the folders compared.
    fn finish_compare(
        &mut self,
        out: crate::compare::Outcome,
        res: Result<(), crate::compare::ContentsError>,
        (left, right): (crate::vfs::Location, crate::vfs::Location),
        files: usize,
        before: (
            std::collections::HashSet<PathBuf>,
            std::collections::HashSet<PathBuf>,
        ),
    ) -> crate::task::Ended {
        match res {
            Ok(()) => {}
            Err(crate::compare::ContentsError::Cancelled) => {
                self.notify_info(Tr::new("Comparison cancelled", "比較をやめた"));
                return crate::task::Ended::new(true, 0, 0, 0);
            }
            Err(crate::compare::ContentsError::Failed(e, path)) => {
                self.notify_error(fs_error_message(&e, &path));
                return crate::task::Ended::new(false, 0, 1, 0);
            }
        }
        if self.left.location != left || self.right.location != right {
            self.notify_info(Tr::new(
                "Compared, but a pane went elsewhere meanwhile; nothing marked",
                "比べたが、その間にペインが移ったので印は付けない",
            ));
            return crate::task::Ended::new(false, files, 0, 0);
        }
        // Marks the user set while it ran stay: what differs is added.
        let meanwhile = |now: &std::collections::HashSet<PathBuf>,
                         then: &std::collections::HashSet<PathBuf>| {
            now.difference(then).cloned().collect::<Vec<_>>()
        };
        let mine_left = meanwhile(&self.left.marked, &before.0);
        let mine_right = meanwhile(&self.right.marked, &before.1);
        // `Origin::User`: contents are never compared for an AI (not in
        // `AI_ACTIONS`), so only the user starts this task. Were an AI to,
        // its counts would have to leave out what the guard hides, as
        // `mark_compared` does for the other comparisons.
        self.mark_compared(out, CompareBy::Contents, Origin::User);
        self.left.marked.extend(mine_left);
        self.right.marked.extend(mine_right);
        crate::task::Ended::new(false, files, 0, 0)
    }

    /// Mark what [`crate::compare`] found to differ in both panes and say
    /// how many.
    fn mark_compared(&mut self, mut out: crate::compare::Outcome, by: CompareBy, origin: Origin) {
        let ignore_case = self.left.ignores_case() && self.right.ignores_case();
        self.left.marked = out.left.iter().cloned().collect();
        self.right.marked = out.right.iter().cloned().collect();
        // Contents are never compared for an AI (not in `AI_ACTIONS`).
        if origin == Origin::Agent && by != CompareBy::Contents {
            let visible = |pane: &Pane| -> Vec<crate::vfs::Entry> {
                pane.items
                    .iter()
                    .filter(|e| {
                        let place = pane.location.with_path(e.path().to_path_buf());
                        self.guard.check(&place).is_ok()
                    })
                    .cloned()
                    .collect()
            };
            let (l, r) = (visible(&self.left), visible(&self.right));
            out = crate::compare::compare(&l, &r, by, ignore_case);
        }
        self.notify_info(out.summary(by));
    }

    /// `|`: list only the entries matching `mask` (and the folders) in
    /// the active pane, or all again with `None`.
    fn set_mask(&mut self, mask: Option<Pattern>) {
        let pane = self.current_pane_mut();
        if let Err(e) = pane.set_mask(mask) {
            let dir = pane.current_dir().to_path_buf();
            self.notify_error(fs_error_message(&e, &dir));
            return;
        }
        let text = match &pane.mask {
            Some(m) => {
                let p = m.as_str();
                tt!("Showing only {p} and the folders", "{p} とフォルダだけ表示")
            }
            None => Tr::new("Mask lifted", "絞り込みを解除").into(),
        };
        self.notify_info(text);
    }

    /// `q`: whether to quit now. With external commands still running in
    /// the background, the quit dialog opens instead.
    fn ask_before_quit(&mut self) -> bool {
        self.collect_external();
        self.collect_tasks();
        let running = self.jobs.running;
        let tasks = self.tasks.count();
        if running == 0 && tasks == 0 {
            return true;
        }
        let back = std::mem::replace(&mut self.mode, Mode::Filer);
        self.mode = Mode::ConfirmQuit {
            running,
            tasks,
            back: Box::new(back),
        };
        false
    }

    /// `?`: list the keys of the current mode, with the config file's
    /// changes. Dialogs and prompts have no key help.
    fn open_help(&mut self) {
        let Some(of) = crate::keymap::KeyMode::of(&self.mode) else {
            return;
        };
        let mut rows = crate::keymap::help_rows(of, &self.keymap);
        if of == crate::keymap::KeyMode::Filer {
            rows.extend(crate::external::help_rows(&self.externals));
        }
        let back = std::mem::replace(&mut self.mode, Mode::Filer);
        self.mode = Mode::Help {
            of,
            rows,
            selected: 0,
            back: Box::new(back),
        };
    }

    /// Leave the key help for the mode it was opened from.
    fn close_help(&mut self) {
        if let Mode::Help { back, .. } = std::mem::replace(&mut self.mode, Mode::Filer) {
            self.mode = *back;
        }
    }

    /// [`Command::Reveal`]: list the parent of `path` in the active pane
    /// and put the cursor on `path`. The marks are kept when the pane
    /// already shows that directory.
    /// Returns whether the pane shows the parent of `path` now.
    pub(crate) fn reveal(&mut self, path: &Path) -> bool {
        let Some(parent) = path.parent() else {
            // The root has no parent: show it instead.
            self.change_dir_to(path);
            return false;
        };
        if let Err(e) = path.symlink_metadata() {
            self.notify_error(fs_error_message(&e, path));
            return false;
        }
        let pane = self.current_pane_mut();
        if pane.local_dir() != Some(parent) {
            if let Err(e) = pane.change_dir_local(parent.to_path_buf()) {
                self.notify_error(fs_error_message(&e, parent));
                return false;
            }
        }
        let pane = self.current_pane_mut();
        match pane.items.iter().position(|e| e.path() == path) {
            Some(pos) => pane.selected = pos,
            None => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                self.notify_error(tt!(
                    "Hidden by a filter: {name}",
                    "表示の絞り込みで隠れている: {name}"
                ));
            }
        }
        true
    }

    /// [`Command::ChangeDir`]: move the active pane to the directory `path`.
    fn change_dir_to(&mut self, path: &Path) {
        let pane = self.current_pane_mut();
        if pane.local_dir() == Some(path) {
            return;
        }
        if let Err(e) = pane.change_dir_local(path.to_path_buf()) {
            self.notify_error(fs_error_message(&e, path));
        }
    }

    /// `MoveDown` / `MoveUp` in the current mode.
    /// [`Command::SelectRow`]: put the cursor of the current list on
    /// `row` (the last row if there are fewer).
    fn select_row(&mut self, row: usize) {
        match &mut self.mode {
            Mode::Changes { selected, .. }
            | Mode::MyChanges { selected, .. }
            | Mode::Worktrees { selected, .. }
            | Mode::Hosts { selected, .. }
            | Mode::Dirs { selected, .. }
            | Mode::Commands { selected }
            | Mode::Compare { selected }
            | Mode::Drop { selected, .. }
            | Mode::CopyNames { selected, .. }
            | Mode::Sort { selected }
            | Mode::SendTarget { selected, .. } => *selected = 0,
            _ => return,
        }
        self.move_by(row, true);
    }

    fn move_by(&mut self, n: usize, down: bool) {
        match &mut self.mode {
            Mode::Filer | Mode::Visual { .. } => {
                for _ in 0..n {
                    if down {
                        self.on_down();
                    } else {
                        self.on_up();
                    }
                }
                self.update_visual_marks();
            }
            Mode::Viewer {
                offset,
                doc,
                at_end,
                ..
            } => {
                *offset = if down {
                    offset.saturating_add(n)
                } else {
                    offset.saturating_sub(n)
                };
                if let Some((w, h)) = self.viewer_size {
                    *offset = text_view::clamp_offset(doc, w, h, *offset);
                }
                // At the end when one more row down would not move; only
                // counts the rows up to the screen (see `clamp_offset`).
                *at_end = down
                    && self.viewer_size.is_some_and(|(w, h)| {
                        text_view::clamp_offset(doc, w, h, offset.saturating_add(1)) == *offset
                    });
            }
            Mode::Preview => self.preview_step(n, down),
            Mode::Changes { .. } => self.move_change_cursor(n, down),
            Mode::MyChanges { items, selected } => {
                let last = items.len().saturating_sub(1);
                *selected = if down {
                    selected.saturating_add(n).min(last)
                } else {
                    selected.saturating_sub(n)
                };
            }
            Mode::Worktrees { .. } => self.move_worktree_cursor(n, down),
            Mode::Hosts { .. } => self.move_host_cursor(n, down),
            Mode::Dirs { .. } => self.move_dir_cursor(n, down),
            Mode::Commands { .. } => self.move_external_cursor(n, down),
            Mode::SendTarget {
                selected, targets, ..
            } => {
                let len = targets.len().max(1);
                for _ in 0..n {
                    *selected = if down {
                        (*selected + 1) % len
                    } else {
                        (*selected + len - 1) % len
                    };
                }
            }
            Mode::Help { selected, rows, .. } => {
                let last = rows.len().saturating_sub(1);
                *selected = if down {
                    selected.saturating_add(n).min(last)
                } else {
                    selected.saturating_sub(n)
                };
            }
            Mode::CopyNames { selected, .. } => {
                let last = CopyAs::ROWS - 1;
                *selected = if down {
                    selected.saturating_add(n).min(last)
                } else {
                    selected.saturating_sub(n)
                };
            }
            Mode::Drop { offer, selected } => {
                let last = offer.choices().len() - 1;
                *selected = if down {
                    selected.saturating_add(n).min(last)
                } else {
                    selected.saturating_sub(n)
                };
            }
            Mode::Compare { selected } => {
                let last = CompareBy::ALL.len() - 1;
                *selected = if down {
                    selected.saturating_add(n).min(last)
                } else {
                    selected.saturating_sub(n)
                };
            }
            Mode::Sort { selected } => {
                let len = SORT_MENU_ROWS;
                for _ in 0..n {
                    *selected = if down {
                        (*selected + 1) % len
                    } else {
                        (*selected + len - 1) % len
                    };
                }
            }
            _ => {}
        }
    }

    /// Page keys in the text viewer: scroll by `n` screens (or half
    /// screens) of the text area at the last draw, stopping at the end.
    /// In the file list and the agent changes list the cursor moves by `n`
    /// screens of rows.
    fn scroll_pages(&mut self, n: usize, half: bool, down: bool) {
        let height = match self.mode {
            Mode::Viewer { .. } => self.viewer_size.map(|(_, h)| h),
            Mode::Filer | Mode::Changes { .. } | Mode::MyChanges { .. } | Mode::Help { .. } => {
                self.list_height
            }
            _ => None,
        };
        let Some(h) = height else {
            return;
        };
        let page = if half { (h / 2).max(1) } else { h.max(1) };
        self.move_by(n.saturating_mul(page as usize), down);
    }

    /// `j` / `k` in the preview: show the `n`-th next / previous image or
    /// video, moving the cursor along. Stops at the end of the list.
    fn preview_step(&mut self, n: usize, down: bool) {
        let steps = self.preview_step_quiet(n, down);
        if steps < n {
            self.notify_info(if down {
                Tr::new("No next image or video", "次の画像・動画がない")
            } else {
                Tr::new("No previous image or video", "前の画像・動画がない")
            });
        }
    }

    /// `PageDown` / `PageUp` (`]` / `[`) in the preview: show the `n`-th
    /// next / previous page of a document. Nothing happens for images and
    /// videos, or before the document is converted.
    fn preview_page(&mut self, n: usize, down: bool) {
        // The guard may have changed since (`Ctrl-r`).
        self.preview.set_guard(&self.journal.sensitive);
        match self.preview.step_page(n, down) {
            Some(steps) if steps < n => self.notify_info(if down {
                Tr::new("No next page", "次のページがない")
            } else {
                Tr::new("No previous page", "前のページがない")
            }),
            _ => {}
        }
    }

    /// Tell how far `+` / `-` zoomed the preview, or why it did not.
    fn zoomed(&mut self, done: Result<Zoom, ZoomStop>) {
        match done {
            Ok(z) if z.is_whole() => self.notify_info(Tr::new("Whole image", "全体を表示")),
            Ok(z) => {
                let label = z.label();
                self.notify_info(tf!(
                    "Zoom {label}  H J K L move  = whole image",
                    "拡大 {label}  H J K L で動かす  = で全体"
                ));
            }
            Err(ZoomStop::Limit) => {
                let label = self.preview.zoom().label();
                self.notify_info(tf!(
                    "Zoom {label}: as far as it goes",
                    "拡大 {label}: これ以上は変えられない"
                ));
            }
            Err(_) => self.notify_info(Tr::new("No image to zoom", "拡大できる画像がない")),
        }
    }

    /// `H` / `J` / `K` / `L` in the preview.
    fn pan_preview(&mut self, dir: Pan) {
        match self.preview.pan(dir) {
            Ok(_) => {}
            Err(ZoomStop::NotZoomed) => {
                self.notify_info(Tr::new("Zoom in first (+)", "先に + で拡大する"));
            }
            Err(_) => self.notify_info(Tr::new("No image to zoom", "拡大できる画像がない")),
        }
    }

    /// `r` / `R` in the preview: turn the shown image a quarter turn
    /// clockwise / counterclockwise (the file is not changed).
    fn rotate_preview(&mut self, clockwise: bool) {
        if !self.preview.rotate(clockwise) {
            self.notify_info(Tr::new("Only images can be rotated", "回せるのは画像だけ"));
        }
    }

    /// `Home` / `End` (`gg` / `G`) in the preview: show the first / last
    /// image or video of the list. Nothing to report when already there.
    fn preview_to_end(&mut self, down: bool) {
        self.preview_step_quiet(usize::MAX, down);
    }

    /// Move the preview up to `n` images or videos; returns the steps taken.
    fn preview_step_quiet(&mut self, n: usize, down: bool) -> usize {
        let pane = self.current_pane_mut();
        let flags = media_flags(pane);
        let (idx, steps) = step_media(&flags, pane.selected, n, down);
        if steps > 0 {
            pane.selected = idx;
            let shown = listed(&pane.items[idx]);
            let prefetch = prefetch_paths(pane, prefetch_around(&flags, idx, down));
            let origin = media_origin(pane);
            self.preview.set_guard(&self.journal.sensitive);
            self.preview.show_from(origin, shown, prefetch);
        }
        steps
    }

    /// `m` in the text viewer, `T` in the file list (for the text
    /// preview): rendered / source Markdown. For an HTML file (`T` in the
    /// preview too): drawn as an image / its text.
    fn toggle_markdown(&mut self) {
        if self.toggle_html() {
            return;
        }
        let source = match &mut self.mode {
            Mode::Viewer {
                doc,
                offset,
                at_end,
                diff: false,
            } => {
                let switched = doc.toggle_markdown();
                if switched {
                    // Row offsets of the two views do not correspond.
                    *offset = 0;
                    *at_end = false;
                }
                switched.then(|| doc.shows_markdown_source())
            }
            Mode::Filer => self
                .text_preview
                .as_mut()
                .and_then(crate::text_view::PanePreview::toggle_markdown),
            _ => return,
        };
        match source {
            Some(true) => self.notify_info(Tr::new("Markdown: source", "Markdown: 元のテキスト")),
            Some(false) => self.notify_info(Tr::new("Markdown: rendered", "Markdown: 整形表示")),
            None => self.notify_info(Tr::new("No Markdown shown", "Markdown を表示していない")),
        }
    }

    /// `T` (file list with the `P` preview, preview) and `m` (viewer) on
    /// an HTML file a browser can draw: switch between the image and the
    /// text. False when no HTML file is shown there.
    fn toggle_html(&mut self) -> bool {
        let Some(path) = self.selected_path() else {
            return false;
        };
        if !crate::html::previewable(&path) || self.is_dir_in_pane(&path) {
            return false;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let to_text = match &self.mode {
            Mode::Filer => {
                let Some(preview) = self.text_preview.as_mut() else {
                    return false;
                };
                preview.html_source = !preview.html_source;
                // Shown again (as an image, or read as text).
                preview.hold(String::new());
                let to_text = preview.html_source;
                self.sync_text_preview();
                to_text
            }
            Mode::Preview if self.preview.current() == Some(path.as_path()) => {
                self.close_preview();
                self.on_enter();
                true
            }
            Mode::Viewer {
                doc, diff: false, ..
            } if !doc.is_markdown() && doc.title == name => {
                self.mode = Mode::Filer;
                self.open_preview(&path);
                false
            }
            _ => return false,
        };
        self.notify_info(if to_text {
            Tr::new("HTML: text", "HTML: テキスト")
        } else {
            Tr::new("HTML: image", "HTML: 画像")
        });
        true
    }

    /// `e` on the file list: Office documents and PDFs (see
    /// [`opens_in_default_app`]) open with the default application like
    /// `o`; anything else, directories included, in `$EDITOR`.
    fn edit_selected(&mut self) {
        let pane = self.current_pane();
        let Some(entry) = pane.items.get(pane.selected) else {
            return;
        };
        let (path, is_dir) = (entry.path().to_path_buf(), entry.is_dir);
        if crate::actions::refuse_inside_writes(self, &path) {
            return;
        }
        self.edit_or_open(path, is_dir);
    }

    /// `e` on `path`: queue it for `$EDITOR`, or open an Office document /
    /// PDF with the default application right away.
    pub(crate) fn edit_or_open(&mut self, path: PathBuf, is_dir: bool) {
        if is_dir || !opens_in_default_app(&path) {
            self.pending_edit = Some(path);
            return;
        }
        match (self.open_external)(&path) {
            Ok(()) => self.notify_info(OPENED_WITH_DEFAULT_APP),
            Err(e) => self.notify_error(fs_error_message(&e, &path)),
        }
    }

    /// Enter on the file list: media preview, else directory / text viewer.
    fn open_selected(&mut self) {
        let previewed = self.selected_path().is_some_and(|p| self.open_preview(&p));
        if previewed {
            return;
        }
        // A PDF / Office document without the commands to preview it:
        // say what to install instead of opening it as text.
        if let Some(hint) = self
            .selected_path()
            .and_then(|p| self.missing_preview_hint(&p))
        {
            self.notify_info(hint);
            return;
        }
        // An HTML file without a browser to draw it: as text, as before.
        let html = self
            .selected_path()
            .is_some_and(|p| crate::html::is_html(&p) && !self.is_dir_in_pane(&p));
        if let Some(note) = crate::html::missing_browser_note().filter(|_| html) {
            self.notify_info(note);
        }
        self.on_enter();
    }

    /// `D`: diff the entries under the cursors of both panes and show it in
    /// the viewer, or report why there is nothing to diff.
    fn show_diff(&mut self) {
        let active_is_left = self.active == PaneType::Left;
        let (active, other) = if active_is_left {
            (&self.left, &self.right)
        } else {
            (&self.right, &self.left)
        };
        let plan = diff::plan(&diff_target(active), &diff_target(other), active_is_left);
        if let diff::Plan::Reason(reason) = plan {
            self.notify_info(reason);
            return;
        }
        match diff::run(&plan) {
            diff::Outcome::Diff(content) => {
                self.mode = Mode::Viewer {
                    doc: TextDoc::diff(diff::title(&plan, &self.homes), &content),
                    offset: 0,
                    at_end: false,
                    diff: true,
                };
            }
            diff::Outcome::Same => self.notify_info(match plan {
                diff::Plan::Head(_) => Tr::new("No changes against HEAD", "HEAD との差分なし"),
                _ => Tr::new("Files are identical", "ファイルは同じ"),
            }),
            diff::Outcome::Error(e) => self.notify_error(e),
        }
    }

    /// Move the cursor to an entry matching the search query being typed.
    fn search_step(&mut self, from: SearchFrom) {
        let Mode::Search { query } = &self.mode else {
            return;
        };
        let q = query.clone();
        let names = entry_names(self.current_pane());
        let search = self.migemo_search(&q, &names);
        let pane = self.current_pane_mut();
        if let Some(idx) = find_match_by(&names, pane.selected, from, |n| search.is_match(n)) {
            pane.selected = idx;
        }
    }

    /// The search for `query` among `names` (with migemo, see
    /// [`crate::migemo`]); says so when cmigemo's dictionary is missing.
    fn migemo_search(&mut self, query: &str, names: &[String]) -> crate::migemo::Search {
        let (search, note) = self.migemo.search(query, has_japanese(names));
        if let Some(note) = note {
            self.notify_error(note);
        }
        search
    }

    /// Leave the search, remembering a non-empty query for `n` / `N`.
    fn end_search(&mut self) {
        if let Mode::Search { query } = std::mem::replace(&mut self.mode, Mode::Filer) {
            if !query.is_empty() {
                self.last_search = Some(query);
            }
        }
    }

    /// `n` / `N`: jump to the next / previous match of the last search.
    fn repeat_search(&mut self, from: SearchFrom) {
        let Some(q) = self.last_search.clone() else {
            self.notify_info(Tr::new("No previous search", "前の検索がない"));
            return;
        };
        let names = entry_names(self.current_pane());
        let search = self.migemo_search(&q, &names);
        let pane = self.current_pane_mut();
        match find_match_by(&names, pane.selected, from, |n| search.is_match(n)) {
            Some(idx) => pane.selected = idx,
            None => self.notify_info(tt!("Pattern not found: {q}", "見つからない: {q}")),
        }
    }
}

/// Whether any of `names` is not ASCII only (may be Japanese).
fn has_japanese(names: &[String]) -> bool {
    names.iter().any(|n| !n.is_ascii())
}

/// Names of the listed entries, in list order.
fn entry_names(pane: &crate::app::Pane) -> Vec<String> {
    pane.items
        .iter()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

/// What the cursor of `pane` is on, for [`diff::plan`].
fn diff_target(pane: &Pane) -> diff::Target {
    let Some(path) = pane.selected_path() else {
        return diff::Target::None;
    };
    if path.is_dir() {
        return diff::Target::Dir;
    }
    diff::Target::File {
        path: std::fs::canonicalize(&path).unwrap_or(path),
        // Not known yet: taken as in one (outside, git says so).
        in_repo: pane.git.is_some() || pane.git_loading(),
    }
}

#[cfg(test)]
mod tests;
