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
        let filer = matches!(self.mode, Mode::Filer);
        let changes = matches!(self.mode, Mode::Changes { .. });
        let mine = matches!(self.mode, Mode::MyChanges { .. });
        let worktrees = matches!(self.mode, Mode::Worktrees { .. });
        let hosts = matches!(self.mode, Mode::Hosts { .. });
        let dirs = matches!(self.mode, Mode::Dirs { .. });
        let commands = matches!(self.mode, Mode::Commands { .. });
        let compare = matches!(self.mode, Mode::Compare { .. });
        let local = self.current_pane().local_dir().is_some();
        let in_archive = self.current_pane().location.archive().is_some();
        let both_local = self.left.local_dir().is_some() && self.right.local_dir().is_some();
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
            Command::Yank if filer => copy_selection(self),
            Command::Paste if filer => paste(self),
            Command::CopyToOther if filer => transfer_to_other_pane(self, false),
            Command::MoveToOther if filer => transfer_to_other_pane(self, true),
            Command::CancelTask if filer => self.cancel_task(),
            Command::SyncFromOther if filer => self.sync_panes(false),
            Command::SyncToOther if filer => self.sync_panes(true),
            Command::CopyAtPaths if filer || changes => crate::ade::send_at_paths(self),
            Command::CopyFiles if filer => self.copy_files_to_clipboard(),
            Command::CopyNames if filer => self.open_copy_names(),
            Command::CopyNamesAs(how) => self.choose_copy_names(Some(how)),
            Command::Open if matches!(self.mode, Mode::CopyNames { .. }) => {
                self.choose_copy_names_row();
            }
            Command::SendConfirm => crate::ade::confirm_send_target(self),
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
                    return ControlFlow::Continue(());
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
            Command::SelectTextStart { col, row } => self.select_text_start(col, row),
            Command::SelectTextTo { col, row } => self.select_text_to(col, row),
            Command::SelectTextEnd => self.select_text_end(),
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
            Command::Open if matches!(self.mode, Mode::Drop { .. }) => {
                if let Mode::Drop { offer, selected } = &self.mode {
                    let choices = offer.choices();
                    let choice = choices[(*selected).min(choices.len() - 1)];
                    crate::actions::choose_drop(self, choice);
                }
            }
            Command::RenameStart if filer => {
                let busy = self.selected_path().into_iter().collect::<Vec<_>>();
                if crate::actions::refuse_busy(self, &busy, true) {
                    return ControlFlow::Continue(());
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
            Command::ToggleAgentChanges if filer || mine => self.open_agent_changes(),
            Command::ToggleAgentChanges if changes => self.mode = Mode::Filer,
            Command::ToggleMyChanges if changes => self.open_my_changes(),
            Command::ToggleMyChanges if mine => self.open_agent_changes(),
            Command::Refresh if mine => self.reload_my_changes(),
            Command::TogglePrivate if mine => self.toggle_private(),
            Command::Refresh if worktrees => self.reload_worktrees(),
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
            Command::CommandMenu if filer => self.open_externals(),
            Command::CommandMenu if commands => self.mode = Mode::Filer,
            Command::RunExternal(i) if filer => self.run_external(Origin::User, i),
            Command::ReloadConfig if filer => self.reload_config(),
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
            Command::ConfirmReload => self.confirm_reload(),
            Command::ConfirmAskEdit => self.confirm_ask_edit(),
            Command::MakeDirStart if filer => self.start_make_dir(),
            Command::MakeDirCommit => {
                if let Mode::MakeDir { buffer } = &mut self.mode {
                    let name = std::mem::take(buffer);
                    self.mode = Mode::Filer;
                    self.make_dir(&name);
                }
            }
            Command::ToggleTextPreview if filer => self.toggle_text_preview(),
            Command::ToggleMarkdown => self.toggle_markdown(),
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
            // Sent from outside (`kura msg`); refused (with a message) while
            // a prompt or dialog is open.
            Command::Reveal(path) if self.leave_for_external("reveal") => {
                self.reveal(&path);
            }
            Command::ChangeDir(path) if self.leave_for_external("cd") => self.change_dir_to(&path),
            // Filer-only commands issued in another mode.
            _ => {}
        }
        ControlFlow::Continue(())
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
mod tests {
    use super::*;
    use crate::app::{Hiding, MessageLevel};
    use crate::fs_utils::SortBy;
    use crate::text_view::{PreviewContent, Renderer};
    use ratatui_image::picker::Picker;
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;

    fn app_in(dir: &Path) -> App {
        App::with_dir(Picker::halfblocks(), dir.to_path_buf()).unwrap()
    }

    /// A temp dir with files `a`, `b`, `c`, `d` (sorted by name).
    fn abcd() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["a", "b", "c", "d"] {
            fs::write(tmp.path().join(name), name).unwrap();
        }
        tmp
    }

    fn selected_name(app: &App) -> String {
        let pane = app.current_pane();
        pane.items[pane.selected]
            .file_name()
            .to_string_lossy()
            .into_owned()
    }

    /// Indices of the marked entries, in list order.
    fn marked(app: &App) -> Vec<usize> {
        let pane = app.current_pane();
        (0..pane.items.len())
            .filter(|&i| pane.marked.contains(pane.items[i].path()))
            .collect()
    }

    #[test]
    fn pane_width_keys_change_the_ratio_of_the_active_pane() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        assert_eq!(app.pane_ratio, 500);
        let _ = app.apply(Command::NarrowPane);
        assert_eq!(app.pane_ratio, 450);
        let _ = app.apply(Command::WidenPane);
        let _ = app.apply(Command::WidenPane);
        assert_eq!(app.pane_ratio, 550);
        // The right pane narrows by giving the left one more.
        app.switch_pane();
        let _ = app.apply(Command::NarrowPane);
        assert_eq!(app.pane_ratio, 600);
        let _ = app.apply(Command::WidenPane);
        assert_eq!(app.pane_ratio, 550);
        // Never past the limits.
        for _ in 0..30 {
            let _ = app.apply(Command::NarrowPane);
        }
        assert_eq!(app.pane_ratio, crate::mouse::MAX_RATIO);
        let _ = app.apply(Command::EqualPanes);
        assert_eq!(app.pane_ratio, 500);
        let _ = app.apply(Command::SetPaneRatio(5));
        assert_eq!(app.pane_ratio, crate::mouse::MIN_RATIO);
        let _ = app.apply(Command::SetPaneRatio(333));
        assert_eq!(app.pane_ratio, 333);
    }

    #[test]
    fn a_click_switches_the_pane_and_moves_the_cursor() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::ClickPane {
            pane: PaneType::Right,
            row: Some(2),
        });
        assert_eq!(app.active, PaneType::Right);
        assert_eq!(selected_name(&app), "c");
        assert_eq!(app.left.selected, 0);
        // Past the last entry: the last one.
        let _ = app.apply(Command::ClickPane {
            pane: PaneType::Right,
            row: Some(99),
        });
        assert_eq!(selected_name(&app), "d");
        // Below the entries: only the pane.
        let _ = app.apply(Command::ClickPane {
            pane: PaneType::Left,
            row: None,
        });
        assert_eq!(app.active, PaneType::Left);
        assert_eq!(selected_name(&app), "a");
        // Not in a Visual selection.
        let _ = app.apply(Command::VisualStart);
        let _ = app.apply(Command::ClickPane {
            pane: PaneType::Right,
            row: Some(1),
        });
        assert_eq!(app.active, PaneType::Left);
    }

    #[test]
    fn the_wheel_moves_the_pane_under_it() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let wheel = |pane, down| Command::ScrollPane {
            pane,
            rows: 3,
            down,
        };
        let _ = app.apply(wheel(PaneType::Right, true));
        assert_eq!(app.active, PaneType::Left);
        assert_eq!(app.right.selected, 3);
        assert_eq!(app.left.selected, 0);
        let _ = app.apply(wheel(PaneType::Right, true));
        assert_eq!(app.right.selected, 3);
        let _ = app.apply(wheel(PaneType::Right, false));
        assert_eq!(app.right.selected, 0);
        let _ = app.apply(wheel(PaneType::Left, true));
        assert_eq!(selected_name(&app), "d");
    }

    #[test]
    fn a_click_chooses_the_row_of_a_list() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        app.mode = Mode::Compare { selected: 0 };
        let _ = app.apply(Command::SelectRow(2));
        assert!(matches!(app.mode, Mode::Compare { selected: 2 }));
        let _ = app.apply(Command::SelectRow(99));
        assert!(
            matches!(app.mode, Mode::Compare { selected } if selected == CompareBy::ALL.len() - 1)
        );
        app.mode = Mode::Sort { selected: 3 };
        let _ = app.apply(Command::SelectRow(1));
        assert!(matches!(app.mode, Mode::Sort { selected: 1 }));
        app.mode = Mode::Hosts {
            items: vec!["h1".into(), "h2".into()],
            selected: 0,
        };
        // Row 0 is the local disk.
        let _ = app.apply(Command::SelectRow(2));
        assert!(matches!(app.mode, Mode::Hosts { selected: 2, .. }));
        // Elsewhere it does nothing.
        app.mode = Mode::Filer;
        let _ = app.apply(Command::SelectRow(2));
        assert_eq!(selected_name(&app), "a");
    }

    #[test]
    fn help_lists_the_keys_and_goes_back() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::MoveDown(2));
        let _ = app.apply(Command::Help);
        let Mode::Help { of, rows, .. } = &app.mode else {
            panic!("no help");
        };
        assert_eq!(*of, crate::keymap::KeyMode::Filer);
        assert!(rows.iter().any(|r| r.action == "copy_to_other"));
        let len = rows.len();
        let _ = app.apply(Command::MoveDown(3));
        let _ = app.apply(Command::GoBottom);
        assert!(matches!(app.mode, Mode::Help { selected, .. } if selected == len - 1));
        let _ = app.apply(Command::MoveDown(1));
        assert!(matches!(app.mode, Mode::Help { selected, .. } if selected == len - 1));
        let _ = app.apply(Command::GoTop);
        assert!(matches!(app.mode, Mode::Help { selected: 0, .. }));
        // Keys of other modes do nothing here.
        let _ = app.apply(Command::Delete(DeleteKind::Normal));
        assert!(matches!(app.mode, Mode::Help { .. }));
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(selected_name(&app), "c");
    }

    #[test]
    fn help_shows_the_config_keys_of_the_mode_it_was_opened_from() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        app.keymap.bind(
            crate::keymap::KeyMode::Viewer,
            crate::keymap::Key::parse("space").unwrap(),
            Some(Command::PageDown(1)),
        );
        app.mode = Mode::Viewer {
            doc: crate::text_view::TextDoc::plain("x".into(), "x"),
            offset: 0,
            at_end: false,
            diff: false,
        };
        let _ = app.apply(Command::Help);
        let Mode::Help { of, rows, .. } = &app.mode else {
            panic!("no help");
        };
        assert_eq!(*of, crate::keymap::KeyMode::Viewer);
        let page = rows.iter().find(|r| r.action == "page_down").unwrap();
        assert!(page.keys.ends_with("space"), "{}", page.keys);
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Viewer { diff: false, .. }));
    }

    #[test]
    fn dialogs_and_prompts_have_no_help() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        app.mode = Mode::Search {
            query: String::new(),
        };
        let _ = app.apply(Command::Help);
        assert!(matches!(app.mode, Mode::Search { .. }));
    }

    #[test]
    fn external_cd_closes_the_help() {
        let tmp = abcd();
        fs::create_dir(tmp.path().join("sub")).unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::ToggleHistory);
        let _ = app.apply(Command::Help);
        assert!(matches!(app.mode, Mode::Help { .. }));
        let sub = tmp.path().join("sub").canonicalize().unwrap();
        assert_eq!(app.apply_external(Command::ChangeDir(sub.clone())), Ok(()));
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(app.current_pane().local_dir(), Some(sub.as_path()));
    }

    #[test]
    fn move_down_and_up_clamp_to_the_list() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::MoveDown(2));
        assert_eq!(selected_name(&app), "c");
        let _ = app.apply(Command::MoveDown(10));
        assert_eq!(selected_name(&app), "d");
        let _ = app.apply(Command::MoveUp(1));
        assert_eq!(selected_name(&app), "c");
        let _ = app.apply(Command::GoTop);
        assert_eq!(selected_name(&app), "a");
        let _ = app.apply(Command::GoBottom);
        assert_eq!(selected_name(&app), "d");
    }

    #[test]
    fn open_editor_requests_the_entry_under_the_cursor() {
        let tmp = abcd();
        fs::create_dir(tmp.path().join("dir")).unwrap();
        let mut app = app_in(tmp.path());
        // Directories are listed first: the cursor starts on "dir", which
        // is opened in the editor too (e.g. Vim's netrw).
        assert!(app.apply(Command::OpenEditor).is_continue());
        assert_eq!(app.pending_edit, Some(tmp.path().join("dir")));
        app.pending_edit = None;
        let _ = app.apply(Command::MoveDown(1));
        let _ = app.apply(Command::OpenEditor);
        assert_eq!(app.pending_edit, Some(tmp.path().join("a")));
    }

    thread_local! {
        /// Paths given to [`record_open`] on this test's thread.
        static OPENED: std::cell::RefCell<Vec<PathBuf>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Stand-in for `media::open_external` that launches nothing.
    fn record_open(path: &Path) -> std::io::Result<()> {
        OPENED.with(|o| o.borrow_mut().push(path.to_path_buf()));
        Ok(())
    }

    fn opened() -> Vec<PathBuf> {
        OPENED.with(|o| o.borrow_mut().drain(..).collect())
    }

    #[test]
    fn open_editor_opens_office_documents_and_pdf_with_the_default_app() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["b.PPTX", "c.pdf", "d.txt"] {
            fs::write(tmp.path().join(name), "").unwrap();
        }
        // A directory with a document-like name is still edited.
        fs::create_dir(tmp.path().join("a.docx")).unwrap();
        let mut app = app_in(tmp.path());
        app.open_external = record_open;
        let mut cases = Vec::new();
        for _ in 0..4 {
            app.message = None;
            let _ = app.apply(Command::OpenEditor);
            cases.push((
                selected_name(&app),
                app.pending_edit.take().is_some(),
                app.message.as_ref().map(|m| (m.level, m.text.clone())),
                opened().len(),
            ));
            let _ = app.apply(Command::MoveDown(1));
        }
        let default_app = Some((MessageLevel::Info, OPENED_WITH_DEFAULT_APP.en.to_string()));
        assert_eq!(
            cases,
            [
                ("a.docx".to_string(), true, None, 0),
                ("b.PPTX".to_string(), false, default_app.clone(), 1),
                ("c.pdf".to_string(), false, default_app, 1),
                ("d.txt".to_string(), true, None, 0),
            ]
        );
    }

    #[test]
    fn open_editor_reports_a_failing_default_app() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a.xlsx"), "").unwrap();
        let mut app = app_in(tmp.path());
        app.open_external = |_| Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        let _ = app.apply(Command::OpenEditor);
        assert_eq!(app.pending_edit, None);
        let msg = app.message.as_ref().unwrap();
        assert_eq!(msg.level, MessageLevel::Error);
        assert!(msg.text.contains("a.xlsx"), "{}", msg.text);
    }

    #[test]
    fn open_editor_is_ignored_outside_the_file_list() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::SearchStart);
        let _ = app.apply(Command::OpenEditor);
        assert_eq!(app.pending_edit, None);
    }

    /// A temp dir with `a`, `sub/x`, `sub/y`, `sub/.hidden`; canonical path.
    fn tree() -> (tempfile::TempDir, std::path::PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        fs::write(root.join("a"), "a").unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        for name in ["x", "y", ".hidden"] {
            fs::write(root.join("sub").join(name), name).unwrap();
        }
        (tmp, root)
    }

    #[test]
    fn reveal_goes_to_the_parent_and_selects_the_entry() {
        let (_tmp, root) = tree();
        let mut app = app_in(&root);
        assert!(app.apply(Command::Reveal(root.join("sub/y"))).is_continue());
        assert_eq!(app.current_pane().current_dir(), root.join("sub"));
        assert_eq!(selected_name(&app), "y");
        assert!(app.message.is_none());
        // A directory is selected in its parent, not entered.
        let _ = app.apply(Command::Reveal(root.join("sub")));
        assert_eq!(app.current_pane().current_dir(), root);
        assert_eq!(selected_name(&app), "sub");
        // Only the active pane moves.
        assert_eq!(app.right.current_dir(), root);
        app.switch_pane();
        let _ = app.apply(Command::Reveal(root.join("sub/x")));
        assert_eq!(app.right.current_dir(), root.join("sub"));
        assert_eq!(app.left.current_dir(), root);
    }

    #[test]
    fn reveal_in_the_shown_directory_keeps_the_marks() {
        let tmp = abcd();
        let dir = tmp.path().canonicalize().unwrap();
        let mut app = app_in(&dir);
        let _ = app.apply(Command::ToggleMark); // a
        let _ = app.apply(Command::Reveal(dir.join("c")));
        assert_eq!(selected_name(&app), "c");
        assert_eq!(marked(&app), vec![0]);
    }

    #[test]
    fn reveal_reports_missing_and_filtered_entries() {
        let (_tmp, root) = tree();
        let mut app = app_in(&root);
        let _ = app.apply(Command::Reveal(root.join("sub/missing")));
        assert_eq!(app.current_pane().current_dir(), root);
        assert_eq!(app.message.as_ref().unwrap().level, MessageLevel::Error);

        let _ = app.apply(Command::ToggleHidden);
        let _ = app.apply(Command::ToggleHidden);
        let _ = app.apply(Command::Reveal(root.join("sub/.hidden")));
        assert_eq!(app.current_pane().current_dir(), root.join("sub"));
        let msg = app.message.as_ref().unwrap();
        assert_eq!(msg.level, MessageLevel::Error);
        assert_eq!(msg.text, "Hidden by a filter: .hidden");
    }

    #[test]
    fn change_dir_moves_the_active_pane() {
        let (_tmp, root) = tree();
        let mut app = app_in(&root);
        let _ = app.apply(Command::ChangeDir(root.join("sub")));
        assert_eq!(app.current_pane().current_dir(), root.join("sub"));
        assert_eq!(app.current_pane().selected, 0);
        assert!(app.message.is_none());
        // A file or a missing path leaves the pane where it is.
        let _ = app.apply(Command::ChangeDir(root.join("a")));
        assert_eq!(app.current_pane().current_dir(), root.join("sub"));
        assert_eq!(app.message.as_ref().unwrap().level, MessageLevel::Error);
        app.message = None;
        let _ = app.apply(Command::ChangeDir(root.join("nope")));
        assert_eq!(app.current_pane().current_dir(), root.join("sub"));
        assert!(app.message.is_some());
    }

    #[test]
    fn external_commands_close_views_but_not_prompts() {
        let (_tmp, root) = tree();
        let mut app = app_in(&root);
        // The text viewer is closed.
        let _ = app.apply(Command::Open); // a (files come after dirs: sub, a)
        let _ = app.apply(Command::GoBottom);
        let _ = app.apply(Command::Open);
        assert!(matches!(app.mode, Mode::Viewer { .. }));
        let _ = app.apply(Command::Reveal(root.join("sub/x")));
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(selected_name(&app), "x");
        // So is the sort menu.
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::ChangeDir(root.clone()));
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(app.current_pane().current_dir(), root);
        // A search in progress is kept and the command refused.
        let _ = app.apply(Command::SearchStart);
        let _ = app.apply(Command::InsertChar('s'));
        let _ = app.apply(Command::ChangeDir(root.join("sub")));
        assert!(matches!(&app.mode, Mode::Search { query } if query == "s"));
        assert_eq!(app.current_pane().current_dir(), root);
        assert_eq!(
            app.message.as_ref().unwrap().text,
            "Cannot cd: finish the current prompt first"
        );
        let _ = app.apply(Command::Back);
        // So is a delete confirmation.
        let _ = app.apply(Command::Delete(DeleteKind::Normal));
        let _ = app.apply(Command::Reveal(root.join("sub/x")));
        assert!(matches!(app.mode, Mode::ConfirmDelete { .. }));
        assert_eq!(app.current_pane().current_dir(), root);
    }

    #[test]
    fn external_commands_report_the_status_line_error() {
        let (_tmp, root) = tree();
        let mut app = app_in(&root);
        app.notify_error("old message");
        assert_eq!(
            app.apply_external(Command::Reveal(root.join("sub/x"))),
            Ok(())
        );
        assert!(app.message.is_none());
        assert_eq!(selected_name(&app), "x");
        assert!(app
            .apply_external(Command::ChangeDir(root.join("a")))
            .is_err());
        let _ = app.apply(Command::SearchStart);
        assert_eq!(
            app.apply_external(Command::ChangeDir(root.clone())),
            Err("Cannot cd: finish the current prompt first".into())
        );
    }

    #[test]
    fn quit_breaks() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        assert!(app.apply(Command::Quit).is_break());
        assert!(app.apply(Command::MoveDown(1)).is_continue());
    }

    #[test]
    fn visual_selection_marks_the_range_and_survives_back() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::MoveDown(1));
        let _ = app.apply(Command::VisualStart);
        assert!(matches!(&app.mode, Mode::Visual { anchor } if *anchor == tmp.path().join("b")));
        let _ = app.apply(Command::MoveDown(2));
        assert_eq!(marked(&app), vec![1, 2, 3]);
        let _ = app.apply(Command::MoveUp(3));
        assert_eq!(marked(&app), vec![0, 1]);
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(marked(&app), vec![0, 1]);
    }

    #[test]
    fn delete_asks_for_the_marked_entries_then_deletes_on_confirm() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::MoveDown(2));
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::Delete(DeleteKind::Permanent));
        match &app.mode {
            Mode::ConfirmDelete { items, kind } => {
                assert_eq!(items, &vec![tmp.path().join("a"), tmp.path().join("c")]);
                assert_eq!(*kind, DeleteKind::Permanent);
            }
            _ => panic!("expected the delete dialog"),
        }
        let _ = app.apply(Command::ConfirmDelete);
        assert!(matches!(app.mode, Mode::Filer));
        assert!(!tmp.path().join("a").exists());
        assert!(!tmp.path().join("c").exists());
        assert!(tmp.path().join("b").exists());
        assert_eq!(app.current_pane().items.len(), 2);
        assert_eq!(app.message.as_ref().unwrap().text, "Deleted 2 item(s)");
    }

    #[test]
    fn x_asks_to_move_to_trash() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::Delete(DeleteKind::Normal));
        match &app.mode {
            Mode::ConfirmDelete { items, kind } => {
                assert_eq!(items, &vec![tmp.path().join("a")]);
                assert_eq!(*kind, DeleteKind::Normal);
            }
            _ => panic!("expected the delete dialog"),
        }
    }

    /// Confirming `x` goes through the trash path, which reports a failure
    /// and never falls back to deleting from disk. A vanished entry is used
    /// so the test does not touch the real OS trash.
    #[test]
    fn confirm_trash_reports_failure_without_deleting() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let gone = tmp.path().join("gone");
        app.mode = Mode::ConfirmDelete {
            items: vec![gone],
            kind: DeleteKind::Normal,
        };
        let _ = app.apply(Command::ConfirmDelete);
        assert!(matches!(app.mode, Mode::Filer));
        let msg = app.message.as_ref().unwrap();
        assert_eq!(msg.level, MessageLevel::Error);
        assert!(msg.text.ends_with("(moved 0, failed 1)"), "{}", msg.text);
        assert!(tmp.path().join("a").exists());
    }

    #[test]
    fn delete_cancel_keeps_files() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::Delete(DeleteKind::Normal));
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
        assert!(tmp.path().join("a").exists());
        assert_eq!(app.message.as_ref().unwrap().text, "Delete cancelled");
    }

    #[test]
    fn yank_switch_pane_and_paste() {
        let tmp = abcd();
        fs::create_dir(tmp.path().join("sub")).unwrap();
        let mut app = app_in(tmp.path());
        // Directories come first: sub, a, b, c, d.
        let _ = app.apply(Command::MoveDown(2));
        let _ = app.apply(Command::Yank);
        assert_eq!(app.clipboard.paths, vec![tmp.path().join("b")]);

        let _ = app.apply(Command::MoveRight);
        assert!(app.active == PaneType::Right);
        assert_eq!(selected_name(&app), "sub");
        let _ = app.apply(Command::Open);
        assert_eq!(app.current_pane().current_dir(), tmp.path().join("sub"));
        let _ = app.apply(Command::Paste);
        assert_eq!(fs::read_to_string(tmp.path().join("sub/b")).unwrap(), "b");

        // `l` in the right pane goes to the parent directory.
        let _ = app.apply(Command::MoveRight);
        assert_eq!(app.current_pane().current_dir(), tmp.path());
        let _ = app.apply(Command::MoveLeft);
        assert!(app.active == PaneType::Left);
    }

    #[test]
    fn rename_edits_the_buffer_and_selects_the_new_name() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::MoveDown(1));
        let _ = app.apply(Command::RenameStart);
        let _ = app.apply(Command::DeleteChar);
        for c in "zz".chars() {
            let _ = app.apply(Command::InsertChar(c));
        }
        let _ = app.apply(Command::RenameCommit);
        assert!(matches!(app.mode, Mode::Filer));
        assert!(!tmp.path().join("b").exists());
        assert_eq!(fs::read_to_string(tmp.path().join("zz")).unwrap(), "b");
        assert_eq!(selected_name(&app), "zz");
    }

    /// A name with an escape sequence and a right-to-left override.
    const EVIL: &str = "a\u{1b}[2Jb\u{202e}txt";

    fn harmless(text: &str) {
        assert!(!text.contains('\u{1b}'), "{text:?}");
        assert!(!text.contains('\u{202e}'), "{text:?}");
        assert!(text.contains("a?[2Jb?txt"), "{text:?}");
    }

    #[test]
    fn rename_shows_the_names_harmlessly_and_keeps_them_elsewhere() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join(EVIL), "x").unwrap();
        let mut app = app_in(tmp.path());
        let to = format!("{EVIL}2");
        crate::actions::rename_selected(&mut app, &to);
        assert!(tmp.path().join(&to).is_file());
        // The status line is harmless; `kura msg` gets the names as they are.
        harmless(message(&app));
        let en = &app.message.as_ref().unwrap().en;
        assert_eq!(en, &format!("Renamed to {to}"));
        // The undo question keeps them too; its dialog makes them harmless
        // (`ui::tests::the_undo_question_makes_the_name_harmless`).
        let _ = app.apply(Command::Undo);
        let Mode::ConfirmUndo { question } = &app.mode else {
            panic!("no undo question");
        };
        assert!(
            question.contains(&format!("Renamed {EVIL} to {to}")),
            "{question:?}"
        );
    }

    #[test]
    fn rename_back_changes_nothing() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::RenameStart);
        let _ = app.apply(Command::InsertChar('x'));
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
        assert!(tmp.path().join("a").exists());
    }

    #[test]
    fn search_jumps_to_matches() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["apple", "banana", "cherry", "grape"] {
            fs::write(tmp.path().join(name), "").unwrap();
        }
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::SearchStart);
        let _ = app.apply(Command::InsertChar('r'));
        assert_eq!(selected_name(&app), "cherry");
        let _ = app.apply(Command::SearchNext);
        assert_eq!(selected_name(&app), "grape");
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(selected_name(&app), "grape");
    }

    #[test]
    fn search_confirm_opens_the_match() {
        let tmp = abcd();
        fs::create_dir(tmp.path().join("sub")).unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::SearchStart);
        for c in "su".chars() {
            let _ = app.apply(Command::InsertChar(c));
        }
        let _ = app.apply(Command::SearchConfirm);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(app.current_pane().current_dir(), tmp.path().join("sub"));
    }

    #[test]
    fn sort_menu_wraps_and_sorts_by_size() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("small"), "x").unwrap();
        fs::write(tmp.path().join("big"), "xxxxxxxx").unwrap();
        let mut app = app_in(tmp.path());
        // The cursor starts on "big" (name order) and stays on it.
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::MoveUp(1));
        assert!(matches!(
            app.mode,
            Mode::Sort {
                selected: DIRS_FIRST_ROW
            }
        ));
        let _ = app.apply(Command::MoveUp(DIRS_FIRST_ROW - 2));
        let _ = app.apply(Command::SortConfirm); // 2 = File size
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(app.current_pane().sort, Some(SortBy::Size));
        assert_eq!(selected_name(&app), "big");
        let _ = app.apply(Command::MoveDown(1));
        assert_eq!(selected_name(&app), "small");
    }

    /// Names in list order.
    fn names(app: &App) -> Vec<String> {
        app.current_pane()
            .items
            .iter()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn sort_keeps_cursor_and_marks_on_the_same_files() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a"), "xx").unwrap();
        fs::write(tmp.path().join("b"), "x").unwrap();
        fs::write(tmp.path().join("c"), "xxx").unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::ToggleMark); // a
        let _ = app.apply(Command::MoveDown(1)); // b
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::MoveDown(2));
        let _ = app.apply(Command::SortConfirm); // File size
        assert_eq!(names(&app), ["c", "a", "b"]);
        assert_eq!(selected_name(&app), "b");
        assert_eq!(marked(&app), vec![1]); // still "a"
    }

    #[test]
    fn refresh_keeps_sort_cursor_and_marks_after_external_changes() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("b"), "x").unwrap();
        fs::write(tmp.path().join("d"), "xxx").unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::MoveDown(2));
        let _ = app.apply(Command::SortConfirm); // File size: d, b
        let _ = app.apply(Command::GoTop);
        let _ = app.apply(Command::ToggleMark); // d
        let _ = app.apply(Command::MoveDown(1)); // b

        // Files appear from outside kura.
        fs::write(tmp.path().join("a"), "xxxxx").unwrap();
        fs::write(tmp.path().join("c"), "").unwrap();
        app.current_pane_mut().refresh().unwrap();

        assert_eq!(names(&app), ["a", "d", "b", "c"]);
        assert_eq!(selected_name(&app), "b");
        assert_eq!(marked(&app), vec![1]);
        assert_eq!(app.current_pane().sort, Some(SortBy::Size));
    }

    #[test]
    fn refresh_drops_marks_of_removed_files_and_clamps_cursor() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::ToggleMark); // a
        let _ = app.apply(Command::GoBottom);
        let _ = app.apply(Command::ToggleMark); // d
        fs::remove_file(tmp.path().join("d")).unwrap();
        app.current_pane_mut().refresh().unwrap();
        assert_eq!(selected_name(&app), "c");
        assert_eq!(marked(&app), vec![0]);
        assert_eq!(app.current_pane().marked.len(), 1);
    }

    #[test]
    fn c_and_m_copy_and_move_between_local_folders() {
        let tmp = abcd();
        fs::create_dir_all(tmp.path().join("dir/inner")).unwrap();
        fs::write(tmp.path().join("dir/inner/f"), "f").unwrap();
        let out = tempfile::tempdir().unwrap();
        fs::write(out.path().join("b"), "old").unwrap();
        let mut app = app_in(tmp.path());
        app.right.change_dir(out.path().to_path_buf()).unwrap();

        // `a` (cursor after `dir`) is copied; the source stays.
        let _ = app.apply(Command::MoveDown(1));
        assert_eq!(selected_name(&app), "a");
        let _ = app.apply(Command::CopyToOther);
        assert!(message(&app).starts_with("Copied 1 item(s) to "));
        assert_eq!(fs::read_to_string(out.path().join("a")).unwrap(), "a");
        assert!(tmp.path().join("a").exists());

        // `dir` and `b` are moved; `b` collides and is overwritten.
        let _ = app.apply(Command::GoTop);
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::MoveDown(2));
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::MoveToOther);
        assert!(matches!(app.mode, Mode::PasteConflict { .. }));
        let _ = app.apply(Command::ResolvePaste(ConflictChoice::Resolve(
            crate::paste::Resolution::Overwrite,
            false,
        )));
        assert!(message(&app).starts_with("Moved 2 item(s) to "));
        assert_eq!(fs::read_to_string(out.path().join("b")).unwrap(), "b");
        assert_eq!(
            fs::read_to_string(out.path().join("dir/inner/f")).unwrap(),
            "f"
        );
        assert!(!tmp.path().join("dir").exists() && !tmp.path().join("b").exists());
        assert!(app.left.marked.is_empty());
        assert_eq!(names_of(&app.left), ["a", "c", "d"]);
        assert_eq!(names_of(&app.right), ["dir", "a", "b"]);
        // No staging leftovers.
        assert_eq!(fs::read_dir(out.path()).unwrap().count(), 3);
    }

    #[test]
    fn angle_brackets_sync_the_folders_of_the_panes() {
        let tmp = abcd();
        let other = tempfile::tempdir().unwrap();
        fs::write(other.path().join("x"), "x").unwrap();
        let mut app = app_in(tmp.path());
        app.right.change_dir(other.path().to_path_buf()).unwrap();
        let name_at = |pane: &Pane| pane.items[pane.selected].file_name().to_owned();

        // `>` sends the left folder to the right pane, with the cursor on
        // the same entry; the focus stays.
        let _ = app.apply(Command::MoveDown(2));
        let _ = app.apply(Command::SyncToOther);
        assert!(matches!(app.active, PaneType::Left));
        assert_eq!(app.right.current_dir(), tmp.path());
        assert_eq!(name_at(&app.right), "c");
        assert_eq!(selected_name(&app), "c");
        for cmd in [Command::SyncToOther, Command::SyncFromOther] {
            app.message = None;
            let _ = app.apply(cmd);
            assert_eq!(message(&app), "Already in the same directory");
        }

        // The move is in the folder history: `Ctrl-o` goes back.
        app.switch_pane();
        let _ = app.apply(Command::HistoryBack(1));
        assert_eq!(app.right.current_dir(), other.path());

        // `<` takes the left folder into the right pane.
        let _ = app.apply(Command::MoveLeft); // focus the left pane
        let _ = app.apply(Command::MoveDown(1));
        let _ = app.apply(Command::MoveRight);
        assert!(matches!(app.active, PaneType::Right));
        let _ = app.apply(Command::SyncFromOther);
        assert!(matches!(app.active, PaneType::Right));
        assert_eq!(app.right.current_dir(), tmp.path());
        assert_eq!(selected_name(&app), "d");
        let _ = app.apply(Command::HistoryBack(1));
        assert_eq!(app.right.current_dir(), other.path());

        // An entry the moving pane does not list puts its cursor first.
        fs::write(tmp.path().join(".h"), "").unwrap();
        app.left.refresh().unwrap();
        app.left.selected = 0;
        assert_eq!(name_at(&app.left), ".h");
        app.right.hiding = crate::app::Hiding::All;
        let _ = app.apply(Command::SyncFromOther);
        assert_eq!(app.right.current_dir(), tmp.path());
        assert_eq!(app.right.selected, 0);
        assert_eq!(selected_name(&app), "a");
    }

    #[test]
    fn angle_brackets_report_a_folder_that_cannot_be_read() {
        let tmp = abcd();
        let other = tempfile::tempdir().unwrap();
        let gone = other.path().join("gone");
        fs::create_dir(&gone).unwrap();
        let mut app = app_in(tmp.path());
        app.right.change_dir(gone.clone()).unwrap();
        fs::remove_dir(&gone).unwrap();
        let _ = app.apply(Command::SyncFromOther);
        assert!(app.message.as_ref().unwrap().level == MessageLevel::Error);
        assert!(message(&app).contains("gone"), "{}", message(&app));
        assert_eq!(app.left.current_dir(), tmp.path());
        assert_eq!(app.right.current_dir(), gone);
    }

    #[test]
    fn c_to_the_same_local_folder_is_refused() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::CopyToOther);
        assert_eq!(message(&app), "Source and destination are the same");
        let _ = app.apply(Command::MoveToOther);
        assert_eq!(message(&app), "Source and destination are the same");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 4);
    }

    #[test]
    fn paste_keeps_cursor_and_marks() {
        let tmp = abcd();
        let src = tempfile::tempdir().unwrap();
        fs::write(src.path().join("0new"), "n").unwrap();
        let mut app = app_in(tmp.path());
        app.clipboard.paths = vec![src.path().join("0new")];
        let _ = app.apply(Command::MoveDown(1)); // b
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::MoveDown(1)); // c
        let _ = app.apply(Command::Paste);
        assert_eq!(names(&app), ["0new", "a", "b", "c", "d"]);
        assert_eq!(selected_name(&app), "c");
        assert_eq!(marked(&app), vec![2]);
    }

    #[test]
    fn delete_moves_cursor_to_the_next_row() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::MoveDown(1)); // b
        let _ = app.apply(Command::Delete(DeleteKind::Normal));
        let _ = app.apply(Command::ConfirmDelete);
        assert_eq!(names(&app), ["a", "c", "d"]);
        assert_eq!(selected_name(&app), "c");
    }

    #[test]
    fn dirs_first_is_on_by_default_and_toggles_from_the_sort_menu() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a"), "").unwrap();
        fs::create_dir(tmp.path().join("b")).unwrap();
        fs::write(tmp.path().join("c"), "").unwrap();
        fs::create_dir(tmp.path().join("d")).unwrap();
        let mut app = app_in(tmp.path());
        assert!(app.current_pane().dirs_first);
        assert!(app.left.dirs_first && app.right.dirs_first);
        assert_eq!(names(&app), ["b", "d", "a", "c"]);

        // Toggle off; the cursor stays on "c".
        let _ = app.apply(Command::GoBottom); // c
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::MoveUp(1));
        let _ = app.apply(Command::SortConfirm);
        assert!(!app.current_pane().dirs_first);
        assert_eq!(names(&app), ["a", "b", "c", "d"]);
        assert_eq!(selected_name(&app), "c");

        // Kept by refresh and when entering / leaving directories.
        app.current_pane_mut().refresh().unwrap();
        assert_eq!(names(&app), ["a", "b", "c", "d"]);
        let _ = app.apply(Command::MoveUp(1)); // b
        let _ = app.apply(Command::Open);
        assert_eq!(app.current_pane().current_dir(), tmp.path().join("b"));
        let _ = app.apply(Command::MoveLeft);
        assert_eq!(names(&app), ["a", "b", "c", "d"]);

        // Toggle back on.
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::MoveUp(1));
        let _ = app.apply(Command::SortConfirm);
        assert_eq!(names(&app), ["b", "d", "a", "c"]);
    }

    #[test]
    fn sort_setting_is_kept_when_changing_directory() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("sub")).unwrap();
        fs::write(tmp.path().join("sub/small"), "x").unwrap();
        fs::write(tmp.path().join("sub/big"), "xxxxxxxx").unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::MoveDown(2));
        let _ = app.apply(Command::SortConfirm); // File size
        let _ = app.apply(Command::Open); // sub
        assert_eq!(app.current_pane().sort, Some(SortBy::Size));
        assert_eq!(names(&app), ["big", "small"]);
    }

    #[test]
    fn sort_menu_sorts_by_extension() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["b.txt", "a.rs", "Makefile", ".gitignore", "c.TXT"] {
            fs::write(tmp.path().join(name), "").unwrap();
        }
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::MoveDown(4));
        let _ = app.apply(Command::SortConfirm); // Extension
        assert_eq!(app.current_pane().sort, Some(SortBy::Extension));
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(
            names(&app),
            [".gitignore", "Makefile", "a.rs", "b.txt", "c.TXT"]
        );
    }

    #[test]
    fn reverse_toggles_from_the_menu_row_and_the_r_key_and_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("x")).unwrap();
        fs::create_dir(tmp.path().join("y")).unwrap();
        fs::write(tmp.path().join("x/small"), "x").unwrap();
        fs::write(tmp.path().join("x/big"), "xxxxxxxx").unwrap();
        fs::write(tmp.path().join("a"), "").unwrap();
        fs::write(tmp.path().join("b"), "").unwrap();
        let mut app = app_in(tmp.path());
        assert!(!app.current_pane().reverse);
        assert_eq!(names(&app), ["x", "y", "a", "b"]);

        // The "Reverse order" row, just above "Directories first" (the
        // last row). Directories and files are each reversed.
        let _ = app.apply(Command::GoBottom); // b
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::MoveUp(2));
        assert!(matches!(app.mode, Mode::Sort { selected } if selected == REVERSE_ROW));
        let _ = app.apply(Command::SortConfirm);
        assert!(matches!(app.mode, Mode::Filer));
        assert!(app.current_pane().reverse);
        assert_eq!(names(&app), ["y", "x", "b", "a"]);
        assert_eq!(selected_name(&app), "b");

        // Kept by refresh, by changing the sort and in other directories.
        app.current_pane_mut().refresh().unwrap();
        assert_eq!(names(&app), ["y", "x", "b", "a"]);
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::MoveDown(2));
        let _ = app.apply(Command::SortConfirm); // File size
        assert!(app.current_pane().reverse);
        let _ = app.apply(Command::GoTop);
        let _ = app.apply(Command::MoveDown(1)); // x
        assert_eq!(selected_name(&app), "x");
        let _ = app.apply(Command::Open);
        assert_eq!(names(&app), ["small", "big"]); // smallest first

        // `r` in the menu flips it back from any row and closes the menu.
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::SortReverse);
        assert!(matches!(app.mode, Mode::Filer));
        assert!(!app.current_pane().reverse);
        assert_eq!(names(&app), ["big", "small"]);
        // Only the active pane changes.
        assert!(!app.left.reverse && !app.right.reverse);

        // Outside the sort menu it does nothing.
        let _ = app.apply(Command::SortReverse);
        assert!(!app.current_pane().reverse);
    }

    #[test]
    fn rename_keeps_other_marks() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::GoBottom);
        let _ = app.apply(Command::ToggleMark); // d
        let _ = app.apply(Command::GoTop);
        let _ = app.apply(Command::RenameStart);
        let _ = app.apply(Command::InsertChar('z'));
        let _ = app.apply(Command::RenameCommit);
        assert_eq!(names(&app), ["az", "b", "c", "d"]);
        assert_eq!(selected_name(&app), "az");
        assert_eq!(marked(&app), vec![3]);
    }

    #[test]
    fn viewer_scrolls_and_closes() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("t.txt"), "1\n2\n3\n4\n5\n").unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::Open);
        let _ = app.apply(Command::MoveDown(3));
        assert!(matches!(app.mode, Mode::Viewer { offset: 3, .. }));
        // Before the first draw the size is unknown: the draw clamps.
        let _ = app.apply(Command::GoBottom);
        assert!(matches!(
            app.mode,
            Mode::Viewer {
                offset: usize::MAX,
                ..
            }
        ));
        // 5 rows on a screen of 3: the last page starts at row 2.
        app.viewer_size = Some((20, 3));
        let _ = app.apply(Command::GoBottom);
        assert!(matches!(app.mode, Mode::Viewer { offset: 2, .. }));
        let _ = app.apply(Command::GoTop);
        assert!(matches!(app.mode, Mode::Viewer { offset: 0, .. }));
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
    }

    #[test]
    fn viewer_scrolls_past_65535_lines() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("big.txt"), "x\n".repeat(70_000)).unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::Open);
        app.viewer_size = Some((20, 1));
        let _ = app.apply(Command::GoBottom);
        assert!(matches!(app.mode, Mode::Viewer { offset: 69_999, .. }));
        let _ = app.apply(Command::MoveUp(10));
        assert!(matches!(app.mode, Mode::Viewer { offset: 69_989, .. }));
        let _ = app.apply(Command::MoveDown(10));
        assert!(matches!(app.mode, Mode::Viewer { offset: 69_999, .. }));
    }

    fn viewer_offset(app: &App) -> usize {
        match &app.mode {
            Mode::Viewer { offset, .. } => *offset,
            _ => panic!("not in the viewer"),
        }
    }

    #[test]
    fn viewer_go_bottom_and_scrolling_stop_at_the_last_wrapped_row() {
        let tmp = tempfile::tempdir().unwrap();
        // One Markdown paragraph (one document line) of many rows.
        let text = format!("# T\n\n{}\n", "日本語の段落を折り返す。".repeat(10));
        fs::write(tmp.path().join("p.md"), &text).unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::Open);
        app.viewer_size = Some((22, 4));
        let max = text_view::max_offset(viewer_doc(&app), 22, 4);
        assert!(max >= viewer_doc(&app).line_count(), "{max}");
        let _ = app.apply(Command::GoBottom);
        assert_eq!(viewer_offset(&app), max);
        // `j` and a count (`5j`) do not go past the end.
        let _ = app.apply(Command::MoveDown(1));
        assert_eq!(viewer_offset(&app), max);
        let _ = app.apply(Command::GoTop);
        let _ = app.apply(Command::MoveDown(1).with_count(1000));
        assert_eq!(viewer_offset(&app), max);
        // So `k` moves up right away.
        let _ = app.apply(Command::MoveUp(1));
        assert_eq!(viewer_offset(&app), max - 1);
    }

    fn viewer_at_end(app: &App) -> bool {
        match &app.mode {
            Mode::Viewer { at_end, .. } => *at_end,
            _ => panic!("not in the viewer"),
        }
    }

    #[test]
    fn viewer_pages_stop_at_the_end() {
        let tmp = tempfile::tempdir().unwrap();
        let text: String = (1..=20).map(|i| format!("{i}\n")).collect();
        fs::write(tmp.path().join("t.txt"), text).unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::Open);
        // Before the first draw the page size is unknown.
        let _ = app.apply(Command::PageDown(1));
        assert_eq!(viewer_offset(&app), 0);
        // 20 rows on a screen of 6: the last page starts at row 14.
        app.viewer_size = Some((20, 6));
        let _ = app.apply(Command::PageDown(1));
        assert_eq!(viewer_offset(&app), 6);
        let _ = app.apply(Command::HalfPageDown(1));
        assert_eq!(viewer_offset(&app), 9);
        let _ = app.apply(Command::HalfPageUp(1));
        assert_eq!(viewer_offset(&app), 6);
        let _ = app.apply(Command::PageUp(1));
        assert_eq!(viewer_offset(&app), 0);
        let _ = app.apply(Command::PageDown(2));
        assert_eq!(viewer_offset(&app), 12);
        assert!(!viewer_at_end(&app));
        let _ = app.apply(Command::PageDown(1));
        assert_eq!(viewer_offset(&app), 14);
        assert!(viewer_at_end(&app));
        let _ = app.apply(Command::PageUp(5));
        assert_eq!(viewer_offset(&app), 0);
        // Half a screen of 1 row is still one row.
        app.viewer_size = Some((20, 1));
        let _ = app.apply(Command::HalfPageDown(1));
        assert_eq!(viewer_offset(&app), 1);
    }

    #[test]
    fn file_list_pages_move_the_cursor_by_a_screen() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 1..=20 {
            fs::write(tmp.path().join(format!("f{i:02}")), "").unwrap();
        }
        let mut app = app_in(tmp.path());
        let selected = |app: &App| app.current_pane().selected;
        // Before the first draw the page size is unknown.
        let _ = app.apply(Command::PageDown(1));
        assert_eq!(selected(&app), 0);
        app.list_height = Some(6);
        let _ = app.apply(Command::PageDown(1));
        assert_eq!(selected(&app), 6);
        // A count moves that many screens.
        let _ = app.apply(Command::PageDown(2));
        assert_eq!(selected(&app), 18);
        // Stops at the last / first entry.
        let _ = app.apply(Command::PageDown(1));
        assert_eq!(selected(&app), 19);
        let _ = app.apply(Command::PageUp(1));
        assert_eq!(selected(&app), 13);
        let _ = app.apply(Command::PageUp(5));
        assert_eq!(selected(&app), 0);
        // A pane too low for any entry still moves by one.
        app.list_height = Some(0);
        let _ = app.apply(Command::PageDown(1));
        assert_eq!(selected(&app), 1);
    }

    #[test]
    fn agent_changes_list_pages_and_ends() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app_in(tmp.path());
        app.mode = Mode::Changes {
            items: (0..20).map(|i| PathBuf::from(format!("/f{i}"))).collect(),
            selected: 0,
        };
        let selected = |app: &App| match &app.mode {
            Mode::Changes { selected, .. } => *selected,
            _ => panic!("not in the list"),
        };
        // Before the first draw the page size is unknown.
        let _ = app.apply(Command::PageDown(1));
        assert_eq!(selected(&app), 0);
        app.list_height = Some(6);
        let _ = app.apply(Command::PageDown(2));
        assert_eq!(selected(&app), 12);
        let _ = app.apply(Command::PageDown(1));
        assert_eq!(selected(&app), 18);
        let _ = app.apply(Command::PageDown(1));
        assert_eq!(selected(&app), 19);
        let _ = app.apply(Command::PageUp(1));
        assert_eq!(selected(&app), 13);
        let _ = app.apply(Command::GoTop);
        assert_eq!(selected(&app), 0);
        let _ = app.apply(Command::GoBottom);
        assert_eq!(selected(&app), 19);
    }

    #[test]
    fn visual_moves_extend_the_range() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::VisualStart);
        let _ = app.apply(Command::MoveDown(2));
        assert_eq!(app.current_pane().marked.len(), 3);
        let _ = app.apply(Command::MoveUp(1));
        assert_eq!(app.current_pane().marked.len(), 2);
    }

    #[test]
    fn viewer_remembers_being_at_the_end_until_moving_up() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("t.txt"), "1\n2\n3\n4\n5\n").unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::Open);
        app.viewer_size = Some((20, 3));
        assert!(!viewer_at_end(&app));
        let _ = app.apply(Command::GoBottom);
        assert!(viewer_at_end(&app));
        // `j` at the end stays at the end.
        let _ = app.apply(Command::MoveDown(1));
        assert!(viewer_at_end(&app));
        for up in [Command::MoveUp(1), Command::PageUp(1), Command::GoTop] {
            let _ = app.apply(Command::GoBottom);
            let _ = app.apply(up.clone());
            assert!(!viewer_at_end(&app), "{up:?}");
        }
        // `j` reaching the end sets it; one row short does not.
        let _ = app.apply(Command::MoveDown(1));
        assert!(!viewer_at_end(&app));
        let _ = app.apply(Command::MoveDown(1));
        assert!(viewer_at_end(&app));
        // Switching to the Markdown source restarts at the top.
        let _ = app.apply(Command::Back);
        fs::write(tmp.path().join("t.md"), "a\n\nb\n\nc\n\nd\n").unwrap();
        let _ = app.apply(Command::Refresh);
        app.current_pane_mut().selected = 0;
        let _ = app.apply(Command::Open);
        let _ = app.apply(Command::GoBottom);
        let _ = app.apply(Command::ToggleMarkdown);
        assert!(!viewer_at_end(&app));
    }

    #[test]
    fn viewer_highlights_known_languages() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("m.rs"), "fn main() {}\n").unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::Open);
        match &app.mode {
            Mode::Viewer { doc, diff, .. } => {
                assert!(!diff);
                assert_eq!(doc.title, "m.rs");
                assert_eq!(doc.renderer, Renderer::Syntax("Rust".into()));
            }
            _ => panic!("not in the viewer"),
        }
    }

    fn viewer_doc(app: &App) -> &crate::text_view::TextDoc {
        match &app.mode {
            Mode::Viewer { doc, .. } => doc,
            _ => panic!("not in the viewer"),
        }
    }

    #[test]
    fn viewer_switches_markdown_between_rendered_and_source() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("r.md"), "# Title\n\n- a\n- b\n").unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::Open);
        assert_eq!(viewer_doc(&app).renderer, Renderer::Markdown);
        assert_eq!(viewer_doc(&app).lines[2].to_string(), "• a");
        let _ = app.apply(Command::MoveDown(2));
        let _ = app.apply(Command::ToggleMarkdown);
        assert_eq!(message(&app), "Markdown: source");
        assert!(matches!(app.mode, Mode::Viewer { offset: 0, .. }));
        let doc = viewer_doc(&app);
        assert_eq!(doc.renderer, Renderer::Syntax("Markdown".into()));
        assert_eq!(doc.lines[2].to_string(), "- a");
        let _ = app.apply(Command::ToggleMarkdown);
        assert_eq!(message(&app), "Markdown: rendered");
        assert_eq!(viewer_doc(&app).renderer, Renderer::Markdown);
    }

    fn fake_browser() -> crate::html::TestBrowser {
        crate::html::TestBrowser::set(Some(crate::html::Browser {
            program: PathBuf::from("/nonexistent/chrome"),
        }))
    }

    #[test]
    fn html_without_a_browser_opens_as_text_and_says_why() {
        let _none = crate::html::TestBrowser::set(None);
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("s.html"), "<h1>x</h1>\n").unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::Open);
        assert_eq!(viewer_doc(&app).title, "s.html");
        assert_eq!(
            message(&app),
            "No Chrome / Chromium / Edge found: HTML is shown as text"
        );
        // Nothing to switch to.
        let _ = app.apply(Command::ToggleMarkdown);
        assert_eq!(message(&app), "No Markdown shown");
    }

    #[test]
    fn html_switches_between_the_image_and_the_text() {
        let _browser = fake_browser();
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("s.html"), "<h1>x</h1>\n").unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::Open);
        assert!(matches!(app.mode, Mode::Preview));
        let _ = app.apply(Command::ToggleMarkdown);
        assert_eq!(message(&app), "HTML: text");
        assert_eq!(viewer_doc(&app).title, "s.html");
        assert!(app.preview.current().is_none(), "the preview is closed");
        let _ = app.apply(Command::ToggleMarkdown);
        assert_eq!(message(&app), "HTML: image");
        assert!(matches!(app.mode, Mode::Preview));
        assert_eq!(
            app.preview.current(),
            Some(tmp.path().join("s.html").as_path())
        );
    }

    #[test]
    fn pane_preview_switches_html_to_text_across_files() {
        let _browser = fake_browser();
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a.html"), "<p>a</p>\n").unwrap();
        fs::write(tmp.path().join("b.htm"), "<p>b</p>\n").unwrap();
        let mut app = app_in(tmp.path());
        let first_line = |app: &App| match app.text_preview.as_ref().map(|p| &p.content) {
            Some(PreviewContent::Text(doc)) => doc.lines[0].to_string(),
            _ => panic!("no text preview"),
        };
        let _ = app.apply(Command::ToggleTextPreview);
        assert!(app.pane_preview_shows_media());
        let _ = app.apply(Command::ToggleMarkdown);
        assert_eq!(message(&app), "HTML: text");
        assert!(!app.pane_preview_shows_media());
        assert_eq!(first_line(&app), "<p>a</p>");
        // Kept for the next HTML file.
        let _ = app.apply(Command::MoveDown(1));
        app.sync_text_preview();
        assert_eq!(first_line(&app), "<p>b</p>");
        let _ = app.apply(Command::ToggleMarkdown);
        assert_eq!(message(&app), "HTML: image");
        assert!(app.pane_preview_shows_media());
    }

    #[test]
    fn toggle_markdown_reports_when_there_is_no_markdown() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("m.rs"), "fn main() {}\n").unwrap();
        let mut app = app_in(tmp.path());
        // File list without the preview.
        let _ = app.apply(Command::ToggleMarkdown);
        assert_eq!(message(&app), "No Markdown shown");
        app.message = None;
        let _ = app.apply(Command::Open);
        let _ = app.apply(Command::ToggleMarkdown);
        assert_eq!(message(&app), "No Markdown shown");
        assert_eq!(viewer_doc(&app).renderer, Renderer::Syntax("Rust".into()));
    }

    #[test]
    fn text_preview_keeps_the_markdown_view_across_files() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a.md"), "- a\n").unwrap();
        fs::write(tmp.path().join("b.txt"), "b\n").unwrap();
        fs::write(tmp.path().join("c.markdown"), "- c\n").unwrap();
        let mut app = app_in(tmp.path());
        let first_line = |app: &App| match app.text_preview.as_ref().map(|p| &p.content) {
            Some(PreviewContent::Text(doc)) => doc.lines[0].to_string(),
            _ => panic!("no text preview"),
        };
        let _ = app.apply(Command::ToggleTextPreview);
        assert_eq!(first_line(&app), "• a");
        let _ = app.apply(Command::ToggleMarkdown);
        assert_eq!(message(&app), "Markdown: source");
        assert_eq!(first_line(&app), "- a");
        // A plain text file has nothing to switch.
        let _ = app.apply(Command::MoveDown(1));
        app.sync_text_preview();
        let _ = app.apply(Command::ToggleMarkdown);
        assert_eq!(message(&app), "No Markdown shown");
        assert_eq!(first_line(&app), "b");
        // The next Markdown file opens as source too.
        let _ = app.apply(Command::MoveDown(1));
        app.sync_text_preview();
        assert_eq!(first_line(&app), "- c");
        let _ = app.apply(Command::ToggleMarkdown);
        assert_eq!(first_line(&app), "• c");
    }

    #[test]
    fn text_preview_toggles_and_follows_the_cursor() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let preview_title = |app: &App| match app.text_preview.as_ref().map(|p| &p.content) {
            Some(PreviewContent::Text(doc)) => doc.title.clone(),
            _ => panic!("no text preview"),
        };
        let _ = app.apply(Command::ToggleTextPreview);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(preview_title(&app), "a");
        let _ = app.apply(Command::MoveDown(2));
        app.sync_text_preview(); // done before every draw
        assert_eq!(preview_title(&app), "c");
        let _ = app.apply(Command::ToggleTextPreview);
        assert!(app.text_preview.is_none());
        // D needs the other pane's cursor, which the preview hides.
        let _ = app.apply(Command::ToggleTextPreview);
        let _ = app.apply(Command::Diff);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(message(&app), "Close the preview first");
        // So do `c` / `m` (the destination is hidden) and `<` / `>`.
        for cmd in [
            Command::CopyToOther,
            Command::MoveToOther,
            Command::SyncFromOther,
            Command::SyncToOther,
        ] {
            app.message = None;
            let _ = app.apply(cmd);
            assert_eq!(message(&app), "Close the preview first");
        }
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 4);
        let _ = app.apply(Command::ToggleTextPreview);
        // Only from the file list.
        let _ = app.apply(Command::Open);
        let _ = app.apply(Command::ToggleTextPreview);
        assert!(app.text_preview.is_none());
    }

    /// An app on `dir` whose files named `slow…` open only once the
    /// returned flag is set, read in the background as in kura.
    fn slow_app(dir: &Path) -> (App, Arc<std::sync::atomic::AtomicBool>) {
        let slow = crate::text_load::slow::SlowFs::default();
        let open = Arc::clone(&slow.open);
        let fs: Arc<dyn crate::vfs::Fs> = Arc::new(slow);
        let mut app = app_in(dir);
        app.left = Pane::with_fs(fs, crate::vfs::Location::Local(dir.to_path_buf())).unwrap();
        app.text_loads.threaded = true;
        app.viewer_load.threaded = true;
        (app, open)
    }

    fn select_name(app: &mut App, name: &str) {
        let pane = app.current_pane_mut();
        pane.selected = pane
            .items
            .iter()
            .position(|e| e.file_name() == name)
            .unwrap();
    }

    fn preview_text(app: &App) -> String {
        match app.text_preview.as_ref().map(|p| &p.content) {
            Some(PreviewContent::Text(doc)) => format!("{}: {}", doc.title, doc.lines[0]),
            Some(PreviewContent::Message(m)) => m.clone(),
            None => "off".into(),
        }
    }

    /// Run the event loop's polling until `done` (at most 10 s).
    fn poll_until(app: &mut App, done: impl Fn(&App) -> bool) {
        let start = std::time::Instant::now();
        while !done(app) {
            assert!(start.elapsed() < std::time::Duration::from_secs(10));
            app.poll_text_loads();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    #[test]
    fn a_slow_file_does_not_hold_up_the_preview_and_a_late_one_is_dropped() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("fast.txt"), "fast\n").unwrap();
        fs::write(tmp.path().join("slow.txt"), "slow\n").unwrap();
        let (mut app, open) = slow_app(tmp.path());
        select_name(&mut app, "slow.txt");
        let start = std::time::Instant::now();
        let _ = app.apply(Command::ToggleTextPreview);
        app.sync_text_preview();
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        assert_eq!(preview_text(&app), "Loading…");
        assert!(app.text_loading());
        // Drawn again meanwhile: not asked for again.
        app.sync_text_preview();
        assert!(!app.poll_text_loads());
        // The cursor moves on before the slow file is read.
        select_name(&mut app, "fast.txt");
        app.sync_text_preview();
        open.store(true, std::sync::atomic::Ordering::SeqCst);
        poll_until(&mut app, |app| !app.text_loading());
        assert_eq!(preview_text(&app), "fast.txt: fast");
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!app.poll_text_loads());
        assert_eq!(preview_text(&app), "fast.txt: fast");
    }

    #[test]
    fn closing_the_preview_cancels_its_read() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("slow.txt"), "slow\n").unwrap();
        let (mut app, open) = slow_app(tmp.path());
        let _ = app.apply(Command::ToggleTextPreview);
        app.sync_text_preview();
        assert!(app.text_loading());
        let _ = app.apply(Command::ToggleTextPreview);
        assert!(!app.text_loading());
        open.store(true, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!app.poll_text_loads());
        // Opened again: read again.
        let _ = app.apply(Command::ToggleTextPreview);
        poll_until(&mut app, |app| !app.text_loading());
        assert_eq!(preview_text(&app), "slow.txt: slow");
    }

    #[test]
    fn a_changed_file_keeps_its_old_contents_until_read_again() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("slow.txt");
        fs::write(&file, "old\n").unwrap();
        let (mut app, open) = slow_app(tmp.path());
        open.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = app.apply(Command::ToggleTextPreview);
        poll_until(&mut app, |app| !app.text_loading());
        assert_eq!(preview_text(&app), "slow.txt: old");
        open.store(false, std::sync::atomic::Ordering::SeqCst);
        fs::write(&file, "new\n").unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(later)
            .unwrap();
        app.sync_text_preview();
        assert!(app.text_loading());
        assert_eq!(preview_text(&app), "slow.txt: old", "no Loading… flash");
        open.store(true, std::sync::atomic::Ordering::SeqCst);
        poll_until(&mut app, |app| !app.text_loading());
        assert_eq!(preview_text(&app), "slow.txt: new");
    }

    #[test]
    fn a_host_in_use_by_a_copy_holds_the_preview() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a.txt"), "a\n").unwrap();
        let busy = crate::text_load::slow::SlowFs {
            busy: true,
            ..Default::default()
        };
        let fs: Arc<dyn crate::vfs::Fs> = Arc::new(busy);
        let mut app = app_in(tmp.path());
        app.left =
            Pane::with_fs(fs, crate::vfs::Location::Local(tmp.path().to_path_buf())).unwrap();
        app.text_loads.threaded = true;
        let _ = app.apply(Command::ToggleTextPreview);
        poll_until(&mut app, |app| !app.text_loading());
        assert_eq!(
            preview_text(&app),
            "Busy: a copy is using this host; the preview follows when it is done"
        );
        assert!(app.message.is_none(), "not an error");
        // Read at the next sync (after the copy).
        app.left = Pane::new(tmp.path().to_path_buf()).unwrap();
        app.sync_text_preview();
        poll_until(&mut app, |app| !app.text_loading());
        assert_eq!(preview_text(&app), "a.txt: a");
    }

    #[test]
    fn archives_are_listed_in_the_pane_preview_and_the_viewer() {
        use crate::archive::fixtures::{gzip, tar_bytes, zip_bytes, UTF8};
        let tmp = tempfile::tempdir().unwrap();
        let zip = zip_bytes(&[(b"dir/", UTF8, b""), (b"dir/f.txt", UTF8, b"hello")]);
        fs::write(tmp.path().join("a.zip"), zip).unwrap();
        let tar = tar_bytes(&[(b"t.txt", tar::EntryType::Regular, b"x", None)]);
        fs::write(tmp.path().join("b.tgz"), gzip(&tar)).unwrap();
        fs::write(tmp.path().join("c.zip"), "not a zip").unwrap();
        let mut app = app_in(tmp.path());
        let lines = |doc: &TextDoc| -> Vec<String> {
            doc.lines
                .iter()
                .map(std::string::ToString::to_string)
                .collect()
        };
        select_name(&mut app, "a.zip");
        let _ = app.apply(Command::ToggleTextPreview);
        assert!(
            preview_text(&app).starts_with("a.zip: zip archive: 2 item(s), "),
            "{}",
            preview_text(&app)
        );
        let Some(PreviewContent::Text(doc)) = app.text_preview.as_ref().map(|p| &p.content) else {
            panic!("a listing expected");
        };
        assert!(lines(doc).iter().any(|l| l.ends_with("  dir/f.txt")));
        select_name(&mut app, "b.tgz");
        app.sync_text_preview();
        assert!(
            preview_text(&app).starts_with("b.tgz: tar.gz archive: 1 item(s), "),
            "{}",
            preview_text(&app)
        );
        // Not an archive after all: said in the preview, not as an error.
        select_name(&mut app, "c.zip");
        app.sync_text_preview();
        assert!(
            preview_text(&app).starts_with("Cannot read the archive: "),
            "{}",
            preview_text(&app)
        );
        assert!(app.message.is_none());

        // `Enter` goes into it, like into a folder (#204).
        let _ = app.apply(Command::ToggleTextPreview);
        select_name(&mut app, "a.zip");
        let _ = app.apply(Command::Open);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(app.current_pane().current_dir(), tmp.path().join("a.zip"));
        assert_eq!(names(&app), ["dir"]);
    }

    #[test]
    fn the_viewer_opens_at_once_and_shows_a_slow_file_when_read() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("slow.rs"), "fn slow() {}\n").unwrap();
        fs::write(tmp.path().join("slow2.txt"), "two\n").unwrap();
        let (mut app, open) = slow_app(tmp.path());
        select_name(&mut app, "slow.rs");
        let start = std::time::Instant::now();
        let _ = app.apply(Command::Open);
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        let doc = |app: &App| match &app.mode {
            Mode::Viewer { doc, .. } => format!("{}: {}", doc.title, doc.lines[0]),
            _ => "no viewer".into(),
        };
        assert_eq!(doc(&app), "slow.rs: Loading…");
        let _ = app.apply(Command::MoveDown(3));
        open.store(true, std::sync::atomic::Ordering::SeqCst);
        poll_until(&mut app, |app| !app.text_loading());
        assert_eq!(doc(&app), "slow.rs: fn slow() {}");
        assert!(matches!(
            &app.mode,
            Mode::Viewer { doc, offset: 0, .. } if doc.renderer == Renderer::Syntax("Rust".into())
        ));

        // Left before it was read: the result is not shown.
        let _ = app.apply(Command::Back);
        open.store(false, std::sync::atomic::Ordering::SeqCst);
        select_name(&mut app, "slow2.txt");
        let _ = app.apply(Command::Open);
        assert_eq!(doc(&app), "slow2.txt: Loading…");
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
        app.poll_text_loads();
        assert!(!app.text_loading());
        open.store(true, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!app.poll_text_loads());
        assert!(matches!(app.mode, Mode::Filer));
    }

    #[test]
    fn the_viewer_read_goes_on_under_the_key_help() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("slow.txt"), "slow\n").unwrap();
        let (mut app, open) = slow_app(tmp.path());
        let _ = app.apply(Command::Open);
        let _ = app.apply(Command::Help);
        assert!(matches!(app.mode, Mode::Help { .. }));
        open.store(true, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(!app.poll_text_loads(), "not shown under the help");
        assert!(!app.text_loading(), "kept, so the loop need not wake");
        assert!(app.viewer_ready.is_some());
        let _ = app.apply(Command::Back);
        assert!(app.poll_text_loads());
        assert!(matches!(
            &app.mode,
            Mode::Viewer { doc, .. } if doc.lines[0].to_string() == "slow"
        ));
    }

    #[test]
    fn the_preview_reads_an_entry_once_until_it_changes() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a.rs"), "fn a() {}\n").unwrap();
        fs::write(tmp.path().join("b.txt"), "b\n").unwrap();
        fs::create_dir(tmp.path().join("empty")).unwrap();
        let slow = crate::text_load::slow::SlowFs::default();
        let opens = Arc::clone(&slow.opens);
        let fs: Arc<dyn crate::vfs::Fs> = Arc::new(slow);
        let mut app = app_in(tmp.path());
        app.left =
            Pane::with_fs(fs, crate::vfs::Location::Local(tmp.path().to_path_buf())).unwrap();
        let _ = app.apply(Command::ToggleTextPreview);
        for name in ["a.rs", "a.rs", "b.txt", "b.txt", "a.rs"] {
            select_name(&mut app, name);
            app.sync_text_preview();
            app.sync_text_preview();
        }
        assert_eq!(opens.load(std::sync::atomic::Ordering::SeqCst), 3);
        assert_eq!(preview_text(&app), "a.rs: fn a() {}");
        // An empty folder has no entry to show.
        let _ = app.apply(Command::ChangeDir(tmp.path().join("empty")));
        app.sync_text_preview();
        assert_eq!(preview_text(&app), "");
    }

    #[test]
    fn a_fifo_is_not_read() {
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("pipe");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .is_ok_and(|s| s.success());
        if !made {
            return; // no mkfifo here
        }
        let mut app = app_in(tmp.path());
        app.text_loads.threaded = true;
        app.viewer_load.threaded = true;
        let _ = app.apply(Command::ToggleTextPreview);
        assert_eq!(preview_text(&app), "Not a regular file");
        assert!(!app.text_loading());
        let _ = app.apply(Command::ToggleTextPreview);
        let _ = app.apply(Command::Open);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(message(&app), "Not a regular file: pipe");
        assert!(!app.text_loading());
    }

    #[test]
    fn a_viewer_read_error_goes_back_to_the_list() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("slow.bin"), [0xffu8, 0xfe, 0]).unwrap();
        let (mut app, open) = slow_app(tmp.path());
        let _ = app.apply(Command::Open);
        open.store(true, std::sync::atomic::Ordering::SeqCst);
        poll_until(&mut app, |app| !app.text_loading());
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(
            message(&app),
            "stream did not contain valid UTF-8: slow.bin"
        );
    }

    #[test]
    fn filer_commands_are_ignored_in_other_modes() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::Delete(DeleteKind::Normal));
        let _ = app.apply(Command::Yank);
        assert!(matches!(app.mode, Mode::Sort { .. }));
        assert!(app.clipboard.paths.is_empty());
    }

    fn last_copy() -> Option<String> {
        crate::clipboard::LAST_COPY.with(|c| c.borrow_mut().take())
    }

    #[test]
    fn copy_at_paths_copies_marked_entries_relative_to_launch_dir() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::MoveDown(3));
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::MoveUp(2));
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::CopyAtPaths);
        assert_eq!(last_copy().as_deref(), Some("@b @d"));
        assert!(marked(&app).is_empty());
        assert_eq!(app.message.as_ref().unwrap().text, "Copied 2 path(s)");
    }

    #[test]
    fn copy_at_paths_without_marks_uses_the_cursor_entry() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::MoveDown(2));
        let _ = app.apply(Command::CopyAtPaths);
        assert_eq!(last_copy().as_deref(), Some("@c"));
        assert_eq!(app.message.as_ref().unwrap().text, "Copied 1 path(s)");
    }

    #[test]
    fn copy_at_paths_is_ignored_outside_the_file_list() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::CopyAtPaths);
        assert_eq!(last_copy(), None);
    }

    /// `Y` with `[agent] claude_ide` (#25): to the connected Claude Code
    /// as `@` mentions, else as before.
    #[cfg(unix)]
    mod claude_ide {
        use super::*;
        use crate::claude_ide::tests::{
            call, connect_ready, next_or_ping, open_diff, read_json, start,
        };
        use serde_json::{json, Value};
        use std::net::TcpStream;
        use tungstenite::WebSocket;

        struct Setup {
            app: App,
            ws: Option<WebSocket<TcpStream>>,
            _locks: tempfile::TempDir,
        }

        /// kura in `dir` with the server on (its lock files elsewhere),
        /// and a Claude Code connected if `connect`.
        fn setup(dir: &Path, connect: bool) -> Setup {
            let locks = tempfile::tempdir().unwrap();
            let (ide, path, lock) = start(locks.path(), vec![dir.to_path_buf()]);
            let ws = connect.then(|| connect_ready(&ide, &lock, &path));
            let mut app = app_in(dir);
            app.claude_ide = Some(ide);
            Setup {
                app,
                ws,
                _locks: locks,
            }
        }

        fn mentioned(ws: &mut WebSocket<TcpStream>, n: usize) -> Vec<Value> {
            (0..n).map(|_| read_json(ws)["params"].clone()).collect()
        }

        #[test]
        fn y_mentions_the_marked_entries_while_connected() {
            let tmp = abcd();
            let mut s = setup(tmp.path(), true);
            let _ = s.app.apply(Command::MoveDown(1));
            let _ = s.app.apply(Command::ToggleMark);
            let _ = s.app.apply(Command::MoveDown(2));
            let _ = s.app.apply(Command::ToggleMark);
            let _ = s.app.apply(Command::CopyAtPaths);
            let path = |n: &str| tmp.path().join(n).to_str().unwrap().to_string();
            assert_eq!(
                mentioned(s.ws.as_mut().unwrap(), 2),
                [
                    json!({"filePath": path("b")}),
                    json!({"filePath": path("d")})
                ]
            );
            assert_eq!(message(&s.app), "Sent 2 path(s) to Claude Code");
            assert!(marked(&s.app).is_empty());
            // Not copied as well.
            assert_eq!(last_copy(), None);
        }

        #[test]
        fn y_without_marks_mentions_the_cursor_entry_folders_too() {
            let tmp = abcd();
            fs::create_dir(tmp.path().join("dir")).unwrap();
            let mut s = setup(tmp.path(), true);
            while selected_name(&s.app) != "dir" {
                let _ = s.app.apply(Command::MoveDown(1));
            }
            let _ = s.app.apply(Command::CopyAtPaths);
            let dir = tmp.path().join("dir").to_str().unwrap().to_string();
            assert_eq!(
                mentioned(s.ws.as_mut().unwrap(), 1),
                [json!({"filePath": dir})]
            );
        }

        #[test]
        fn y_copies_as_before_while_not_connected_and_says_so() {
            let tmp = abcd();
            let mut s = setup(tmp.path(), false);
            let _ = s.app.apply(Command::CopyAtPaths);
            assert_eq!(last_copy().as_deref(), Some("@a"));
            assert_eq!(
                message(&s.app),
                "Copied 1 path(s) (Claude Code not connected)"
            );
        }

        #[test]
        fn y_copies_as_before_when_the_feature_is_off() {
            let tmp = abcd();
            let mut app = app_in(tmp.path());
            let _ = app.apply(Command::CopyAtPaths);
            assert_eq!(last_copy().as_deref(), Some("@a"));
            assert_eq!(message(&app), "Copied 1 path(s)");
        }

        #[test]
        fn y_refuses_entries_on_an_ssh_host_or_in_an_archive() {
            use crate::vfs::{mem::MemFs, Location};
            let tmp = abcd();
            let mut s = setup(tmp.path(), true);
            let fs = MemFs::with(&["/r"], &[("/r/a.txt", "hello")]);
            let remote = Location::Remote {
                host: "web".into(),
                path: "/r".into(),
            };
            let archive = Location::Archive {
                outer: Box::new(Location::Local(tmp.path().join("x.zip"))),
                path: "/r".into(),
            };
            for location in [remote, archive] {
                s.app.left = Pane::with_fs(Arc::<MemFs>::clone(&fs), location).unwrap();
                s.app.message = None;
                let _ = s.app.apply(Command::CopyAtPaths);
                assert_eq!(message(&s.app), crate::claude_ide::LOCAL_ONLY.en);
                assert_eq!(last_copy(), None);
            }
            // Nothing reached Claude Code: the next message is a later
            // mention from the local pane.
            s.app.left = Pane::new(tmp.path().to_path_buf()).unwrap();
            let _ = s.app.apply(Command::CopyAtPaths);
            let a = tmp.path().join("a").to_str().unwrap().to_string();
            assert_eq!(
                mentioned(s.ws.as_mut().unwrap(), 1),
                [json!({"filePath": a})]
            );
        }

        #[test]
        fn y_refuses_paths_denied_to_ai() {
            let tmp = abcd();
            let mut s = setup(tmp.path(), true);
            s.app.guard = deny_policy(tmp.path(), &["a"]);
            let _ = s.app.apply(Command::CopyAtPaths);
            assert!(message(&s.app).starts_with("Not sent to Claude Code"));
            assert!(message(&s.app).contains(crate::ade::DENIED_WARNING.en));
            let _ = s.app.apply(Command::MoveDown(1));
            let _ = s.app.apply(Command::CopyAtPaths);
            let b = tmp.path().join("b").to_str().unwrap().to_string();
            // `a` never went.
            assert_eq!(
                mentioned(s.ws.as_mut().unwrap(), 1),
                [json!({"filePath": b})]
            );
        }

        fn send(ws: &mut WebSocket<TcpStream>, msg: &Value) {
            ws.send(tungstenite::Message::text(msg.to_string()))
                .unwrap();
        }

        /// Poll kura until `f` holds.
        fn until(app: &mut App, mut f: impl FnMut(&App) -> bool) -> bool {
            crate::claude_ide::tests::wait_for(|| {
                let _ = app.poll_claude_ide();
                f(app)
            })
        }

        fn viewer_lines(app: &App) -> Vec<String> {
            match &app.mode {
                Mode::Viewer {
                    doc, diff: true, ..
                } => doc.lines.iter().map(ToString::to_string).collect(),
                _ => Vec::new(),
            }
        }

        fn in_diff(app: &App) -> bool {
            matches!(app.mode, Mode::Viewer { diff: true, .. })
        }

        #[test]
        fn claude_codes_edit_opens_as_a_diff_and_goes_when_answered() {
            let tmp = abcd();
            let mut s = setup(tmp.path(), true);
            let ws = s.ws.as_mut().unwrap();
            let a = tmp.path().join("a").to_str().unwrap().to_string();
            send(ws, &open_diff(5, &a, "A\n", "t1"));
            assert!(until(&mut s.app, in_diff));
            let lines = viewer_lines(&s.app);
            assert!(lines.contains(&"-a".to_string()), "{lines:?}");
            assert!(lines.contains(&"+A".to_string()), "{lines:?}");
            // kura answers nothing; the user answers in Claude Code.
            assert_eq!(next_or_ping(ws)["id"], 999);
            // Answered there: Claude Code closes it.
            send(ws, &call(6, "close_tab", json!({"tab_name": "t1"})));
            assert!(until(&mut s.app, |app| matches!(app.mode, Mode::Filer)));
            // The file itself is untouched.
            assert_eq!(fs::read_to_string(tmp.path().join("a")).unwrap(), "a");
        }

        #[test]
        fn a_new_file_shows_all_its_lines_added() {
            let tmp = abcd();
            let mut s = setup(tmp.path(), true);
            let ws = s.ws.as_mut().unwrap();
            let n = tmp.path().join("new.txt").to_str().unwrap().to_string();
            send(ws, &open_diff(5, &n, "1\n2\n", "t1"));
            assert!(until(&mut s.app, in_diff));
            let lines = viewer_lines(&s.app);
            assert!(lines.contains(&"--- /dev/null".to_string()), "{lines:?}");
            assert!(lines.contains(&"+1".to_string()) && lines.contains(&"+2".to_string()));
            send(ws, &call(6, "closeAllDiffTabs", json!({})));
            assert!(until(&mut s.app, |app| matches!(app.mode, Mode::Filer)));
        }

        #[test]
        fn a_diff_waits_while_the_user_is_elsewhere() {
            let tmp = abcd();
            let mut s = setup(tmp.path(), true);
            let _ = s.app.apply(Command::SortMenu);
            let a = tmp.path().join("a").to_str().unwrap().to_string();
            send(s.ws.as_mut().unwrap(), &open_diff(5, &a, "A\n", "t1"));
            assert!(until(&mut s.app, |app| message(app)
                .contains("back in the file list")));
            std::thread::sleep(std::time::Duration::from_millis(100));
            let _ = s.app.poll_claude_ide();
            assert!(matches!(s.app.mode, Mode::Sort { .. }));
            let _ = s.app.apply(Command::Back);
            assert!(until(&mut s.app, in_diff));
            // Closed by the user: it does not open again by itself.
            let _ = s.app.apply(Command::Back);
            let _ = s.app.poll_claude_ide();
            assert!(matches!(s.app.mode, Mode::Filer));
        }

        #[test]
        fn edits_kura_cannot_show_are_answered_not_implemented_and_said_loudly() {
            let tmp = abcd();
            let big = tmp.path().join("big");
            fs::write(&big, vec![b'x'; 1 << 21]).unwrap();
            let mut s = setup(tmp.path(), true);
            let ws = s.ws.as_mut().unwrap();
            let path = |n: &str| tmp.path().join(n).to_str().unwrap().to_string();
            for (id, file) in [(6, path("big")), (7, "rel/x".to_string())] {
                send(ws, &open_diff(id, &file, "A\n", "t"));
                assert!(until(&mut s.app, |app| message(app)
                    .contains("Cannot show the diff")));
                // Claude Code shows none either: the user is told so, as an
                // error.
                assert!(message(&s.app).contains("answer No if unsure"));
                assert!(s
                    .app
                    .message
                    .as_ref()
                    .is_some_and(|m| m.level == crate::app::MessageLevel::Error));
                let reply = read_json(ws);
                assert_eq!(reply["id"], id);
                // "Not implemented": Claude Code keeps its own Yes / No.
                assert_eq!(reply["error"]["code"], -32601);
                assert!(reply.get("result").is_none());
                s.app.message = None;
            }
            assert!(matches!(s.app.mode, Mode::Filer));
        }

        #[test]
        fn a_diff_cut_short_says_so_in_its_title() {
            let tmp = abcd();
            let mut s = setup(tmp.path(), true);
            let n = tmp.path().join("long").to_str().unwrap().to_string();
            let long: String = (0..crate::claude_diff::MAX_SHOWN_LINES + 10)
                .map(|i| format!("{i}\n"))
                .collect();
            send(s.ws.as_mut().unwrap(), &open_diff(5, &n, &long, "t1"));
            assert!(until(&mut s.app, in_diff));
            let Mode::Viewer { doc, .. } = &s.app.mode else {
                unreachable!()
            };
            assert!(doc.title.contains("lines only"), "{}", doc.title);
        }

        /// A reader that hangs, as on a hung mount, until `open` is told;
        /// paths ending in `boom` panic instead.
        fn hanging_reader(
            app: &mut App,
        ) -> std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)> {
            let gate =
                std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
            let g = std::sync::Arc::clone(&gate);
            app.claude_ide.as_mut().unwrap().diffs.read = std::sync::Arc::new(move |p| {
                assert!(!p.ends_with("boom"), "boom");
                let (open, cv) = &*g;
                let mut o = open.lock().unwrap();
                while !*o {
                    o = cv.wait(o).unwrap();
                }
                crate::claude_diff::read_old(p)
            });
            gate
        }

        fn running(app: &App) -> usize {
            app.claude_ide.as_ref().unwrap().diffs.running()
        }

        #[test]
        fn diffs_held_by_a_hung_mount_are_limited() {
            let tmp = abcd();
            let mut s = setup(tmp.path(), true);
            let gate = hanging_reader(&mut s.app);
            let max = crate::claude_diff::MAX_RUNNING;
            let a = tmp.path().join("a").to_str().unwrap().to_string();
            let ws = s.ws.as_mut().unwrap();
            for i in 0..max {
                send(ws, &open_diff(i as u64, &a, "A\n", &format!("t{i}")));
            }
            assert!(until(&mut s.app, |app| running(app) == max));
            // One more: no thread started, answered -32601, said loudly.
            send(ws, &open_diff(50, &a, "A\n", "t50"));
            assert!(until(&mut s.app, |app| message(app).contains("(busy)")));
            assert!(message(&s.app).contains("Claude Code shows none either"));
            let reply = read_json(ws);
            assert_eq!(
                (reply["id"].clone(), reply["error"]["code"].clone()),
                (json!(50), json!(-32601))
            );
            assert_eq!(running(&s.app), max);
            // The mount comes back: the threads end, and are counted so.
            *gate.0.lock().unwrap() = true;
            gate.1.notify_all();
            assert!(until(&mut s.app, |app| running(app) == 0 && in_diff(app)));
            // The held ones are not answered.
            assert_eq!(next_or_ping(ws)["id"], 999);
        }

        #[test]
        fn a_diff_thread_that_panics_is_no_longer_counted() {
            let tmp = abcd();
            let mut s = setup(tmp.path(), true);
            let _gate = hanging_reader(&mut s.app);
            let boom = tmp.path().join("boom").to_str().unwrap().to_string();
            let ws = s.ws.as_mut().unwrap();
            for i in 0..=crate::claude_diff::MAX_RUNNING {
                send(ws, &open_diff(i as u64, &boom, "A\n", &format!("t{i}")));
                assert!(until(&mut s.app, |app| message(app).contains("internal error")));
                assert_eq!(read_json(ws)["error"]["code"], -32601);
                s.app.message = None;
            }
            assert_eq!(running(&s.app), 0);
        }

        #[test]
        fn paths_denied_to_ai_are_shown_to_the_user() {
            let tmp = abcd();
            let mut s = setup(tmp.path(), true);
            s.app.guard = deny_policy(tmp.path(), &["a"]);
            let ws = s.ws.as_mut().unwrap();
            let a = tmp.path().join("a").to_str().unwrap().to_string();
            send(ws, &open_diff(5, &a, "A\n", "t1"));
            assert!(until(&mut s.app, in_diff));
            assert!(viewer_lines(&s.app).contains(&"+A".to_string()));
            // Nothing goes back to Claude Code.
            assert_eq!(next_or_ping(ws)["id"], 999);
        }

        #[test]
        fn past_the_limit_the_oldest_diff_goes_unanswered() {
            let tmp = abcd();
            let mut s = setup(tmp.path(), true);
            // Elsewhere, so that the diffs wait.
            let _ = s.app.apply(Command::SortMenu);
            let ws = s.ws.as_mut().unwrap();
            let a = tmp.path().join("a").to_str().unwrap().to_string();
            let max = crate::claude_diff::MAX_DIFFS;
            for i in 0..=max {
                send(
                    ws,
                    &open_diff(i as u64, &a, &format!("{i}\n"), &format!("t{i}")),
                );
                // One at a time: not past [`MAX_RUNNING`] being made.
                let tab = format!("t{i}");
                assert!(until(&mut s.app, |app| running(app) == 0
                    && app.claude_ide.as_ref().unwrap().diffs.tabs().last()
                        == Some(&tab)));
            }
            assert!(until(&mut s.app, |app| message(app)
                .contains("opens back in the file list")
                && app.claude_ide.as_ref().unwrap().diffs.tabs().last()
                    == Some(&format!("t{max}"))));
            let tabs = s.app.claude_ide.as_ref().unwrap().diffs.tabs();
            assert_eq!(tabs.len(), max);
            assert_eq!(tabs[0], "t1");
            // None answered, not even the one dropped.
            assert_eq!(next_or_ping(ws)["id"], 999);
            // The oldest kept opens first.
            let _ = s.app.apply(Command::Back);
            assert!(until(&mut s.app, in_diff));
            assert!(viewer_lines(&s.app).contains(&"+1".to_string()));
        }

        #[test]
        fn send_confirm_asks_before_y_sends_to_claude_code() {
            let tmp = abcd();
            let mut s = setup(tmp.path(), true);
            s.app.claude_ide.as_mut().unwrap().confirm = true;
            let _ = s.app.apply(Command::CopyAtPaths);
            match &s.app.mode {
                Mode::SendTarget { targets, .. } => {
                    assert_eq!(targets.len(), 1);
                    assert_eq!(targets[0].label(), "Claude Code (/ide)");
                }
                _ => panic!("no send dialog"),
            }
            // Cancelled: nothing sent.
            let _ = s.app.apply(Command::Back);
            assert!(matches!(s.app.mode, Mode::Filer));
            let ws = s.ws.as_mut().unwrap();
            assert_eq!(next_or_ping(ws)["id"], 999);
            // Confirmed: sent.
            let _ = s.app.apply(Command::CopyAtPaths);
            let _ = s.app.apply(Command::SendConfirm);
            let a = tmp.path().join("a").to_str().unwrap().to_string();
            assert_eq!(
                mentioned(s.ws.as_mut().unwrap(), 1),
                [json!({"filePath": a})]
            );
            assert_eq!(message(&s.app), "Sent 1 path(s) to Claude Code");
        }

        #[test]
        fn the_lock_file_lists_the_start_folders_but_never_root_or_home() {
            let tmp = abcd();
            fs::create_dir(tmp.path().join("sub")).unwrap();
            let mut app = app_in(tmp.path());
            app.right = Pane::new(tmp.path().join("sub")).unwrap();
            let folders =
                |app: &App, home: &Path| crate::claude_ide::workspace_folders(app, Some(home));
            let elsewhere = Path::new("/nonexistent-home");
            assert_eq!(
                folders(&app, elsewhere),
                [tmp.path().to_path_buf(), tmp.path().join("sub")]
            );
            // A Claude Code anywhere below `/` or the home folder would
            // take kura for its IDE.
            app.right = Pane::new(PathBuf::from("/")).unwrap();
            assert_eq!(folders(&app, elsewhere), [tmp.path().to_path_buf()]);
            assert_eq!(folders(&app, tmp.path()), Vec::<PathBuf>::new());
            // Nor a folder denied to AI.
            app.right = Pane::new(tmp.path().join("sub")).unwrap();
            app.guard = deny_policy(tmp.path(), &["sub"]);
            assert_eq!(folders(&app, elsewhere), [tmp.path().to_path_buf()]);
        }
    }

    /// Only `dir` allowed to AI, with these `[ai] deny` entries.
    fn deny_policy(dir: &Path, deny: &[&str]) -> crate::guard::Policy {
        let src = crate::guard::Sources {
            launch_dir: dir.to_path_buf(),
            deny: deny.iter().map(std::string::ToString::to_string).collect(),
            ..Default::default()
        };
        crate::guard::Policy::build(&src).0
    }

    #[test]
    fn copying_a_path_denied_to_ai_warns() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        app.guard = deny_policy(tmp.path(), &["a"]);
        let _ = app.apply(Command::CopyAtPaths);
        assert_eq!(last_copy().as_deref(), Some("@a"));
        assert!(message(&app).contains(crate::ade::DENIED_WARNING.en));
        let _ = app.apply(Command::MoveDown(1));
        let _ = app.apply(Command::CopyAtPaths);
        assert_eq!(message(&app), "Copied 1 path(s)");
    }

    #[test]
    fn copy_at_paths_in_herdr_core_uses_the_clipboard() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        app.ade = crate::ade::Ade::HerdrCore {
            terminal_id: "t7".into(),
        };
        let _ = app.apply(Command::CopyAtPaths);
        assert_eq!(last_copy().as_deref(), Some("@a"));
    }

    #[cfg(unix)]
    mod herdr {
        use super::*;
        use crate::ade::tests::FakeHerdr;
        use crate::ade::Ade;
        use serde_json::{json, Value};

        fn sent_texts(fake: &FakeHerdr) -> Vec<Value> {
            fake.requests
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r["method"] == "pane.send_text")
                .map(|r| r["params"].clone())
                .collect()
        }

        fn agent(pane: &str, cwd: &Path) -> Value {
            json!({"pane_id": pane, "workspace_id": "w1", "tab_id": "w1:t1",
                   "agent": "claude", "cwd": cwd})
        }

        #[test]
        fn sends_marked_entries_to_the_only_agent() {
            let tmp = abcd();
            let Some(fake) = FakeHerdr::with_agents(json!([
                // kura's own pane is never a target.
                agent("w1:p1", tmp.path()),
                agent("w1:p2", tmp.path()),
            ])) else {
                return;
            };
            let mut app = app_in(tmp.path());
            app.ade = Ade::Herdr(fake.env());
            let _ = app.apply(Command::MoveDown(1));
            let _ = app.apply(Command::ToggleMark);
            let _ = app.apply(Command::MoveDown(1));
            let _ = app.apply(Command::ToggleMark);
            let _ = app.apply(Command::CopyAtPaths);
            assert_eq!(
                sent_texts(&fake),
                [json!({"pane_id": "w1:p2", "text": "@b @c "})]
            );
            assert!(marked(&app).is_empty());
            assert_eq!(
                app.message.as_ref().unwrap().text,
                "Sent 2 path(s) to claude"
            );
            assert_eq!(last_copy(), None);
        }

        #[test]
        fn paths_are_relative_to_the_agent_cwd() {
            let tmp = abcd();
            fs::create_dir(tmp.path().join("sub")).unwrap();
            let Some(fake) =
                FakeHerdr::with_agents(json!([agent("w1:p2", &tmp.path().join("sub"))]))
            else {
                return;
            };
            let mut app = app_in(tmp.path());
            app.ade = Ade::Herdr(fake.env());
            while selected_name(&app) != "a" {
                let _ = app.apply(Command::MoveDown(1));
            }
            let _ = app.apply(Command::CopyAtPaths);
            // `a` is outside the agent's directory, so it stays absolute.
            let text = sent_texts(&fake)[0]["text"].as_str().unwrap().to_string();
            assert_eq!(text, format!("@{} ", tmp.path().join("a").display()));
        }

        #[test]
        fn several_agents_open_the_target_dialog() {
            let tmp = abcd();
            let Some(fake) = FakeHerdr::with_agents(json!([
                agent("w1:p2", tmp.path()),
                agent("w1:p3", tmp.path()),
            ])) else {
                return;
            };
            let mut app = app_in(tmp.path());
            app.ade = Ade::Herdr(fake.env());
            let _ = app.apply(Command::CopyAtPaths);
            assert!(matches!(app.mode, Mode::SendTarget { selected: 0, .. }));
            assert!(sent_texts(&fake).is_empty());
            // Wraps around like the sort menu.
            let _ = app.apply(Command::MoveDown(3));
            assert!(matches!(app.mode, Mode::SendTarget { selected: 1, .. }));
            let _ = app.apply(Command::SendConfirm);
            assert!(matches!(app.mode, Mode::Filer));
            assert_eq!(
                sent_texts(&fake),
                [json!({"pane_id": "w1:p3", "text": "@a "})]
            );
        }

        #[test]
        fn confirm_always_asks_even_for_the_only_agent() {
            let tmp = abcd();
            let Some(fake) = FakeHerdr::with_agents(json!([agent("w1:p2", tmp.path())])) else {
                return;
            };
            let mut app = app_in(tmp.path());
            let mut env = fake.env();
            env.send_confirm_always = true;
            app.ade = Ade::Herdr(env.clone());
            let _ = app.apply(Command::CopyAtPaths);
            assert!(matches!(
                &app.mode,
                Mode::SendTarget { targets, selected: 0, .. } if targets.len() == 1
            ));
            assert!(sent_texts(&fake).is_empty());
            let _ = app.apply(Command::Back);
            assert!(matches!(app.mode, Mode::Filer));
            assert!(sent_texts(&fake).is_empty());

            let _ = app.apply(Command::CopyAtPaths);
            let _ = app.apply(Command::SendConfirm);
            assert!(matches!(app.mode, Mode::Filer));
            assert_eq!(
                sent_texts(&fake),
                [json!({"pane_id": "w1:p2", "text": "@a "})]
            );
        }

        #[test]
        fn a_path_denied_to_ai_asks_even_for_the_only_agent() {
            let tmp = abcd();
            let Some(fake) = FakeHerdr::with_agents(json!([agent("w1:p2", tmp.path())])) else {
                return;
            };
            let mut app = app_in(tmp.path());
            app.guard = deny_policy(tmp.path(), &["a"]);
            app.ade = Ade::Herdr(fake.env());
            // `a` (the cursor) is denied: the dialog opens with a warning.
            let _ = app.apply(Command::CopyAtPaths);
            assert!(matches!(
                &app.mode,
                Mode::SendTarget { targets, .. } if targets.len() == 1
            ));
            assert!(message(&app).contains(crate::ade::DENIED_WARNING.en));
            assert!(sent_texts(&fake).is_empty());
            let _ = app.apply(Command::Back);
            // `b` is not: sent at once, as before.
            let _ = app.apply(Command::MoveDown(1));
            let _ = app.apply(Command::CopyAtPaths);
            assert!(matches!(app.mode, Mode::Filer));
            assert_eq!(
                sent_texts(&fake),
                [json!({"pane_id": "w1:p2", "text": "@b "})]
            );
        }

        #[test]
        fn target_dialog_cancel_sends_nothing() {
            let tmp = abcd();
            let Some(fake) = FakeHerdr::with_agents(json!([
                agent("w1:p2", tmp.path()),
                agent("w1:p3", tmp.path()),
            ])) else {
                return;
            };
            let mut app = app_in(tmp.path());
            app.ade = Ade::Herdr(fake.env());
            let _ = app.apply(Command::CopyAtPaths);
            let _ = app.apply(Command::Back);
            assert!(matches!(app.mode, Mode::Filer));
            let _ = app.apply(Command::SendConfirm);
            assert!(sent_texts(&fake).is_empty());
        }

        #[test]
        fn q_in_the_target_dialog_cancels_without_quitting() {
            use crossterm::event::{KeyCode, KeyEvent};
            let tmp = abcd();
            let Some(fake) = FakeHerdr::with_agents(json!([
                agent("w1:p2", tmp.path()),
                agent("w1:p3", tmp.path()),
            ])) else {
                return;
            };
            let mut app = app_in(tmp.path());
            app.ade = Ade::Herdr(fake.env());
            let _ = app.apply(Command::ToggleMark);
            let _ = app.apply(Command::CopyAtPaths);
            let cmd = crate::input::KeyState::default()
                .translate(&app.mode, KeyEvent::from(KeyCode::Char('q')))
                .unwrap();
            assert!(app.apply(cmd).is_continue());
            assert!(matches!(app.mode, Mode::Filer));
            assert!(sent_texts(&fake).is_empty());
            assert_eq!(marked(&app), [0]);
        }

        #[test]
        fn no_agent_falls_back_to_the_clipboard() {
            let tmp = abcd();
            let Some(fake) = FakeHerdr::with_agents(json!([agent("w1:p1", tmp.path())])) else {
                return;
            };
            let mut app = app_in(tmp.path());
            app.ade = Ade::Herdr(fake.env());
            let _ = app.apply(Command::CopyAtPaths);
            assert_eq!(last_copy().as_deref(), Some("@a"));
            assert_eq!(
                app.message.as_ref().unwrap().text,
                "No agent pane found; copied 1 path(s)"
            );
        }

        #[test]
        fn unreachable_herdr_reports_an_error() {
            let tmp = abcd();
            let mut app = app_in(tmp.path());
            let _ = app.apply(Command::ToggleMark);
            app.ade = Ade::Herdr(crate::ade::HerdrEnv {
                socket: tmp.path().join("missing.sock"),
                pane_id: None,
                workspace_id: None,
                tab_id: None,
                send_confirm_always: false,
            });
            let _ = app.apply(Command::CopyAtPaths);
            let msg = app.message.as_ref().unwrap();
            assert_eq!(msg.level, MessageLevel::Error);
            assert!(msg.text.starts_with("Send failed: herdr: "), "{}", msg.text);
            assert_eq!(last_copy(), None);
            // The marks stay for another try.
            assert_eq!(marked(&app), [0]);
        }

        #[test]
        fn failed_send_keeps_the_marks() {
            let tmp = abcd();
            let Some(fake) = FakeHerdr::start(|req| {
                let id = req["id"].clone();
                Some(match req["method"].as_str() {
                    Some("agent.list") => json!({"id": id, "result": {"type": "agent_list",
                        "agents": [{"pane_id": "w1:p2", "workspace_id": "w1", "tab_id": "w1:t1"}]}}),
                    _ => json!({"id": id, "error": {"code": "not_found", "message": "pane gone"}}),
                })
            }) else {
                return;
            };
            let mut app = app_in(tmp.path());
            app.ade = Ade::Herdr(fake.env());
            let _ = app.apply(Command::ToggleMark);
            let _ = app.apply(Command::CopyAtPaths);
            assert_eq!(
                app.message.as_ref().unwrap().text,
                "Send failed: herdr: pane gone"
            );
            assert_eq!(marked(&app), [0]);
        }
    }

    /// `Y` in a real tmux of the test's own ([`crate::ade::tmux::tests`]).
    #[cfg(unix)]
    mod tmux {
        use super::*;
        use crate::ade::tmux::tests::TestServer;
        use crate::ade::Ade;

        /// Let the event loop pick up `Y`'s background job.
        fn wait_for_send(app: &mut App) {
            let start = std::time::Instant::now();
            while app.ade_sends.busy() {
                assert!(start.elapsed() < std::time::Duration::from_secs(10));
                app.poll_ade_sends();
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }

        #[test]
        fn sends_marked_entries_to_the_agent_pane() {
            let tmp = abcd();
            // tmux reports the agent's directory without symlinks.
            let dir = tmp.path().canonicalize().unwrap();
            let Some(server) = TestServer::start() else {
                return;
            };
            let Some(w) = server.with_agent(&dir) else {
                return;
            };
            let mut app = app_in(&dir);
            app.ade = Ade::Tmux(w.env.clone());
            let _ = app.apply(Command::MoveDown(1));
            let _ = app.apply(Command::ToggleMark);
            let _ = app.apply(Command::MoveDown(1));
            let _ = app.apply(Command::ToggleMark);
            let _ = app.apply(Command::CopyAtPaths);
            // Off the event loop: the key returns before tmux is asked.
            assert!(app.ade_sends.busy());
            wait_for_send(&mut app); // the agents
            wait_for_send(&mut app); // the typing
            assert_eq!(message(&app), "Sent 2 path(s) to codex");
            let (shown, cursor_y) = server.shown(&w.agent_pane, "@c");
            assert_eq!(shown, "@b @c");
            assert_eq!(cursor_y, "0");
            assert!(marked(&app).is_empty());
            assert_eq!(last_copy(), None);
        }

        #[test]
        fn unmarks_the_pane_it_sent_from_after_tab() {
            let tmp = abcd();
            let dir = tmp.path().canonicalize().unwrap();
            let Some(server) = TestServer::start() else {
                return;
            };
            let Some(w) = server.with_agent(&dir) else {
                return;
            };
            let mut app = app_in(&dir);
            app.ade = Ade::Tmux(w.env.clone());
            let _ = app.apply(Command::ToggleMark);
            assert_eq!(app.active, PaneType::Left);
            let _ = app.apply(Command::CopyAtPaths);
            // `Tab` while kura waits for tmux, then mark in the other pane.
            app.switch_pane();
            let _ = app.apply(Command::ToggleMark);
            wait_for_send(&mut app);
            assert_eq!(message(&app), "Sent 1 path(s) to codex");
            assert!(app.left.marked.is_empty(), "{:?}", app.left.marked);
            assert_eq!(app.right.marked.len(), 1);
        }

        #[test]
        fn a_second_y_waits_for_the_first() {
            let tmp = abcd();
            let dir = tmp.path().canonicalize().unwrap();
            let Some(server) = TestServer::start() else {
                return;
            };
            let Some(w) = server.with_agent(&dir) else {
                return;
            };
            let mut app = app_in(&dir);
            app.ade = Ade::Tmux(w.env.clone());
            let _ = app.apply(Command::CopyAtPaths);
            // The agents came back; the typing is on its way.
            let start = std::time::Instant::now();
            while !app.poll_ade_sends() {
                assert!(start.elapsed() < std::time::Duration::from_secs(10));
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(app.ade_sends.busy());
            let _ = app.apply(Command::CopyAtPaths);
            assert_eq!(
                message(&app),
                "Still sending to the agent: try again when it is done"
            );
            wait_for_send(&mut app);
            assert_eq!(message(&app), "Sent 1 path(s) to codex");
            // Typed once.
            std::thread::sleep(std::time::Duration::from_millis(300));
            let (shown, _) = server.shown(&w.agent_pane, "@a");
            assert_eq!(shown, "@a");
        }

        #[test]
        fn copies_instead_while_the_panes_are_synchronized() {
            let tmp = abcd();
            let dir = tmp.path().canonicalize().unwrap();
            let Some(server) = TestServer::start() else {
                return;
            };
            let Some(w) = server.with_agent(&dir) else {
                return;
            };
            server.synchronize(true);
            let mut app = app_in(&dir);
            app.ade = Ade::Tmux(w.env.clone());
            let _ = app.apply(Command::CopyAtPaths);
            wait_for_send(&mut app);
            assert_eq!(
                message(&app),
                "Not typed: the panes are synchronized (synchronize-panes); copied 1 path(s)"
            );
            assert_eq!(last_copy().as_deref(), Some("@a"));
            server.synchronize(false);
            for pane in [&w.kura_pane, &w.agent_pane] {
                assert_eq!(server.out(&["capture-pane", "-p", "-t", pane]), "");
            }
        }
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
    fn toggle_git_filter_shows_changed_entries_only() {
        let tmp = abcd();
        if !git(tmp.path(), &["init", "-q", "-b", "main"]) {
            return;
        }
        assert!(git(tmp.path(), &["add", "."]));
        assert!(git(tmp.path(), &["commit", "-qm", "init"]));
        fs::write(tmp.path().join("c"), "changed").unwrap();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::ToggleGitFilter);
        assert!(app.current_pane().git_filter_active());
        assert_eq!(selected_name(&app), "c");
        assert_eq!(app.current_pane().items.len(), 1);
        // Ignored outside the file list.
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::ToggleGitFilter);
        let _ = app.apply(Command::Back);
        assert!(app.current_pane().git_filter_active());
        let _ = app.apply(Command::ToggleGitFilter);
        assert!(!app.current_pane().git_filter_active());
        assert_eq!(app.current_pane().items.len(), 5); // .git, a, b, c, d
    }

    fn changed(paths: &[std::path::PathBuf]) -> crate::watch::FsEvent {
        crate::watch::FsEvent::Changed(paths.to_vec())
    }

    #[test]
    fn fs_event_refreshes_the_pane_keeping_cursor_and_marks() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::ToggleMark); // a
        let _ = app.apply(Command::MoveDown(2)); // c
        fs::write(tmp.path().join("0new"), "").unwrap();

        // A change elsewhere (or deeper down) does not re-read the listing.
        app.handle_fs_event(&changed(&[tmp.path().join("sub/x")]));
        assert_eq!(names(&app), ["a", "b", "c", "d"]);

        app.handle_fs_event(&changed(&[tmp.path().join("0new")]));
        assert_eq!(names(&app), ["0new", "a", "b", "c", "d"]);
        assert_eq!(names_of(&app.right), names(&app)); // same directory
        assert_eq!(selected_name(&app), "c");
        assert_eq!(marked(&app), vec![1]);
        assert!(app.message.is_none());
    }

    fn names_of(pane: &crate::app::Pane) -> Vec<String> {
        pane.items
            .iter()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn fs_event_refreshes_only_the_pane_showing_the_directory() {
        let tmp = abcd();
        fs::create_dir(tmp.path().join("sub")).unwrap();
        let mut app = app_in(tmp.path());
        app.right.change_dir(tmp.path().join("sub")).unwrap();
        fs::write(tmp.path().join("sub/s"), "").unwrap();
        fs::write(tmp.path().join("e"), "").unwrap();

        app.handle_fs_event(&changed(&[tmp.path().join("sub/s")]));
        assert_eq!(names_of(&app.right), ["s"]);
        assert_eq!(names_of(&app.left), ["sub", "a", "b", "c", "d"]);

        app.handle_fs_event(&crate::watch::FsEvent::Rescan);
        assert_eq!(names_of(&app.left), ["sub", "a", "b", "c", "d", "e"]);
    }

    #[test]
    fn fs_event_for_a_removed_directory_reports_an_error() {
        let tmp = abcd();
        fs::create_dir(tmp.path().join("sub")).unwrap();
        let mut app = app_in(tmp.path());
        app.right.change_dir(tmp.path().join("sub")).unwrap();
        assert_eq!(app.watch_targets().len(), 2);
        fs::remove_dir(tmp.path().join("sub")).unwrap();
        assert_eq!(app.watch_targets(), vec![tmp.path().to_path_buf()]);
        app.handle_fs_event(&changed(&[tmp.path().join("sub")]));
        let msg = app.message.as_ref().unwrap();
        assert_eq!(msg.level, MessageLevel::Error);
        assert!(msg.text.ends_with(": sub"), "{}", msg.text);

        app.handle_fs_event(&crate::watch::FsEvent::Error("boom".into()));
        assert_eq!(app.message.as_ref().unwrap().text, "Watch error: boom");
    }

    #[test]
    fn visual_range_follows_paths_across_refresh() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::MoveDown(1)); // b
        let _ = app.apply(Command::VisualStart);
        let _ = app.apply(Command::MoveDown(1)); // c
        assert_eq!(marked(&app), vec![1, 2]);

        // Entries appear before the anchor and inside the range.
        fs::write(tmp.path().join("0"), "").unwrap();
        fs::write(tmp.path().join("bb"), "").unwrap();
        app.handle_fs_event(&changed(&[tmp.path().join("0"), tmp.path().join("bb")]));
        assert_eq!(names(&app), ["0", "a", "b", "bb", "c", "d"]);
        assert_eq!(selected_name(&app), "c");
        assert_eq!(marked(&app), vec![2, 3, 4]); // b, bb, c
        let _ = app.apply(Command::MoveDown(1)); // d
        assert_eq!(marked(&app), vec![2, 3, 4, 5]);
    }

    #[test]
    fn visual_restarts_at_the_cursor_when_the_anchor_is_removed() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::VisualStart); // a
        let _ = app.apply(Command::MoveDown(2)); // c
        fs::remove_file(tmp.path().join("a")).unwrap();
        app.handle_fs_event(&changed(&[tmp.path().join("a")]));
        assert_eq!(selected_name(&app), "c");
        assert_eq!(marked(&app), vec![1]);
        assert!(matches!(&app.mode, Mode::Visual { anchor } if *anchor == tmp.path().join("c")));
        let _ = app.apply(Command::MoveUp(1)); // b
        assert_eq!(marked(&app), vec![0, 1]);
    }

    #[test]
    fn rename_is_cancelled_when_the_file_is_removed_from_outside() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::MoveDown(1)); // b
        let _ = app.apply(Command::RenameStart);
        let _ = app.apply(Command::InsertChar('z'));
        fs::remove_file(tmp.path().join("b")).unwrap();
        app.handle_fs_event(&changed(&[tmp.path().join("b")]));
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(
            app.message.as_ref().unwrap().text,
            "Rename cancelled: b is gone"
        );
        // A late Enter must not rename the entry now under the cursor.
        let _ = app.apply(Command::RenameCommit);
        assert_eq!(names(&app), ["a", "c", "d"]);
    }

    #[test]
    fn rename_continues_when_other_files_change() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::MoveDown(1)); // b
        let _ = app.apply(Command::RenameStart);
        fs::write(tmp.path().join("0"), "").unwrap();
        app.handle_fs_event(&changed(&[tmp.path().join("0")]));
        let _ = app.apply(Command::InsertChar('z'));
        let _ = app.apply(Command::RenameCommit);
        assert_eq!(names(&app), ["0", "a", "bz", "c", "d"]);
    }

    #[test]
    fn refresh_rereads_both_panes_keeping_cursor_and_marks() {
        let tmp = abcd();
        fs::create_dir(tmp.path().join("sub")).unwrap();
        let mut app = app_in(tmp.path());
        app.right.change_dir(tmp.path().join("sub")).unwrap();
        let _ = app.apply(Command::MoveDown(1)); // a
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::MoveDown(2)); // c
        fs::write(tmp.path().join("0"), "").unwrap();
        fs::write(tmp.path().join("sub/s"), "").unwrap();

        let _ = app.apply(Command::Refresh);
        assert_eq!(names(&app), ["sub", "0", "a", "b", "c", "d"]);
        assert_eq!(names_of(&app.right), ["s"]);
        assert_eq!(selected_name(&app), "c");
        assert_eq!(marked(&app), vec![2]);
        assert_eq!(app.message.as_ref().unwrap().text, "Refreshed");
    }

    #[test]
    fn refresh_reports_a_removed_directory_and_is_filer_only() {
        let tmp = abcd();
        fs::create_dir(tmp.path().join("sub")).unwrap();
        let mut app = app_in(tmp.path());
        app.right.change_dir(tmp.path().join("sub")).unwrap();
        fs::remove_dir(tmp.path().join("sub")).unwrap();
        let _ = app.apply(Command::Refresh);
        let msg = app.message.as_ref().unwrap();
        assert_eq!(msg.level, MessageLevel::Error);
        assert!(msg.text.ends_with(": sub"), "{}", msg.text);

        app.message = None;
        fs::write(tmp.path().join("e"), "").unwrap();
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::Refresh);
        assert!(app.message.is_none());
        assert_eq!(names_of(&app.left), ["a", "b", "c", "d"]); // no "e"
    }

    #[test]
    fn fs_event_keeps_the_hidden_filter() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::ToggleHidden);
        let _ = app.apply(Command::ToggleHidden);
        fs::write(tmp.path().join(".dot"), "").unwrap();
        fs::write(tmp.path().join("e"), "").unwrap();
        app.handle_fs_event(&changed(&[tmp.path().join(".dot"), tmp.path().join("e")]));
        assert_eq!(names(&app), ["a", "b", "c", "d", "e"]);
    }

    #[test]
    fn fs_event_rereads_git_status() {
        let tmp = abcd();
        if !git(tmp.path(), &["init", "-q", "-b", "main"]) {
            return;
        }
        assert!(git(tmp.path(), &["add", "."]));
        assert!(git(tmp.path(), &["commit", "-qm", "init"]));
        let mut app = app_in(tmp.path());
        let status = |app: &App| {
            let pane = app.current_pane();
            let e = pane.items.iter().find(|e| e.file_name() == "c").unwrap();
            pane.git_status_of(e)
        };
        assert_eq!(status(&app), None);
        fs::write(tmp.path().join("c"), "changed").unwrap();
        app.handle_fs_event(&changed(&[tmp.path().join("c")]));
        assert_eq!(status(&app), Some(crate::git::FileStatus::Modified));
    }

    #[test]
    fn new_files_schedule_a_highlight_expiry() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let now = std::time::SystemTime::now();
        // Files from before the session are never highlighted.
        app.session_start = now + std::time::Duration::from_secs(3600);
        assert_eq!(app.next_highlight_expiry(now), None);
        app.session_start = now - std::time::Duration::from_secs(3600);
        let expiry = app.next_highlight_expiry(now).expect("just written");
        assert!(expiry <= crate::watch::RECENT_WINDOW);
    }

    #[test]
    fn shift_l_toggles_the_size_and_date_columns_per_pane() {
        let tmp = abcd();
        fs::create_dir(tmp.path().join("sub")).unwrap();
        let mut app = app_in(tmp.path());
        assert!(app.current_pane().show_columns); // on by default (#205)
        let _ = app.apply(Command::ToggleColumns);
        assert!(!app.current_pane().show_columns);
        assert_eq!(app.message.as_ref().unwrap().text, "Hiding size and date");
        // Kept when changing directory; the other pane is not affected.
        app.current_pane_mut()
            .change_dir(tmp.path().join("sub"))
            .unwrap();
        assert!(!app.current_pane().show_columns);
        assert!(app.left.show_columns != app.right.show_columns);
        let _ = app.apply(Command::ToggleColumns);
        assert!(app.current_pane().show_columns);
        assert_eq!(app.message.as_ref().unwrap().text, "Showing size and date");
        // Ignored outside the file list.
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::ToggleColumns);
        assert!(app.current_pane().show_columns);
    }

    /// A folder `sub` (with `deep/f`, 2 KiB and `g`, 1 KiB) next to `a`..`d`,
    /// the cursor on `sub`.
    fn with_sub() -> (tempfile::TempDir, App) {
        let tmp = abcd();
        fs::create_dir_all(tmp.path().join("sub/deep")).unwrap();
        fs::write(tmp.path().join("sub/deep/f"), [0; 2048]).unwrap();
        fs::write(tmp.path().join("sub/g"), [0; 1024]).unwrap();
        let mut app = app_in(tmp.path());
        let pane = app.current_pane_mut();
        pane.selected = pane
            .items
            .iter()
            .position(|e| e.file_name() == "sub")
            .unwrap();
        (tmp, app)
    }

    fn sub_total(app: &App) -> Option<u64> {
        let pane = app.current_pane();
        let e = &pane.items[pane.selected];
        app.dir_size(pane, e).map(|t| t.bytes)
    }

    #[test]
    fn shift_i_adds_up_the_folder_under_the_cursor() {
        let (_tmp, mut app) = with_sub();
        assert_eq!(sub_total(&app), None);
        let _ = app.apply(Command::CountSizes);
        assert_eq!(sub_total(&app), Some(3072));
        assert_eq!(app.message.as_ref().unwrap().text, "sub: 3.0K in 2 file(s)");
        // Re-reading by hand (`R`) forgets it.
        let _ = app.apply(Command::Refresh);
        assert_eq!(sub_total(&app), None);
    }

    #[test]
    fn shift_i_on_a_file_says_there_is_no_folder() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::CountSizes);
        assert_eq!(app.message.as_ref().unwrap().text, "No folder to count");
        assert!(!app.sizes.active());
    }

    #[test]
    fn shift_i_adds_up_the_marked_folders_only() {
        let (tmp, mut app) = with_sub();
        fs::create_dir(tmp.path().join("two")).unwrap();
        fs::write(tmp.path().join("two/h"), [0; 100]).unwrap();
        app.refresh_all();
        let sub = tmp.path().join("sub");
        let two = tmp.path().join("two");
        let pane = app.current_pane_mut();
        pane.marked
            .extend([sub.clone(), two.clone(), tmp.path().join("a")]);
        let _ = app.apply(Command::CountSizes);
        assert_eq!(
            app.message.as_ref().unwrap().text,
            "2 folders: 3.1K in 3 file(s)"
        );
        assert_eq!(app.sizes.get(None, &sub).unwrap().total.bytes, 3072);
        assert_eq!(app.sizes.get(None, &two).unwrap().total.bytes, 100);
    }

    #[test]
    fn a_change_seen_by_the_watcher_forgets_the_total() {
        let (tmp, mut app) = with_sub();
        let _ = app.apply(Command::CountSizes);
        assert_eq!(sub_total(&app), Some(3072));
        app.handle_fs_event(&crate::watch::FsEvent::Changed(vec![tmp
            .path()
            .join("sub/g")]));
        assert_eq!(sub_total(&app), None);
        // A change reported for the pane's own folder keeps the totals of
        // the folders in it.
        let _ = app.apply(Command::CountSizes);
        app.handle_fs_event(&crate::watch::FsEvent::Changed(vec![tmp
            .path()
            .to_path_buf()]));
        assert_eq!(sub_total(&app), Some(3072));
    }

    #[test]
    fn esc_stops_adding_up_before_it_cancels_a_task() {
        let (tmp, mut app) = with_sub();
        app.sizes.threaded = true;
        app.tasks.hold_for_tests(Vec::new());
        // A walk not polled yet: it runs until then.
        app.sizes.start(
            Arc::new(crate::vfs::LocalFs),
            vec![crate::dir_size::Root {
                place: crate::vfs::Location::Local(tmp.path().join("sub")),
                stamp: None,
            }],
        );
        assert!(app.sizes.active());
        assert!(app.sizes.line().unwrap().contains("Counting"));
        let _ = app.apply(Command::CancelTask);
        assert!(!app.sizes.active());
        assert_eq!(app.message.as_ref().unwrap().text, "Stopped counting");
        assert!(app.tasks.active(), "the task waits on");
    }

    #[test]
    fn toggle_git_filter_outside_repo_reports_it() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        if app.current_pane().git.is_some() {
            return; // the temp dir sits inside a repository on this machine
        }
        let _ = app.apply(Command::ToggleGitFilter);
        assert!(!app.current_pane().git_filter);
        assert_eq!(app.current_pane().items.len(), 4);
        let msg = app.message.as_ref().unwrap();
        assert_eq!(msg.text, "Not a git repository");
    }

    #[test]
    fn toggle_hidden_hides_dot_entries_and_drops_their_marks() {
        let tmp = abcd();
        fs::write(tmp.path().join(".env"), "").unwrap();
        fs::create_dir(tmp.path().join(".cache")).unwrap();
        fs::write(tmp.path().join("a:Zone.Identifier"), "").unwrap();
        let mut app = app_in(tmp.path());
        // Dot files are shown by default, `[startup] hide` is not (#214).
        assert_eq!(app.current_pane().hiding, Hiding::Matches);
        assert_eq!(names(&app), [".cache", ".env", "a", "b", "c", "d"]);
        // `.` once: everything.
        let _ = app.apply(Command::ToggleHidden);
        assert_eq!(app.current_pane().hiding, Hiding::Nothing);
        assert_eq!(
            names(&app),
            [".cache", ".env", "a", "a:Zone.Identifier", "b", "c", "d"]
        );
        assert_eq!(
            app.message.as_ref().unwrap().text,
            "Showing everything, also the names of [startup] hide"
        );
        let _ = app.apply(Command::ToggleMark); // .cache
        let _ = app.apply(Command::MoveDown(3)); // a:Zone.Identifier
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::MoveDown(1)); // b
        let _ = app.apply(Command::ToggleMark);
        // `.` again: dot files and `[startup] hide`.
        let _ = app.apply(Command::ToggleHidden);
        assert_eq!(app.current_pane().hiding, Hiding::All);
        assert_eq!(names(&app), ["a", "b", "c", "d"]);
        assert_eq!(selected_name(&app), "b");
        assert_eq!(app.current_pane().marked, [tmp.path().join("b")].into());
        assert_eq!(
            app.message.as_ref().unwrap().text,
            "Hiding hidden files and the names of [startup] hide"
        );

        // Kept when changing directory; per pane.
        fs::create_dir(tmp.path().join("sub")).unwrap();
        fs::write(tmp.path().join("sub/.x"), "").unwrap();
        fs::write(tmp.path().join("sub/y"), "").unwrap();
        app.current_pane_mut()
            .change_dir(tmp.path().join("sub"))
            .unwrap();
        assert_eq!(names(&app), ["y"]);
        assert_eq!(app.right.hiding, Hiding::Matches);

        // `.` a third time: back to the start.
        let _ = app.apply(Command::ToggleHidden);
        assert_eq!(names(&app), [".x", "y"]);
        assert_eq!(
            app.message.as_ref().unwrap().text,
            "Showing hidden files, hiding the names of [startup] hide"
        );
        // Ignored outside the file list.
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::ToggleHidden);
        assert_eq!(app.current_pane().hiding, Hiding::Matches);
    }

    #[test]
    fn toggle_hidden_without_names_to_hide_only_flips_dot_files() {
        let tmp = abcd();
        fs::write(tmp.path().join(".env"), "").unwrap();
        fs::write(tmp.path().join("a:Zone.Identifier"), "").unwrap();
        let mut app = app_in(tmp.path());
        // `[startup] hide = []`
        app.left.set_hide(Vec::new()).unwrap();
        assert_eq!(
            names(&app),
            [".env", "a", "a:Zone.Identifier", "b", "c", "d"]
        );
        let _ = app.apply(Command::ToggleHidden);
        assert_eq!(app.current_pane().hiding, Hiding::All);
        assert_eq!(names(&app), ["a", "a:Zone.Identifier", "b", "c", "d"]);
        assert_eq!(app.message.as_ref().unwrap().text, "Hiding hidden files");
        let _ = app.apply(Command::ToggleHidden);
        assert_eq!(app.current_pane().hiding, Hiding::Matches);
        assert_eq!(app.message.as_ref().unwrap().text, "Showing hidden files");
    }

    /// Type `text` into the open prompt and press `Enter` on it.
    fn type_pattern(app: &mut App, start: Command, text: &str) {
        let _ = app.apply(start);
        assert!(matches!(app.mode, Mode::Pattern { .. }));
        for c in text.chars() {
            let _ = app.apply(Command::InsertChar(c));
        }
        let _ = app.apply(Command::PatternCommit);
        assert!(matches!(app.mode, Mode::Filer));
    }

    fn info_text(app: &App) -> &str {
        app.message.as_ref().map_or("", |m| m.text.as_str())
    }

    /// `a.jpg`, `b.png`, `c.txt`, `2024-01.md` and the folder `pics.jpg`.
    fn pictures() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["a.jpg", "b.png", "c.txt", "2024-01.md"] {
            fs::write(tmp.path().join(name), "").unwrap();
        }
        fs::create_dir(tmp.path().join("pics.jpg")).unwrap();
        tmp
    }

    #[test]
    fn plus_and_minus_mark_and_unmark_by_pattern() {
        let tmp = pictures();
        let mut app = app_in(tmp.path());
        assert_eq!(
            names(&app),
            ["pics.jpg", "2024-01.md", "a.jpg", "b.png", "c.txt"]
        );
        // Files only: not the folder `pics.jpg`.
        type_pattern(&mut app, Command::MarkPattern, "*.jpg");
        assert_eq!(marked(&app), [2]);
        assert_eq!(info_text(&app), "Marked 1 item(s)");
        type_pattern(&mut app, Command::MarkPattern, "*.png; 2024-*");
        assert_eq!(marked(&app), [1, 2, 3]);
        // `*`: every file.
        type_pattern(&mut app, Command::MarkPattern, "*");
        assert_eq!(marked(&app), [1, 2, 3, 4]);
        // A trailing `/`: folders (each alternative on its own).
        type_pattern(&mut app, Command::MarkPattern, "pics*/");
        assert_eq!(marked(&app), [0, 1, 2, 3, 4]);
        type_pattern(&mut app, Command::UnmarkPattern, "*.md;*/");
        assert_eq!(marked(&app), [2, 3, 4]);
        assert_eq!(info_text(&app), "Unmarked 2 item(s)");
        type_pattern(&mut app, Command::UnmarkPattern, "*");
        assert!(app.current_pane().marked.is_empty());
        // `*` (the key) inverts folders too.
        let _ = app.apply(Command::InvertMarks);
        assert_eq!(marked(&app), [0, 1, 2, 3, 4]);
        type_pattern(&mut app, Command::UnmarkPattern, "*;*/");
        assert!(app.current_pane().marked.is_empty());

        // No match: said, nothing changes.
        type_pattern(&mut app, Command::MarkPattern, "*.gif");
        assert!(app.current_pane().marked.is_empty());
        assert_eq!(info_text(&app), "No match: *.gif");
        // Empty: nothing.
        app.message = None;
        type_pattern(&mut app, Command::MarkPattern, " ");
        assert!(app.current_pane().marked.is_empty());
        assert!(app.message.is_none());
        // Esc leaves the prompt without marking.
        let _ = app.apply(Command::MarkPattern);
        let _ = app.apply(Command::InsertChar('*'));
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
        assert!(app.current_pane().marked.is_empty());
        // Typing and Backspace edit the pattern.
        let _ = app.apply(Command::MarkPattern);
        for c in "c.tx".chars() {
            let _ = app.apply(Command::InsertChar(c));
        }
        let _ = app.apply(Command::DeleteChar);
        let _ = app.apply(Command::InsertChar('*'));
        assert!(matches!(&app.mode, Mode::Pattern { buffer, .. } if buffer == "c.t*"));
        let _ = app.apply(Command::PatternCommit);
        assert_eq!(marked(&app), [4]);
    }

    #[test]
    fn pattern_case_follows_the_os() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("A.JPG"), "").unwrap();
        let mut app = app_in(tmp.path());
        type_pattern(&mut app, Command::MarkPattern, "*.jpg");
        let expected: &[usize] = if cfg!(any(target_os = "macos", target_os = "windows")) {
            &[0]
        } else {
            &[]
        };
        assert_eq!(marked(&app), expected);
    }

    #[test]
    fn star_inverts_the_marks_of_the_listed_entries() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::ToggleMark); // a
        let _ = app.apply(Command::InvertMarks);
        assert_eq!(marked(&app), [1, 2, 3]);
        assert_eq!(info_text(&app), "3 marked");
        let _ = app.apply(Command::InvertMarks);
        assert_eq!(marked(&app), [0]);
        // Only in the file list.
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::InvertMarks);
        let _ = app.apply(Command::Back);
        assert_eq!(marked(&app), [0]);
    }

    #[test]
    fn the_mask_lists_matching_names_and_every_folder() {
        let tmp = pictures();
        fs::write(tmp.path().join(".hidden.jpg"), "").unwrap();
        fs::create_dir(tmp.path().join("sub")).unwrap();
        fs::write(tmp.path().join("sub/x.jpg"), "").unwrap();
        fs::write(tmp.path().join("sub/y.txt"), "").unwrap();
        let mut app = app_in(tmp.path());
        // A mark on an entry the mask hides is dropped.
        let _ = app.apply(Command::MoveDown(6)); // c.txt
        assert_eq!(selected_name(&app), "c.txt");
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::MoveUp(2)); // a.jpg
        let _ = app.apply(Command::ToggleMark);
        type_pattern(&mut app, Command::Mask, "*.jpg");
        assert_eq!(names(&app), ["pics.jpg", "sub", ".hidden.jpg", "a.jpg"]);
        assert_eq!(selected_name(&app), "a.jpg");
        assert_eq!(app.current_pane().marked, [tmp.path().join("a.jpg")].into());
        assert_eq!(info_text(&app), "Showing only *.jpg and the folders");
        assert_eq!(app.current_pane().mask.as_ref().unwrap().as_str(), "*.jpg");

        // Combined with `.`; marking acts on the listed entries only.
        let _ = app.apply(Command::ToggleHidden);
        let _ = app.apply(Command::ToggleHidden);
        assert_eq!(names(&app), ["pics.jpg", "sub", "a.jpg"]);
        type_pattern(&mut app, Command::MarkPattern, "*;*/");
        assert_eq!(app.current_pane().marked.len(), 3);
        let _ = app.apply(Command::ToggleHidden);
        type_pattern(&mut app, Command::UnmarkPattern, "*;*/");
        assert!(app.current_pane().marked.is_empty());

        // Kept in another folder, per pane.
        app.current_pane_mut()
            .change_dir(tmp.path().join("sub"))
            .unwrap();
        assert_eq!(names(&app), ["x.jpg"]);
        assert!(app.right.mask.is_none());

        // `|` starts with the mask in effect; empty lifts it.
        let _ = app.apply(Command::Mask);
        assert!(matches!(&app.mode, Mode::Pattern { buffer, .. } if buffer == "*.jpg"));
        for _ in 0..5 {
            let _ = app.apply(Command::DeleteChar);
        }
        let _ = app.apply(Command::PatternCommit);
        assert!(app.current_pane().mask.is_none());
        assert_eq!(names(&app), ["x.jpg", "y.txt"]);
        assert_eq!(info_text(&app), "Mask lifted");

        // Several patterns.
        type_pattern(&mut app, Command::Mask, "*.txt;*.md");
        assert_eq!(names(&app), ["y.txt"]);
        // Esc keeps the mask.
        let _ = app.apply(Command::Mask);
        let _ = app.apply(Command::Back);
        assert_eq!(names(&app), ["y.txt"]);
    }

    /// Two folders `l` and `r` in a temp dir, shown in the left and the
    /// right pane: `a` (newer on the left), `b` (sizes differ, newer on the
    /// right), `same`, `only_l` / `only_r`, the folder `dir` on both sides.
    fn two_folders() -> (tempfile::TempDir, App) {
        let tmp = tempfile::tempdir().unwrap();
        let (l, r) = (tmp.path().join("l"), tmp.path().join("r"));
        let t = |secs| std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        for (dir, files) in [
            (
                &l,
                [
                    ("a", "aaa", 200),
                    ("b", "b", 100),
                    ("same", "s", 100),
                    ("only_l", "", 100),
                ],
            ),
            (
                &r,
                [
                    ("a", "aaa", 100),
                    ("b", "bb", 200),
                    ("same", "s", 100),
                    ("only_r", "", 100),
                ],
            ),
        ] {
            fs::create_dir_all(dir.join("dir")).unwrap();
            for (name, text, secs) in files {
                fs::write(dir.join(name), text).unwrap();
                let f = fs::File::options()
                    .write(true)
                    .open(dir.join(name))
                    .unwrap();
                f.set_modified(t(secs)).unwrap();
            }
        }
        let mut app = app_in(&l);
        app.right.change_dir(r).unwrap();
        (tmp, app)
    }

    fn marked_names(pane: &crate::app::Pane) -> Vec<String> {
        let mut v: Vec<String> = pane
            .marked
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn equals_compares_the_two_folders_and_marks_both_panes() {
        let (_tmp, mut app) = two_folders();
        // Marks made before are replaced.
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::Compare(CompareBy::Name));
        assert_eq!(marked_names(&app.left), ["only_l"]);
        assert_eq!(marked_names(&app.right), ["only_r"]);
        assert_eq!(info_text(&app), "Left only 1, right only 1");

        let _ = app.apply(Command::Compare(CompareBy::Time));
        assert_eq!(marked_names(&app.left), ["a", "only_l"]);
        assert_eq!(marked_names(&app.right), ["b", "only_r"]);
        assert_eq!(info_text(&app), "Left only 1, right only 1, newer 2");

        let _ = app.apply(Command::Compare(CompareBy::Size));
        assert_eq!(marked_names(&app.left), ["b", "only_l"]);
        assert_eq!(marked_names(&app.right), ["b", "only_r"]);
        assert_eq!(info_text(&app), "Left only 1, right only 1, different 1");

        // `a`: the same size, other contents.
        fs::write(app.right.current_dir().join("a"), "aab").unwrap();
        app.refresh_all();
        let _ = app.apply(Command::Compare(CompareBy::Contents));
        assert_eq!(marked_names(&app.left), ["a", "b", "only_l"]);
        assert_eq!(marked_names(&app.right), ["a", "b", "only_r"]);
        assert_eq!(info_text(&app), "Left only 1, right only 1, different 2");

        // The same folder on both sides.
        let left_dir = app.left.current_dir().to_path_buf();
        app.right.change_dir(left_dir).unwrap();
        let _ = app.apply(Command::Compare(CompareBy::Contents));
        assert!(app.left.marked.is_empty() && app.right.marked.is_empty());
        assert_eq!(info_text(&app), "No differences");
    }

    #[test]
    fn the_compare_menu_chooses_how_and_closes() {
        let (_tmp, mut app) = two_folders();
        let _ = app.apply(Command::CompareDirs);
        assert!(matches!(app.mode, Mode::Compare { selected: 0 }));
        // `=` again closes it without comparing.
        let _ = app.apply(Command::CompareDirs);
        assert!(matches!(app.mode, Mode::Filer));
        assert!(app.message.is_none());
        // Move and choose: the second row compares by time.
        let _ = app.apply(Command::CompareDirs);
        let _ = app.apply(Command::MoveDown(1));
        assert!(matches!(app.mode, Mode::Compare { selected: 1 }));
        let _ = app.apply(Command::Open);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(info_text(&app), "Left only 1, right only 1, newer 2");
        // Stops at the ends.
        let _ = app.apply(Command::CompareDirs);
        let _ = app.apply(Command::MoveUp(5));
        assert!(matches!(app.mode, Mode::Compare { selected: 0 }));
        let _ = app.apply(Command::GoBottom);
        assert!(matches!(app.mode, Mode::Compare { selected: 3 }));
        let _ = app.apply(Command::MoveDown(5));
        assert!(matches!(app.mode, Mode::Compare { selected: 3 }));
        let _ = app.apply(Command::GoTop);
        assert!(matches!(app.mode, Mode::Compare { selected: 0 }));
        // A key of a way compares at once.
        let _ = app.apply(Command::Compare(CompareBy::Size));
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(marked_names(&app.right), ["b", "only_r"]);
        // `Esc` closes it; `kura msg` closes it too.
        let _ = app.apply(Command::CompareDirs);
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
        let _ = app.apply(Command::CompareDirs);
        assert!(app.leave_for_external("cd"));
        assert!(matches!(app.mode, Mode::Filer));
        // Only from the file list.
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::CompareDirs);
        let _ = app.apply(Command::Compare(CompareBy::Name));
        assert!(matches!(app.mode, Mode::Sort { .. }));
    }

    #[test]
    fn comparing_contents_can_be_cancelled_and_keeps_the_marks() {
        let (_tmp, mut app) = two_folders();
        struct Stop;
        impl crate::progress::Progress for Stop {
            fn update(&mut self, _: &crate::progress::Status) -> bool {
                false
            }
        }
        let _ = app.apply(Command::ToggleMark);
        let before = app.left.marked.clone();
        app.progress = Box::new(Stop);
        let _ = app.apply(Command::Compare(CompareBy::Contents));
        assert_eq!(app.left.marked, before);
        assert_eq!(info_text(&app), "Comparison cancelled");
        // The progress is given back to the app.
        let _ = app.apply(Command::Compare(CompareBy::Contents));
        assert_eq!(info_text(&app), "Comparison cancelled");
    }

    #[test]
    fn copying_the_marks_leaves_those_of_the_other_pane() {
        let (_tmp, mut app) = two_folders();
        let _ = app.apply(Command::Compare(CompareBy::Time));
        // `a` and `only_l` to the right; `a` is there: overwrite it.
        let _ = app.apply(Command::CopyToOther);
        assert!(matches!(app.mode, Mode::PasteConflict { .. }));
        let _ = app.apply(Command::ResolvePaste(ConflictChoice::Resolve(
            crate::paste::Resolution::Overwrite,
            false,
        )));
        assert!(matches!(app.mode, Mode::Filer));
        assert!(app.left.marked.is_empty());
        assert!(app.right.current_dir().join("only_l").exists());
        // The right pane's marks are still there for its own `c`.
        assert_eq!(marked_names(&app.right), ["b", "only_r"]);
    }

    #[test]
    fn comparing_waits_for_the_preview_to_close() {
        let (_tmp, mut app) = two_folders();
        let _ = app.apply(Command::MoveDown(1));
        let _ = app.apply(Command::ToggleTextPreview);
        assert!(app.text_preview.is_some());
        for cmd in [Command::CompareDirs, Command::Compare(CompareBy::Name)] {
            app.message = None;
            let _ = app.apply(cmd);
            assert!(matches!(app.mode, Mode::Filer));
            assert_eq!(info_text(&app), "Close the preview first");
            assert!(app.right.marked.is_empty());
        }
    }

    #[test]
    fn ai_may_compare_by_name_time_and_size_but_not_contents() {
        for name in ["compare_names", "compare_times", "compare_sizes"] {
            assert!(crate::keymap::ai_action(name).is_some(), "{name}");
        }
        for name in ["compare_contents", "compare_dirs"] {
            assert!(crate::keymap::ai_action(name).is_none(), "{name}");
        }
    }

    #[test]
    fn pattern_prompts_open_from_the_file_list_only() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        for cmd in [Command::MarkPattern, Command::UnmarkPattern, Command::Mask] {
            let _ = app.apply(Command::SortMenu);
            let _ = app.apply(cmd.clone());
            assert!(matches!(app.mode, Mode::Sort { .. }), "{cmd:?}");
            let _ = app.apply(Command::Back);
        }
        // `kura msg` is refused while the prompt is open.
        let _ = app.apply(Command::Mask);
        assert!(!app.leave_for_external("cd"));
        assert!(matches!(app.mode, Mode::Pattern { .. }));
    }

    #[test]
    fn n_and_shift_n_repeat_the_last_search_and_wrap() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["apple", "banana", "cherry", "grape"] {
            fs::write(tmp.path().join(name), "").unwrap();
        }
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::SearchNext);
        assert_eq!(app.message.as_ref().unwrap().text, "No previous search");
        assert_eq!(selected_name(&app), "apple");

        let _ = app.apply(Command::GoBottom);
        let _ = app.apply(Command::SearchStart);
        // The match is searched from the cursor over the whole list.
        let _ = app.apply(Command::InsertChar('a'));
        assert_eq!(selected_name(&app), "grape");
        let _ = app.apply(Command::InsertChar('n'));
        assert_eq!(selected_name(&app), "banana"); // wrapped to the top
        let _ = app.apply(Command::Back);
        assert_eq!(app.last_search.as_deref(), Some("an"));

        let _ = app.apply(Command::GoTop);
        let _ = app.apply(Command::SearchNext);
        assert_eq!(selected_name(&app), "banana");
        let _ = app.apply(Command::SearchNext);
        assert_eq!(selected_name(&app), "banana"); // the only match

        let _ = app.apply(Command::SearchStart);
        let _ = app.apply(Command::InsertChar('r'));
        assert_eq!(selected_name(&app), "cherry");
        let _ = app.apply(Command::SearchConfirm); // opens the viewer
        assert_eq!(app.last_search.as_deref(), Some("r"));
        let _ = app.apply(Command::Back);
        let _ = app.apply(Command::SearchNext);
        assert_eq!(selected_name(&app), "grape");
        let _ = app.apply(Command::SearchNext);
        assert_eq!(selected_name(&app), "cherry"); // wrapped
        let _ = app.apply(Command::SearchPrev);
        assert_eq!(selected_name(&app), "grape"); // wrapped back
        let _ = app.apply(Command::SearchPrev);
        assert_eq!(selected_name(&app), "cherry");

        // An empty search keeps the previous query.
        let _ = app.apply(Command::SearchStart);
        let _ = app.apply(Command::Back);
        assert_eq!(app.last_search.as_deref(), Some("r"));

        app.last_search = Some("zzz".into());
        let _ = app.apply(Command::SearchNext);
        assert_eq!(selected_name(&app), "cherry");
        assert_eq!(app.message.as_ref().unwrap().text, "Pattern not found: zzz");
    }

    #[test]
    fn romaji_finds_japanese_names_and_n_goes_through_them() {
        let tmp = tempfile::tempdir().unwrap();
        for name in [
            "README.md",
            "かいぎ.txt",
            "会議資料.pptx",
            "カイギ.md",
            "メモ",
        ] {
            fs::write(tmp.path().join(name), "").unwrap();
        }
        let fake = tempfile::tempdir().unwrap();
        let mut app = app_in(tmp.path());
        app.migemo = crate::migemo::testing::engine(fake.path());
        // Sorted by name: README.md, かいぎ.txt, カイギ.md, メモ, 会議資料.pptx.
        let _ = app.apply(Command::SearchStart);
        for c in "kaigi".chars() {
            let _ = app.apply(Command::InsertChar(c));
        }
        assert_eq!(selected_name(&app), "かいぎ.txt");
        // The fake cmigemo was started (if it could not be, kura goes on
        // with kana only and the kanji name below is not found).
        let args = fs::read_to_string(fake.path().join("args")).unwrap_or_default();
        assert!(args.starts_with("-q"), "cmigemo not started: {args:?}");
        let _ = app.apply(Command::SearchConfirm);
        let _ = app.apply(Command::Back);
        assert_eq!(app.last_search.as_deref(), Some("kaigi"));
        let _ = app.apply(Command::SearchNext);
        assert_eq!(selected_name(&app), "カイギ.md");
        let _ = app.apply(Command::SearchNext);
        assert_eq!(selected_name(&app), "会議資料.pptx"); // from cmigemo
        let _ = app.apply(Command::SearchNext);
        assert_eq!(selected_name(&app), "かいぎ.txt"); // wrapped
        let _ = app.apply(Command::SearchPrev);
        assert_eq!(selected_name(&app), "会議資料.pptx");

        // Kana only: no kanji.
        app.migemo.mode = Some(crate::migemo::Mode::Kana);
        let _ = app.apply(Command::SearchPrev);
        assert_eq!(selected_name(&app), "カイギ.md");
        let _ = app.apply(Command::SearchNext);
        assert_eq!(selected_name(&app), "かいぎ.txt");
        // Off: the plain search.
        app.migemo.mode = Some(crate::migemo::Mode::Off);
        let _ = app.apply(Command::SearchNext);
        assert_eq!(selected_name(&app), "かいぎ.txt");
        assert_eq!(
            app.message.as_ref().unwrap().text,
            "Pattern not found: kaigi"
        );
    }

    #[test]
    fn a_missing_migemo_dictionary_is_told() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("かいぎ.txt"), "").unwrap();
        fs::write(tmp.path().join("a"), "").unwrap();
        let fake = tempfile::tempdir().unwrap();
        let mut app = app_in(tmp.path());
        app.migemo = crate::migemo::testing::engine(fake.path());
        app.migemo.dict = Some(Some(fake.path().join("nope")));
        let _ = app.apply(Command::SearchStart);
        let message = app.message.as_ref().unwrap();
        assert_eq!(message.level, MessageLevel::Error);
        assert!(
            message.text.contains("migemo dictionary not found"),
            "{}",
            message.text
        );
        // The kana are still found.
        let _ = app.apply(Command::InsertChar('k'));
        let _ = app.apply(Command::InsertChar('a'));
        assert_eq!(selected_name(&app), "かいぎ.txt");
    }

    #[test]
    fn typing_a_query_keeps_the_cursor_on_a_matching_entry() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["read", "ream", "red"] {
            fs::write(tmp.path().join(name), "").unwrap();
        }
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::MoveDown(1)); // ream
        let _ = app.apply(Command::SearchStart);
        let _ = app.apply(Command::InsertChar('r'));
        let _ = app.apply(Command::InsertChar('e'));
        assert_eq!(selected_name(&app), "ream");
        let _ = app.apply(Command::InsertChar('d'));
        assert_eq!(selected_name(&app), "red");
    }

    #[test]
    fn toggle_ignored_hides_gitignored_entries_and_combines_with_m() {
        let tmp = abcd();
        if !git(tmp.path(), &["init", "-q", "-b", "main"]) {
            return;
        }
        fs::write(tmp.path().join(".gitignore"), "target/\n*.log\n").unwrap();
        assert!(git(tmp.path(), &["add", "."]));
        assert!(git(tmp.path(), &["commit", "-qm", "init"]));
        fs::create_dir(tmp.path().join("target")).unwrap();
        fs::write(tmp.path().join("target/out"), "").unwrap();
        fs::write(tmp.path().join("x.log"), "").unwrap();
        fs::write(tmp.path().join("new"), "").unwrap();
        fs::write(tmp.path().join("c"), "changed").unwrap();
        let mut app = app_in(tmp.path());
        assert_eq!(
            names(&app),
            [
                ".git",
                "target",
                ".gitignore",
                "a",
                "b",
                "c",
                "d",
                "new",
                "x.log"
            ]
        );
        let _ = app.apply(Command::GoBottom); // x.log
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::MoveUp(4)); // b
        let _ = app.apply(Command::ToggleMark);
        let _ = app.apply(Command::ToggleIgnored);
        assert!(app.current_pane().ignore_filter_active());
        assert_eq!(
            names(&app),
            [".git", ".gitignore", "a", "b", "c", "d", "new"]
        );
        assert_eq!(selected_name(&app), "b");
        assert_eq!(app.current_pane().marked, [tmp.path().join("b")].into());
        assert_eq!(
            app.message.as_ref().unwrap().text,
            "Hiding git-ignored files"
        );

        // Combined with `M` and `.`.
        let _ = app.apply(Command::ToggleGitFilter);
        assert_eq!(names(&app), ["c", "new"]);
        let _ = app.apply(Command::ToggleGitFilter);
        let _ = app.apply(Command::ToggleHidden);
        let _ = app.apply(Command::ToggleHidden);
        assert_eq!(names(&app), ["a", "b", "c", "d", "new"]);
        let _ = app.apply(Command::ToggleHidden);

        // Inside an ignored directory nothing is hidden.
        let _ = app.apply(Command::ToggleIgnored);
        let _ = app.apply(Command::GoTop);
        let _ = app.apply(Command::MoveDown(1)); // target
        let _ = app.apply(Command::Open);
        let _ = app.apply(Command::ToggleIgnored);
        assert_eq!(app.current_pane().current_dir(), tmp.path().join("target"));
        assert!(app.current_pane().hide_ignored);
        assert!(!app.current_pane().ignore_filter_active());
        assert_eq!(names(&app), ["out"]);
        assert_eq!(
            app.message.as_ref().unwrap().text,
            "Already inside an ignored directory"
        );
        let _ = app.apply(Command::MoveLeft);
        assert!(!names(&app).contains(&"target".to_string()));

        let _ = app.apply(Command::ToggleIgnored);
        assert_eq!(
            app.message.as_ref().unwrap().text,
            "Showing git-ignored files"
        );
        assert_eq!(names(&app).len(), 9);
    }

    #[test]
    fn toggle_ignored_outside_repo_reports_it() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        if app.current_pane().git.is_some() {
            return;
        }
        let _ = app.apply(Command::ToggleIgnored);
        assert!(!app.current_pane().hide_ignored);
        assert_eq!(app.message.as_ref().unwrap().text, "Not a git repository");
    }

    /// Text of the diff viewer, one `\n`-terminated line per row.
    fn diff_content(app: &App) -> String {
        match &app.mode {
            Mode::Viewer {
                doc, diff: true, ..
            } => doc.lines.iter().map(|l| format!("{l}\n")).collect(),
            _ => panic!("not in the diff viewer"),
        }
    }

    fn message(app: &App) -> &str {
        app.message.as_ref().map_or("", |m| m.text.as_str())
    }

    #[test]
    fn diff_shows_files_under_both_cursors_left_to_right() {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        fs::write(left.path().join("a"), "same\nold\n").unwrap();
        fs::write(right.path().join("a"), "same\nnew\n").unwrap();
        let mut app = app_in(left.path());
        app.right.change_dir(right.path().to_path_buf()).unwrap();
        let _ = app.apply(Command::MoveRight); // focus the right pane
        let _ = app.apply(Command::Diff);
        let content = diff_content(&app);
        assert!(content.contains("\n-old\n"), "{content}");
        assert!(content.contains("\n+new\n"), "{content}");
        // Scrolls like the text viewer and closes back to the file list.
        let _ = app.apply(Command::MoveDown(2));
        assert!(matches!(app.mode, Mode::Viewer { offset: 2, .. }));
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
    }

    #[test]
    fn diff_reports_same_file_identical_files_and_directories() {
        let tmp = abcd();
        let mut app = app_in(tmp.path());
        if app.current_pane().git.is_some() {
            return; // the temp dir sits inside a repository on this machine
        }
        let _ = app.apply(Command::Diff);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(message(&app), diff::SAME_FILE.en);

        let other = tempfile::tempdir().unwrap();
        fs::write(other.path().join("a"), "a").unwrap();
        app.right.change_dir(other.path().to_path_buf()).unwrap();
        let _ = app.apply(Command::Diff);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(message(&app), "Files are identical");

        fs::create_dir(other.path().join("0dir")).unwrap();
        app.right.refresh().unwrap();
        app.right.selected = 0;
        let _ = app.apply(Command::Diff);
        assert_eq!(message(&app), diff::DIRECTORY.en);
    }

    #[test]
    fn diff_is_ignored_outside_the_file_list() {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        fs::write(left.path().join("a"), "1").unwrap();
        fs::write(right.path().join("a"), "2").unwrap();
        let mut app = app_in(left.path());
        app.right.change_dir(right.path().to_path_buf()).unwrap();
        let _ = app.apply(Command::SortMenu);
        let _ = app.apply(Command::Diff);
        assert!(matches!(app.mode, Mode::Sort { .. }));
    }

    #[test]
    fn diff_of_repo_file_against_directory_or_itself_is_against_head() {
        let tmp = abcd();
        if !git(tmp.path(), &["init", "-q", "-b", "main"]) {
            return;
        }
        assert!(git(tmp.path(), &["add", "."]));
        assert!(git(tmp.path(), &["commit", "-qm", "init"]));
        fs::write(tmp.path().join("a"), "changed\n").unwrap();
        let mut app = app_in(tmp.path());
        // The right pane's cursor is on `.git`, a directory.
        assert_eq!(app.right.selected_path().unwrap(), tmp.path().join(".git"));
        let _ = app.apply(Command::MoveDown(1)); // a
        let _ = app.apply(Command::Diff);
        let content = diff_content(&app);
        assert!(content.contains("\n-a"), "{content}");
        assert!(content.contains("\n+changed\n"), "{content}");

        // Both panes on the same file: also against HEAD.
        let _ = app.apply(Command::Back);
        app.right.selected = 1; // a
        let _ = app.apply(Command::Diff);
        assert!(diff_content(&app).contains("\n+changed\n"));

        // An unchanged file has nothing to show.
        let _ = app.apply(Command::Back);
        app.right.selected = 0; // .git
        let _ = app.apply(Command::MoveDown(1)); // b
        let _ = app.apply(Command::Diff);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(message(&app), "No changes against HEAD");
    }

    /// A dir with images, videos, text files and a folder named like an image.
    fn media_dir() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("dir.png")).unwrap();
        for name in ["a.png", "b.txt", "c.mp4", "d.md", "e.jpg", "f.txt"] {
            fs::write(tmp.path().join(name), name).unwrap();
        }
        tmp
    }

    /// Open the preview on `name` (the list is sorted, dirs first).
    fn preview_on(app: &mut App, name: &str) {
        while selected_name(app) != name {
            let _ = app.apply(Command::MoveDown(1));
        }
        let _ = app.apply(Command::Open);
        assert!(matches!(app.mode, Mode::Preview));
    }

    fn shown(app: &App) -> String {
        let p = app.preview.current().unwrap();
        p.file_name().unwrap().to_string_lossy().into_owned()
    }

    fn wanted(app: &App) -> Vec<String> {
        app.preview
            .wanted()
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn back_from_the_viewer_and_preview_returns_to_the_list() {
        // What 'q' does there (see input.rs): back to the list, not quit.
        let tmp = media_dir();
        let mut app = app_in(tmp.path());
        preview_on(&mut app, "a.png");
        assert!(app.apply(Command::Back).is_continue());
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(selected_name(&app), "a.png");
        let _ = app.apply(Command::MoveDown(1));
        let _ = app.apply(Command::Open); // b.txt
        assert!(matches!(app.mode, Mode::Viewer { diff: false, .. }));
        assert!(app.apply(Command::Back).is_continue());
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(selected_name(&app), "b.txt");
    }

    #[test]
    fn open_preview_prefetches_the_neighbours() {
        let tmp = media_dir();
        let mut app = app_in(tmp.path());
        preview_on(&mut app, "c.mp4");
        assert_eq!(wanted(&app), ["c.mp4", "e.jpg", "a.png"]);
    }

    #[test]
    fn preview_j_k_step_over_non_media_and_move_the_cursor() {
        let tmp = media_dir();
        let mut app = app_in(tmp.path());
        preview_on(&mut app, "a.png");
        let _ = app.apply(Command::MoveDown(1));
        assert!(matches!(app.mode, Mode::Preview));
        assert_eq!(selected_name(&app), "c.mp4");
        assert_eq!(shown(&app), "c.mp4");
        let _ = app.apply(Command::MoveDown(1));
        assert_eq!(selected_name(&app), "e.jpg");
        assert_eq!(shown(&app), "e.jpg");
        // Going back prefetches in the direction of travel first.
        let _ = app.apply(Command::MoveUp(1));
        assert_eq!(wanted(&app), ["c.mp4", "a.png", "e.jpg"]);
        assert!(app.message.is_none());
    }

    #[test]
    fn preview_home_end_show_the_first_and_last_media() {
        let tmp = media_dir();
        let mut app = app_in(tmp.path());
        preview_on(&mut app, "c.mp4");
        let _ = app.apply(Command::GoBottom);
        assert!(matches!(app.mode, Mode::Preview));
        assert_eq!(selected_name(&app), "e.jpg");
        assert_eq!(shown(&app), "e.jpg");
        let _ = app.apply(Command::GoTop);
        assert_eq!(selected_name(&app), "a.png");
        assert_eq!(shown(&app), "a.png");
        // Already at the first one: nothing to report.
        let _ = app.apply(Command::GoTop);
        assert_eq!(selected_name(&app), "a.png");
        assert!(app.message.is_none());
    }

    #[test]
    fn preview_count_stops_at_the_end_and_reports_it() {
        let tmp = media_dir();
        let mut app = app_in(tmp.path());
        preview_on(&mut app, "a.png");
        let _ = app.apply(Command::MoveDown(5));
        assert_eq!(selected_name(&app), "e.jpg");
        assert_eq!(shown(&app), "e.jpg");
        assert_eq!(message(&app), "No next image or video");

        app.message = None;
        let _ = app.apply(Command::MoveDown(1));
        assert_eq!(selected_name(&app), "e.jpg");
        assert_eq!(message(&app), "No next image or video");
        assert!(matches!(app.mode, Mode::Preview));

        let _ = app.apply(Command::MoveUp(2));
        assert_eq!(selected_name(&app), "a.png");
        app.message = None;
        let _ = app.apply(Command::MoveUp(1));
        assert_eq!(selected_name(&app), "a.png");
        assert_eq!(message(&app), "No previous image or video");
    }

    #[test]
    fn preview_closes_with_back() {
        let tmp = media_dir();
        let mut app = app_in(tmp.path());
        preview_on(&mut app, "e.jpg");
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(app.preview.current(), None);
        assert_eq!(selected_name(&app), "e.jpg");
    }

    /// Needs poppler (`pdftoppm`, `pdfinfo`); skipped without it.
    #[test]
    fn preview_page_keys_turn_document_pages() {
        let tools = crate::document::Tools::detect();
        if tools.pdftoppm.is_none() || tools.pdfinfo.is_none() {
            eprintln!("skipped: pdftoppm / pdfinfo not found");
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("a.png"), "x").unwrap();
        fs::write(
            tmp.path().join("b.pdf"),
            crate::document::tests::tiny_pdf(3),
        )
        .unwrap();
        fs::write(tmp.path().join("c.txt"), "x").unwrap();
        let mut app = app_in(tmp.path());
        preview_on(&mut app, "b.pdf");
        // Not converted yet: the page keys wait quietly.
        let _ = app.apply(Command::PageDown(1));
        assert!(app.message.is_none());
        app.preview.wait_idle();
        assert_eq!(app.preview.page(), Some((0, 3)));

        let _ = app.apply(Command::PageDown(1));
        assert_eq!(app.preview.page(), Some((1, 3)));
        let _ = app.apply(Command::PageDown(5));
        assert_eq!(app.preview.page(), Some((2, 3)));
        assert_eq!(message(&app), "No next page");
        app.message = None;
        let _ = app.apply(Command::PageUp(2));
        assert_eq!(app.preview.page(), Some((0, 3)));
        assert!(app.message.is_none());
        let _ = app.apply(Command::PageUp(1));
        assert_eq!(message(&app), "No previous page");
        // The cursor stays on the document while turning pages.
        assert_eq!(selected_name(&app), "b.pdf");
        assert!(matches!(app.mode, Mode::Preview));

        // `j` / `k` go on stepping between files; a document opens on its
        // first page again.
        let _ = app.apply(Command::PageDown(2));
        let _ = app.apply(Command::MoveUp(1));
        assert_eq!(shown(&app), "a.png");
        app.message = None;
        // Images have no pages: nothing happens.
        let _ = app.apply(Command::PageDown(1));
        assert!(app.message.is_none());
        assert_eq!(selected_name(&app), "a.png");
        let _ = app.apply(Command::MoveDown(1));
        assert_eq!(shown(&app), "b.pdf");
        app.preview.wait_idle();
        assert_eq!(app.preview.page(), Some((0, 3)));
    }

    #[test]
    fn office_documents_are_not_prefetched() {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["a.png", "b.pptx", "c.pdf", "d.docx", "e.mp4"] {
            fs::write(tmp.path().join(name), "x").unwrap();
        }
        let app = app_in(tmp.path());
        let names: Vec<String> = prefetch_paths(&app.left, (0..5).collect())
            .iter()
            .map(|p| p.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a.png", "c.pdf", "e.mp4"]);
    }

    /// Move the cursor onto `name` with `P` on (syncing as each draw does).
    fn cursor_to(app: &mut App, name: &str) {
        while selected_name(app) != name {
            let _ = app.apply(Command::MoveDown(1));
            app.sync_text_preview();
        }
    }

    fn pane_text_title(app: &App) -> Option<String> {
        match app.text_preview.as_ref().map(|p| &p.content) {
            Some(PreviewContent::Text(doc)) => Some(doc.title.clone()),
            _ => None,
        }
    }

    #[test]
    fn pane_preview_shows_images_and_videos_and_prefetches_around_the_cursor() {
        let tmp = media_dir();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::ToggleTextPreview);
        cursor_to(&mut app, "c.mp4");
        assert!(app.pane_preview_shows_media());
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(wanted(&app), ["c.mp4", "e.jpg", "a.png"]);
        cursor_to(&mut app, "e.jpg");
        assert_eq!(shown(&app), "e.jpg");
    }

    #[test]
    fn pane_preview_drops_the_image_when_the_cursor_leaves_it() {
        let tmp = media_dir();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::ToggleTextPreview);
        // dir.png is a folder: not an image.
        assert!(!app.pane_preview_shows_media());
        cursor_to(&mut app, "a.png");
        assert!(app.pane_preview_shows_media());
        assert_eq!(shown(&app), "a.png");
        cursor_to(&mut app, "b.txt");
        assert!(!app.pane_preview_shows_media());
        assert_eq!(app.preview.current(), None);
        assert!(!app.preview.busy());
        assert_eq!(pane_text_title(&app).as_deref(), Some("b.txt"));
        cursor_to(&mut app, "c.mp4");
        assert_eq!(shown(&app), "c.mp4");
        cursor_to(&mut app, "d.md");
        assert_eq!(app.preview.current(), None);
        assert_eq!(pane_text_title(&app).as_deref(), Some("d.md"));
    }

    #[test]
    fn gallery_from_the_pane_preview_returns_to_it() {
        let tmp = media_dir();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::ToggleTextPreview);
        cursor_to(&mut app, "a.png");
        let _ = app.apply(Command::Open);
        assert!(matches!(app.mode, Mode::Preview));
        let _ = app.apply(Command::MoveDown(1));
        app.sync_text_preview();
        assert_eq!(shown(&app), "c.mp4");
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
        app.sync_text_preview();
        // The pane preview goes on showing the entry under the cursor.
        assert!(app.pane_preview_shows_media());
        assert_eq!(shown(&app), "c.mp4");
        let _ = app.apply(Command::ToggleTextPreview);
        assert!(app.text_preview.is_none());
        assert_eq!(app.preview.current(), None);
    }

    #[test]
    fn r_and_capital_r_turn_the_previewed_image_until_it_is_left() {
        let tmp = media_dir();
        let mut app = app_in(tmp.path());
        // Not in the file list: `r` there is rename.
        cursor_to(&mut app, "a.png");
        let _ = app.apply(Command::RotateRight);
        assert_eq!(app.preview.turns(), 0);

        preview_on(&mut app, "a.png");
        let _ = app.apply(Command::RotateRight);
        assert_eq!(app.preview.turns(), 1);
        let _ = app.apply(Command::RotateRight);
        let _ = app.apply(Command::RotateLeft);
        assert_eq!(app.preview.turns(), 1);
        // Over the whole screen it stays turned.
        let _ = app.apply(Command::ToggleFullscreen);
        assert_eq!(app.preview.turns(), 1);
        let _ = app.apply(Command::ToggleFullscreen);
        // The next image is upright, and so is coming back.
        let _ = app.apply(Command::MoveDown(1)); // c.mp4
        assert_eq!(app.preview.turns(), 0);
        // A video is not turned.
        let _ = app.apply(Command::RotateRight);
        assert_eq!(app.preview.turns(), 0);
        assert_eq!(message(&app), "Only images can be rotated");
        let _ = app.apply(Command::MoveUp(1)); // a.png
        assert_eq!(shown(&app), "a.png");
        assert_eq!(app.preview.turns(), 0);
        // Closed and opened again: upright.
        let _ = app.apply(Command::RotateLeft);
        assert_eq!(app.preview.turns(), 3);
        let _ = app.apply(Command::Back);
        preview_on(&mut app, "a.png");
        assert_eq!(app.preview.turns(), 0);
    }

    /// A dir with the decodable images `a.png`, `b.png` and the text `c.txt`.
    fn png_dir() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["a.png", "b.png"] {
            image::DynamicImage::new_rgb8(64, 32)
                .save(tmp.path().join(name))
                .unwrap();
        }
        fs::write(tmp.path().join("c.txt"), "c").unwrap();
        tmp
    }

    #[test]
    fn plus_and_minus_zoom_the_preview_within_its_steps() {
        use crate::zoom::LEVELS;
        let tmp = png_dir();
        let mut app = app_in(tmp.path());
        // In the file list `+` is not a zoom.
        cursor_to(&mut app, "a.png");
        let _ = app.apply(Command::ZoomIn);
        assert!(app.preview.zoom().is_whole());

        preview_on(&mut app, "a.png");
        // Nothing loaded yet: nothing to zoom.
        let _ = app.apply(Command::ZoomIn);
        assert!(app.preview.zoom().is_whole());
        assert_eq!(message(&app), "No image to zoom");
        app.preview.wait_idle();

        let _ = app.apply(Command::ZoomIn);
        assert_eq!(app.preview.zoom().label(), "×1.5");
        assert!(message(&app).starts_with("Zoom ×1.5"), "{}", message(&app));
        for _ in 0..LEVELS.len() + 3 {
            let _ = app.apply(Command::ZoomIn);
        }
        assert_eq!(app.preview.zoom().percent(), *LEVELS.last().unwrap());
        assert!(message(&app).ends_with("as far as it goes"));
        assert_eq!(app.preview.title().unwrap(), "a.png  ×8");

        let _ = app.apply(Command::ZoomOut);
        assert_eq!(app.preview.zoom().label(), "×6");
        let _ = app.apply(Command::ZoomReset);
        assert!(app.preview.zoom().is_whole());
        assert_eq!(message(&app), "Whole image");
        let _ = app.apply(Command::ZoomOut);
        assert!(app.preview.zoom().is_whole(), "not below the whole image");

        // H / J / K / L before zooming in.
        let _ = app.apply(Command::PanLeft);
        assert_eq!(message(&app), "Zoom in first (+)");
    }

    #[test]
    fn zoom_goes_back_to_the_whole_image_on_another_file() {
        let tmp = png_dir();
        let mut app = app_in(tmp.path());
        preview_on(&mut app, "a.png");
        app.preview.wait_idle();
        let _ = app.apply(Command::ZoomIn);
        let _ = app.apply(Command::ZoomIn);
        assert!(!app.preview.zoom().is_whole());
        // The `P` pane asking again for the same file keeps it.
        let _ = app.apply(Command::MoveDown(1)); // b.png
        assert_eq!(shown(&app), "b.png");
        assert!(app.preview.zoom().is_whole());
        app.preview.wait_idle();
        let _ = app.apply(Command::ZoomIn);
        // Turned: the whole image again.
        let _ = app.apply(Command::RotateRight);
        assert!(app.preview.zoom().is_whole());
        let _ = app.apply(Command::ZoomIn);
        app.preview.wait_idle();
        let _ = app.apply(Command::ZoomIn);
        assert!(!app.preview.zoom().is_whole());
        // Closed and opened again: whole.
        let _ = app.apply(Command::Back);
        preview_on(&mut app, "b.png");
        assert!(app.preview.zoom().is_whole());
    }

    #[test]
    fn the_p_pane_shows_the_image_upright_after_the_preview_closes() {
        let tmp = media_dir();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::ToggleTextPreview);
        cursor_to(&mut app, "a.png");
        app.sync_text_preview();
        let _ = app.apply(Command::Open);
        let _ = app.apply(Command::RotateRight);
        assert_eq!(app.preview.turns(), 1);
        let _ = app.apply(Command::Back);
        app.sync_text_preview();
        assert_eq!(shown(&app), "a.png");
        assert_eq!(app.preview.turns(), 0);
    }

    #[test]
    fn folder_named_like_an_image_is_not_previewed() {
        let tmp = media_dir();
        let mut app = app_in(tmp.path());
        assert_eq!(selected_name(&app), "dir.png");
        let _ = app.apply(Command::Open);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(app.current_pane().current_dir(), tmp.path().join("dir.png"));
    }

    /// Directories `a`, `b`, `c` in a temp dir.
    fn three_dirs() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        for name in ["a", "b", "c"] {
            fs::create_dir(tmp.path().join(name)).unwrap();
        }
        tmp
    }

    fn history_rows(app: &App) -> Vec<(PathBuf, bool)> {
        let Mode::Dirs { items, .. } = &app.mode else {
            panic!("history list expected");
        };
        items
            .iter()
            .map(|r| {
                let now = std::time::Instant::now();
                let gone = app.dir_presence(&r.location, now) == crate::dir_check::Presence::Gone;
                (r.location.path().to_path_buf(), gone)
            })
            .collect()
    }

    #[test]
    fn ctrl_o_and_tab_go_back_and_forward_per_pane() {
        let tmp = three_dirs();
        let root = tmp.path();
        let mut app = app_in(root);
        let _ = app.apply(Command::ChangeDir(root.join("a")));
        let _ = app.apply(Command::ChangeDir(root.join("b")));
        // A refresh is not a move.
        let _ = app.apply(Command::Refresh);
        let _ = app.apply(Command::HistoryBack(1));
        assert_eq!(app.left.current_dir(), root.join("a"));
        let _ = app.apply(Command::HistoryBack(1));
        assert_eq!(app.left.current_dir(), root);
        let _ = app.apply(Command::HistoryBack(1));
        assert_eq!(app.left.current_dir(), root);
        assert_eq!(message(&app), "No older directory");
        let _ = app.apply(Command::HistoryForward(2));
        assert_eq!(app.left.current_dir(), root.join("b"));
        let _ = app.apply(Command::HistoryForward(1));
        assert_eq!(message(&app), "No newer directory");

        // Back, then somewhere else: the newer entry (b) is dropped.
        let _ = app.apply(Command::HistoryBack(1));
        let _ = app.apply(Command::MoveLeft); // parent: root
        assert_eq!(app.left.current_dir(), root);
        let _ = app.apply(Command::HistoryForward(1));
        assert_eq!(message(&app), "No newer directory");
        let _ = app.apply(Command::HistoryBack(1));
        assert_eq!(app.left.current_dir(), root.join("a"));

        // The right pane has a history of its own.
        app.switch_pane();
        let _ = app.apply(Command::HistoryBack(1));
        assert_eq!(message(&app), "No older directory");
        assert_eq!(app.right.current_dir(), root);
    }

    #[test]
    fn history_keys_do_nothing_outside_the_file_list() {
        let tmp = three_dirs();
        let mut app = app_in(tmp.path());
        let _ = app.apply(Command::ChangeDir(tmp.path().join("a")));
        app.mode = Mode::Visual {
            anchor: PathBuf::new(),
        };
        let _ = app.apply(Command::HistoryBack(1));
        assert_eq!(app.left.current_dir(), tmp.path().join("a"));
    }

    #[test]
    fn the_history_list_jumps_like_back_and_forward() {
        let tmp = three_dirs();
        let root = tmp.path();
        let mut app = app_in(root);
        for d in ["a", "b", "c"] {
            let _ = app.apply(Command::ChangeDir(root.join(d)));
        }
        let _ = app.apply(Command::ToggleHistory);
        // Newest first, starting on the current directory.
        let rows: Vec<PathBuf> = history_rows(&app).into_iter().map(|r| r.0).collect();
        assert_eq!(
            rows,
            [root.join("c"), root.join("b"), root.join("a"), root.into()]
        );
        let Mode::Dirs { selected, .. } = &app.mode else {
            unreachable!()
        };
        assert_eq!(*selected, 0);
        assert_eq!(
            app.dir_list_current(crate::history::DirListKind::History, 4),
            Some(0)
        );
        let _ = app.apply(Command::MoveDown(2));
        let _ = app.apply(Command::Open);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(app.left.current_dir(), root.join("a"));
        // The newer entries are kept: Tab goes forward to b.
        let _ = app.apply(Command::HistoryForward(1));
        assert_eq!(app.left.current_dir(), root.join("b"));

        // The list opens on the current entry; H, q and Esc close it.
        let _ = app.apply(Command::ToggleHistory);
        let Mode::Dirs { selected, .. } = &app.mode else {
            panic!("history list expected");
        };
        assert_eq!(*selected, 1);
        let _ = app.apply(Command::GoBottom);
        let Mode::Dirs { selected, .. } = &app.mode else {
            unreachable!()
        };
        assert_eq!(*selected, 3);
        let _ = app.apply(Command::ToggleHistory);
        assert!(matches!(app.mode, Mode::Filer));
        let _ = app.apply(Command::ToggleHistory);
        let _ = app.apply(Command::Back);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(app.left.current_dir(), root.join("b"));
    }

    #[test]
    fn a_folder_that_is_gone_is_dimmed_and_reports_an_error() {
        let tmp = three_dirs();
        let root = tmp.path();
        let mut app = app_in(root);
        let _ = app.apply(Command::ChangeDir(root.join("a")));
        let _ = app.apply(Command::ChangeDir(root.join("b")));
        fs::remove_dir(root.join("a")).unwrap();
        let _ = app.apply(Command::ToggleHistory);
        assert_eq!(
            history_rows(&app),
            [
                (root.join("b"), false),
                (root.join("a"), true),
                (root.to_path_buf(), false)
            ]
        );
        let _ = app.apply(Command::MoveDown(1));
        let _ = app.apply(Command::Open);
        assert_eq!(app.left.current_dir(), root.join("b"));
        let msg = app.message.as_ref().unwrap();
        assert_eq!(msg.level, MessageLevel::Error);
        assert!(msg.text.ends_with(": a"), "{}", msg.text);
        // The history did not move.
        assert_eq!(app.left.history.index(), 2);
        // Ctrl-o and Tab skip it, without an error.
        app.message = None;
        let _ = app.apply(Command::HistoryBack(1));
        assert_eq!(app.left.current_dir(), root);
        assert!(app.message.is_none());
        let _ = app.apply(Command::HistoryForward(1));
        assert_eq!(app.left.current_dir(), root.join("b"));

        // Only gone folders in that direction: nothing older / newer.
        let mut app = app_in(&root.join("c"));
        let _ = app.apply(Command::ChangeDir(root.join("b")));
        let _ = app.apply(Command::ChangeDir(root.into()));
        let _ = app.apply(Command::HistoryBack(2));
        assert_eq!(app.left.current_dir(), root.join("c"));
        fs::remove_dir(root.join("b")).unwrap();
        let _ = app.apply(Command::HistoryForward(1));
        assert_eq!(app.left.current_dir(), root);
        fs::remove_dir(root.join("c")).unwrap();
        let _ = app.apply(Command::HistoryBack(1));
        assert_eq!(message(&app), "No older directory");
        assert_eq!(app.left.current_dir(), root);
    }

    /// `app_in(dir)` keeping its bookmarks in `state/kura/bookmarks`.
    fn app_with_bookmarks(dir: &Path, state: &Path) -> App {
        let mut app = app_in(dir);
        app.bookmarks_file = Some(state.join("kura").join("bookmarks"));
        app
    }

    fn bookmark_file(app: &App) -> String {
        fs::read_to_string(app.bookmarks_file.as_ref().unwrap()).unwrap_or_default()
    }

    fn bookmark_rows(app: &App) -> Vec<(PathBuf, bool)> {
        let Mode::Dirs {
            kind: crate::history::DirListKind::Bookmarks,
            items,
            ..
        } = &app.mode
        else {
            panic!("bookmark list expected");
        };
        items
            .iter()
            .map(|r| {
                let now = std::time::Instant::now();
                let gone = app.dir_presence(&r.location, now) == crate::dir_check::Presence::Gone;
                (r.location.path().to_path_buf(), gone)
            })
            .collect()
    }

    #[test]
    fn b_bookmarks_the_folder_and_removes_it_again() {
        let tmp = three_dirs();
        let state = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut app = app_with_bookmarks(root, state.path());
        let _ = app.apply(Command::ChangeDir(root.join("b")));
        let _ = app.apply(Command::ToggleBookmark);
        assert!(
            message(&app).starts_with("Bookmarked "),
            "{}",
            message(&app)
        );
        let _ = app.apply(Command::ChangeDir(root.join("a")));
        let _ = app.apply(Command::ToggleBookmark);
        let b = root.join("b").display().to_string();
        let a = root.join("a").display().to_string();
        assert_eq!(bookmark_file(&app), format!("{b}\n{a}\n"));
        // Again on b: removed, a stays.
        let _ = app.apply(Command::ChangeDir(root.join("b")));
        let _ = app.apply(Command::ToggleBookmark);
        assert!(message(&app).starts_with("Removed bookmark "));
        assert_eq!(bookmark_file(&app), format!("{a}\n"));
        assert!(matches!(app.mode, Mode::Filer));
    }

    #[test]
    fn folders_under_the_home_are_saved_as_a_tilde() {
        let tmp = three_dirs();
        let state = tempfile::tempdir().unwrap();
        // Pane paths are canonical, like the home kura expands `~` to.
        let root = &tmp.path().canonicalize().unwrap();
        let mut app = app_with_bookmarks(root, state.path());
        app.homes = crate::home::home_dirs(Some(root.as_os_str()));
        let _ = app.apply(Command::ChangeDir(root.join("a")));
        let _ = app.apply(Command::ToggleBookmark);
        assert_eq!(message(&app), "Bookmarked ~/a");
        assert_eq!(bookmark_file(&app), "~/a\n");
        // A hand-written `~/b` is read as the folder, and `b` removes it.
        let file = app.bookmarks_file.clone().unwrap();
        fs::write(&file, "~/a\n~/b\n").unwrap();
        let _ = app.apply(Command::ToggleBookmarks);
        assert_eq!(
            bookmark_rows(&app),
            [(root.join("a"), false), (root.join("b"), false)]
        );
        let _ = app.apply(Command::Back);
        let _ = app.apply(Command::ChangeDir(root.join("b")));
        let _ = app.apply(Command::ToggleBookmark);
        assert_eq!(message(&app), "Removed bookmark ~/b");
        assert_eq!(bookmark_file(&app), "~/a\n");
    }

    #[test]
    fn without_a_place_for_the_file_b_and_capital_b_report_it() {
        let tmp = three_dirs();
        let mut app = app_in(tmp.path());
        assert_eq!(app.bookmarks_file, None);
        let _ = app.apply(Command::ToggleBookmark);
        assert_eq!(message(&app), crate::bookmarks::NO_FILE.en);
        app.message = None;
        let _ = app.apply(Command::ToggleBookmarks);
        assert_eq!(message(&app), crate::bookmarks::NO_FILE.en);
        assert!(matches!(app.mode, Mode::Filer));
    }

    #[test]
    fn the_no_bookmarks_message_names_the_key_in_effect() {
        use crate::keymap::{Key, KeyMode};
        let tmp = three_dirs();
        let state = tempfile::tempdir().unwrap();
        let mut app = app_with_bookmarks(tmp.path(), state.path());
        let key = |s| Key::parse(s).unwrap();
        app.keymap.bind(KeyMode::Filer, key("b"), None);
        app.keymap
            .bind(KeyMode::Filer, key("M"), Some(Command::ToggleBookmark));
        let _ = app.apply(Command::ToggleBookmarks);
        assert_eq!(message(&app), "No bookmarks (M adds the current folder)");
        app.keymap.bind(KeyMode::Filer, key("M"), None);
        let _ = app.apply(Command::ToggleBookmarks);
        assert_eq!(message(&app), "No bookmarks");
    }

    #[test]
    fn the_bookmark_list_jumps_and_removes_in_the_order_added() {
        let tmp = three_dirs();
        let state = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut app = app_with_bookmarks(root, state.path());
        let _ = app.apply(Command::ToggleBookmarks);
        assert_eq!(message(&app), "No bookmarks (b adds the current folder)");
        assert!(matches!(app.mode, Mode::Filer));
        for d in ["c", "a"] {
            let _ = app.apply(Command::ChangeDir(root.join(d)));
            let _ = app.apply(Command::ToggleBookmark);
        }
        // Another kura (or the user) adds one: read when the list opens.
        let file = app.bookmarks_file.clone().unwrap();
        let text = fs::read_to_string(&file).unwrap();
        fs::write(
            &file,
            format!("{text}# note\n{}\n", root.join("b").display()),
        )
        .unwrap();

        let _ = app.apply(Command::ToggleBookmarks);
        assert_eq!(
            bookmark_rows(&app),
            [
                (root.join("c"), false),
                (root.join("a"), false),
                (root.join("b"), false)
            ]
        );
        // It opens on the current folder, marked `*`.
        let Mode::Dirs { selected, .. } = &app.mode else {
            unreachable!()
        };
        assert_eq!(*selected, 1);
        assert_eq!(
            app.dir_list_current(crate::history::DirListKind::Bookmarks, 3),
            Some(1)
        );
        let _ = app.apply(Command::MoveDown(1));
        let _ = app.apply(Command::Open);
        assert!(matches!(app.mode, Mode::Filer));
        assert_eq!(app.left.current_dir(), root.join("b"));
        // The jump is in the history like any other move.
        let _ = app.apply(Command::HistoryBack(1));
        assert_eq!(app.left.current_dir(), root.join("a"));

        // `d` removes the highlighted one from the file, keeping the note.
        let _ = app.apply(Command::ToggleBookmarks);
        let _ = app.apply(Command::GoTop);
        let _ = app.apply(Command::RemoveBookmark);
        assert!(message(&app).starts_with("Removed bookmark "));
        assert_eq!(
            bookmark_rows(&app),
            [(root.join("a"), false), (root.join("b"), false)]
        );
        assert_eq!(
            bookmark_file(&app),
            format!(
                "{}\n# note\n{}\n",
                root.join("a").display(),
                root.join("b").display()
            )
        );
        // The last row removed: the cursor stays on the new last row.
        let _ = app.apply(Command::GoBottom);
        let _ = app.apply(Command::RemoveBookmark);
        let _ = app.apply(Command::RemoveBookmark);
        assert!(bookmark_rows(&app).is_empty());
        let _ = app.apply(Command::RemoveBookmark); // nothing left
        assert_eq!(bookmark_file(&app), "# note\n");
        // B closes it.
        let _ = app.apply(Command::ToggleBookmarks);
        assert!(matches!(app.mode, Mode::Filer));
    }

    #[test]
    fn a_bookmarked_folder_that_is_gone_is_dimmed_and_reports_an_error() {
        let tmp = three_dirs();
        let state = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut app = app_with_bookmarks(root, state.path());
        let _ = app.apply(Command::ChangeDir(root.join("a")));
        let _ = app.apply(Command::ToggleBookmark);
        let _ = app.apply(Command::ChangeDir(root.into()));
        fs::remove_dir(root.join("a")).unwrap();
        let _ = app.apply(Command::ToggleBookmarks);
        assert_eq!(bookmark_rows(&app), [(root.join("a"), true)]);
        let _ = app.apply(Command::Open);
        assert_eq!(app.left.current_dir(), root);
        let msg = app.message.as_ref().unwrap();
        assert_eq!(msg.level, MessageLevel::Error);
        assert!(msg.text.ends_with(": a"), "{}", msg.text);
    }

    #[test]
    fn remove_bookmark_does_nothing_in_the_history_list() {
        let tmp = three_dirs();
        let state = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut app = app_with_bookmarks(root, state.path());
        let _ = app.apply(Command::ToggleBookmark);
        let before = bookmark_file(&app);
        let _ = app.apply(Command::ToggleHistory);
        let _ = app.apply(Command::RemoveBookmark);
        assert_eq!(bookmark_file(&app), before);
        assert!(matches!(app.mode, Mode::Dirs { .. }));
    }

    /// A pane on an ssh host (an in-memory stand-in for the SFTP
    /// filesystem): listing and file operations go through its `Fs`,
    /// local-only features refuse.
    mod elsewhere {
        use super::*;
        use crate::vfs::{mem::MemFs, Fs, Location};
        use crate::watch::FsEvent;

        fn remote(path: &str) -> Location {
            Location::Remote {
                host: "web".into(),
                path: path.into(),
            }
        }

        /// `app.left` lists `/r` on `fs`; the right pane is the local `dir`.
        fn app_with(dir: &Path, fs: &Arc<MemFs>) -> App {
            let mut app = app_in(dir);
            app.left = Pane::with_fs(Arc::<MemFs>::clone(fs), remote("/r")).unwrap();
            app
        }

        fn fake() -> Arc<MemFs> {
            MemFs::with(&["/r/sub"], &[("/r/a.txt", "hello"), ("/r/sub/b", "b")])
        }

        fn info(app: &App) -> &str {
            app.message.as_ref().map_or("", |m| m.text.as_str())
        }

        #[test]
        fn patterns_and_the_mask_work_on_a_host_and_keep_case() {
            let tmp = abcd();
            let memfs = MemFs::with(&["/r/sub"], &[("/r/a.txt", ""), ("/r/B.TXT", "")]);
            let mut app = app_with(tmp.path(), &memfs);
            assert!(!app.left.ignores_case());
            type_pattern(&mut app, Command::MarkPattern, "*.txt");
            assert_eq!(app.left.marked, [PathBuf::from("/r/a.txt")].into());
            let _ = app.apply(Command::InvertMarks);
            assert_eq!(
                app.left.marked,
                [PathBuf::from("/r/sub"), PathBuf::from("/r/B.TXT")].into()
            );
            type_pattern(&mut app, Command::UnmarkPattern, "*/");
            assert_eq!(app.left.marked, [PathBuf::from("/r/B.TXT")].into());
            type_pattern(&mut app, Command::Mask, "*.TXT");
            assert_eq!(names(&app), ["sub", "B.TXT"]);
            assert_eq!(info(&app), "Showing only *.TXT and the folders");
        }

        #[test]
        fn startup_hide_works_on_a_host() {
            let tmp = abcd();
            let memfs = MemFs::with(
                &["/r/sub"],
                &[
                    ("/r/a.txt", ""),
                    ("/r/a.txt:Zone.Identifier", ""),
                    ("/r/.env", ""),
                ],
            );
            let mut app = app_with(tmp.path(), &memfs);
            assert_eq!(names(&app), ["sub", ".env", "a.txt"]);
            let _ = app.apply(Command::ToggleHidden);
            assert_eq!(
                names(&app),
                ["sub", ".env", "a.txt", "a.txt:Zone.Identifier"]
            );
            let _ = app.apply(Command::ToggleHidden);
            assert_eq!(names(&app), ["sub", "a.txt"]);
        }

        #[test]
        fn a_host_is_compared_by_name_time_and_size_but_not_contents() {
            let tmp = tempfile::tempdir().unwrap();
            fs::write(tmp.path().join("a.txt"), "hello").unwrap();
            fs::write(tmp.path().join("c"), "").unwrap();
            let mut app = app_with(tmp.path(), &fake());
            let _ = app.apply(Command::Compare(CompareBy::Size));
            assert_eq!(
                app.left.marked,
                [PathBuf::from("/r/sub")].into_iter().collect()
            );
            assert_eq!(
                app.right.marked,
                [tmp.path().join("c")].into_iter().collect()
            );
            assert_eq!(info(&app), "Left only 1, right only 1, different 0");
            let _ = app.apply(Command::Compare(CompareBy::Contents));
            assert_eq!(info(&app), "Contents are compared in local folders only");
            // Nothing changed.
            assert_eq!(app.right.marked.len(), 1);
        }

        #[test]
        fn lists_moves_and_opens_files_through_the_pane_fs() {
            let tmp = abcd();
            let mut app = app_with(tmp.path(), &fake());
            assert_eq!(names(&app), ["sub", "a.txt"]);
            assert!(app.left.git.is_none());
            assert_eq!(app.left.local_dir(), None);

            let _ = app.apply(Command::Open);
            assert_eq!(app.left.current_dir(), Path::new("/r/sub"));
            assert_eq!(names(&app), ["b"]);
            let _ = app.apply(Command::MoveLeft);
            assert_eq!(app.left.current_dir(), Path::new("/r"));
            assert_eq!(selected_name(&app), "sub");

            let _ = app.apply(Command::MoveDown(1));
            let _ = app.apply(Command::Open);
            let Mode::Viewer { doc, .. } = &app.mode else {
                panic!(
                    "viewer expected, got {:?}",
                    app.message.as_ref().map(|m| &m.text)
                );
            };
            assert_eq!(doc.title, "a.txt");
            assert_eq!(doc.lines[0].to_string(), "hello");
        }

        #[test]
        fn renames_deletes_and_pastes_on_the_pane_fs() {
            let tmp = abcd();
            let fs = fake();
            let mut app = app_with(tmp.path(), &fs);
            let _ = app.apply(Command::MoveDown(1)); // a.txt
            let _ = app.apply(Command::RenameStart);
            for _ in 0.."a.txt".len() {
                let _ = app.apply(Command::DeleteChar);
            }
            for c in "z.txt".chars() {
                let _ = app.apply(Command::InsertChar(c));
            }
            let _ = app.apply(Command::RenameCommit);
            assert_eq!(fs.read("/r/z.txt").as_deref(), Some("hello"));
            assert!(!fs.exists("/r/a.txt"));
            assert_eq!(selected_name(&app), "z.txt");

            // Pasting onto itself keeps both, copied by streaming.
            let _ = app.apply(Command::Yank);
            let _ = app.apply(Command::Paste);
            assert_eq!(fs.read("/r/z (copy).txt").as_deref(), Some("hello"));
            let _ = app.apply(Command::GoTop); // sub
            let _ = app.apply(Command::Yank);
            let _ = app.apply(Command::Paste);
            assert_eq!(fs.read("/r/sub (copy)/b").as_deref(), Some("b"));

            let _ = app.apply(Command::GoTop);
            let _ = app.apply(Command::Delete(DeleteKind::Permanent));
            let _ = app.apply(Command::ConfirmDelete);
            assert!(!fs.exists("/r/sub"));
            assert!(fs.exists("/r/sub (copy)/b"));
            assert_eq!(info(&app), "Deleted 1 item(s)");
            // The local files were not touched.
            assert!(tmp.path().join("a").exists());
        }

        #[test]
        fn pasting_a_folder_with_an_unreadable_entry_reports_it() {
            let tmp = abcd();
            let fs = fake();
            fs.make_unreadable("/r/sub/b");
            let mut app = app_with(tmp.path(), &fs);
            assert_eq!(selected_name(&app), "sub");
            let _ = app.apply(Command::Yank);
            let _ = app.apply(Command::Paste);
            let msg = app.message.as_ref().unwrap();
            assert_eq!(msg.level, MessageLevel::Error);
            assert_eq!(msg.text, "Permission denied: sub (pasted 0, failed 1)");
        }

        #[test]
        fn open_editor_on_a_remote_document_is_refused() {
            let tmp = abcd();
            let memfs = MemFs::with(&[], &[("/r/a.pptx", "")]);
            let mut app = app_with(tmp.path(), &memfs);
            app.open_external = |_| panic!("must not open a remote file");
            let _ = app.apply(Command::OpenEditor);
            assert_eq!(info(&app), LOCAL_ONLY.en);
            assert_eq!(app.pending_edit, None);
        }

        #[test]
        fn local_only_features_refuse() {
            let tmp = abcd();
            fs::write(tmp.path().join("p.png"), "").unwrap();
            let memfs = MemFs::with(
                &[],
                &[("/r/a.txt", "a"), ("/r/d.pdf", ""), ("/r/p.png", "")],
            );
            let mut app = app_with(tmp.path(), &memfs);
            for cmd in [
                Command::OpenEditor,
                Command::OpenExternal,
                Command::CopyAtPaths,
                Command::CopyFiles,
                Command::Diff,
                Command::ToggleWorktrees,
            ] {
                app.message = None;
                let _ = app.apply(cmd);
                assert_eq!(info(&app), LOCAL_ONLY.en);
                assert!(matches!(app.mode, Mode::Filer));
            }
            // `C` handed nothing to a clipboard tool.
            assert!(!app.clip_files.running);
            assert_eq!(app.pending_edit, None);
            // Diff needs both panes local, whichever is active.
            app.switch_pane();
            app.message = None;
            let _ = app.apply(Command::Diff);
            assert_eq!(info(&app), LOCAL_ONLY.en);
            app.switch_pane();

            // Only the local pane is watched.
            assert_eq!(app.watch_targets(), vec![tmp.path().to_path_buf()]);
            // A watcher event never re-reads it; `R` does.
            memfs.open_write(Path::new("/r/new")).unwrap();
            app.handle_fs_event(&FsEvent::Rescan);
            assert_eq!(names(&app), ["a.txt", "d.pdf", "p.png"]);
            let _ = app.apply(Command::Refresh);
            assert_eq!(names(&app), ["a.txt", "d.pdf", "new", "p.png"]);
        }

        /// PNG bytes of a `w` x `h` image.
        fn png(w: u32, h: u32) -> Vec<u8> {
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(w, h)
                .write_to(&mut out, image::ImageFormat::Png)
                .unwrap();
            out.into_inner()
        }

        fn put(fs: &MemFs, path: &str, bytes: &[u8]) {
            let mut w = fs.open_write(Path::new(path)).unwrap();
            std::io::Write::write_all(&mut w, bytes).unwrap();
            std::io::Write::flush(&mut w).unwrap();
        }

        #[test]
        fn images_on_a_host_are_fetched_and_previewed_with_enter_and_p() {
            let tmp = abcd();
            let memfs = MemFs::with(&[], &[("/r/a.txt", "a")]);
            put(&memfs, "/r/p.png", &png(32, 8));
            put(&memfs, "/r/q.png", &png(12, 6));
            let mut app = app_with(tmp.path(), &memfs);
            assert_eq!(media_flags(&app.left), [false, true, true]);

            // Enter: the gallery, fetched in the background.
            let _ = app.apply(Command::MoveDown(1)); // p.png
            let _ = app.apply(Command::Open);
            assert!(matches!(app.mode, Mode::Preview));
            assert_eq!(app.preview.current(), Some(Path::new("/r/p.png")));
            app.preview.wait_idle();
            assert!(app.preview.shown_info().unwrap()[0].starts_with("32x8  PNG"));
            // j steps to the next image on the host (prefetched).
            let _ = app.apply(Command::MoveDown(1));
            assert_eq!(app.preview.current(), Some(Path::new("/r/q.png")));
            app.preview.wait_idle();
            assert!(app.preview.shown_info().unwrap()[0].starts_with("12x6  PNG"));
            let _ = app.apply(Command::Back);
            assert!(matches!(app.mode, Mode::Filer));

            // `P`: the pane preview shows it too.
            let _ = app.apply(Command::MoveUp(1)); // p.png
            let _ = app.apply(Command::ToggleTextPreview);
            assert!(app.pane_preview_shows_media());
            assert_eq!(app.preview.current(), Some(Path::new("/r/p.png")));
            app.preview.wait_idle();
            assert!(app.preview.shown_info().unwrap()[0].starts_with("32x8  PNG"));
            // `o` still needs a local file.
            let _ = app.apply(Command::OpenExternal);
            assert_eq!(info(&app), LOCAL_ONLY.en);
        }

        #[test]
        fn a_file_over_the_limit_is_reported_in_the_status_line_once() {
            let tmp = abcd();
            let memfs = MemFs::with(&[], &[("/r/a.png", "")]);
            put(&memfs, "/r/b.png", &png(32, 8));
            let mut app = app_with(tmp.path(), &memfs);
            app.preview.set_remote_max(10);
            let _ = app.apply(Command::MoveDown(1)); // b.png
            let _ = app.apply(Command::Open);
            app.preview.wait_idle();
            app.report_fetch_error();
            let m = app.message.take().unwrap();
            assert!(matches!(m.level, crate::app::MessageLevel::Error));
            assert!(
                m.text.starts_with("Too large to preview over ssh (")
                    && m.text.ends_with("; limit 10 B): b.png"),
                "{}",
                m.text
            );
            // Not again on the next draws.
            app.report_fetch_error();
            assert!(app.message.is_none());
        }

        #[test]
        fn documents_on_a_host_get_the_install_hint_of_this_machine() {
            let tmp = abcd();
            let memfs = MemFs::with(&["/r/dir.pdf"], &[("/r/d.pdf", "")]);
            let mut app = app_with(tmp.path(), &memfs);
            assert_eq!(names(&app), ["dir.pdf", "d.pdf"]);
            // A folder is never previewed, whatever its name.
            assert!(!media_flags(&app.left)[0]);
            assert_eq!(app.missing_preview_hint(Path::new("/r/dir.pdf")), None);
            let _ = app.apply(Command::MoveDown(1)); // d.pdf
            let tools = crate::document::Tools::get();
            let kind = crate::document::DocKind::Pdf;
            let expected = crate::document::choose_backend(kind, tools)
                .is_none()
                .then(|| crate::document::missing_hint(kind, tools));
            assert_eq!(app.missing_preview_hint(Path::new("/r/d.pdf")), expected);
        }

        #[test]
        fn a_local_path_from_outside_switches_back_to_the_local_fs() {
            let tmp = abcd();
            let mut app = app_with(tmp.path(), &fake());
            let _ = app.apply(Command::ChangeDir(tmp.path().to_path_buf()));
            assert_eq!(app.left.local_dir(), Some(tmp.path()));
            assert_eq!(names(&app), ["a", "b", "c", "d"]);
        }

        #[test]
        fn large_files_on_a_host_are_not_opened_in_the_viewer() {
            let tmp = abcd();
            let big = "z".repeat(crate::app::REMOTE_VIEW_MAX as usize + 1);
            let fs = MemFs::with(&[], &[("/r/big.txt", &big)]);
            let mut app = app_with(tmp.path(), &fs);
            let _ = app.apply(Command::Open);
            assert!(matches!(app.mode, Mode::Filer));
            assert_eq!(info(&app), "Too large to view over ssh: big.txt");
        }

        #[test]
        fn archives_on_a_host_are_listed_even_when_large() {
            use crate::archive::fixtures::{gzip, tar_bytes, zip_bytes};
            let tmp = abcd();
            let memfs = MemFs::with(&[], &[("/r/a.txt", "a")]);
            let big = vec![0; crate::app::REMOTE_VIEW_MAX as usize + 1];
            put(&memfs, "/r/big.zip", &zip_bytes(&[(b"huge.bin", 0, &big)]));
            let tar = tar_bytes(&[(b"t", tar::EntryType::Regular, &[1; 5000], None)]);
            put(&memfs, "/r/c.tgz", &gzip(&tar));
            let mut app = app_with(tmp.path(), &memfs);
            assert_eq!(names(&app), ["a.txt", "big.zip", "c.tgz"]);
            let _ = app.apply(Command::MoveDown(1)); // big.zip
                                                     // `Enter` goes into it (#204), read through the session.
            let _ = app.apply(Command::Open);
            assert_eq!(names(&app), ["huge.bin"], "{:?}", info(&app));
            assert_eq!(app.left.location.host(), Some("web"));
            let mut read = Vec::new();
            let huge = std::path::Path::new("/r/big.zip/huge.bin");
            let mut r = app.left.fs.open_read(huge).unwrap();
            // Read whole; the fixture writes no CRC-32, which is checked.
            let e = r.read_to_end(&mut read).unwrap_err();
            assert_eq!(e.to_string(), crate::archive_fs::DAMAGED.en);
            assert_eq!(read.len(), big.len());
            // Out again, on the session, with the cursor on the archive.
            let _ = app.apply(Command::MoveLeft);
            assert_eq!(names(&app), ["a.txt", "big.zip", "c.tgz"]);
            assert!(app.left.fs.archive_base().is_none());
            assert_eq!(app.left.selected, 1);

            // A compressed tar has to be read through: within the limit only.
            app.preview.set_remote_max(10);
            let _ = app.apply(Command::MoveDown(1)); // c.tgz
            let _ = app.apply(Command::ToggleTextPreview);
            let text = match app.text_preview.as_ref().map(|p| &p.content) {
                Some(PreviewContent::Message(m)) => m.clone(),
                _ => "no message".into(),
            };
            assert!(
                text.starts_with("Too large to list over ssh (over 10; "),
                "{text}"
            );
            app.preview.set_remote_max(1 << 20);
            let _ = app.apply(Command::ToggleTextPreview);
            let _ = app.apply(Command::ToggleTextPreview);
            let Some(PreviewContent::Text(doc)) = app.text_preview.as_ref().map(|p| &p.content)
            else {
                panic!("a listing expected");
            };
            assert!(doc.lines[0]
                .to_string()
                .starts_with("tar.gz archive: 1 item(s), "));
        }

        #[test]
        fn x_on_a_host_asks_for_permanent_deletion() {
            let tmp = abcd();
            let fs = fake();
            let mut app = app_with(tmp.path(), &fs);
            let _ = app.apply(Command::MoveDown(1)); // a.txt
            let _ = app.apply(Command::Delete(DeleteKind::Normal));
            let Mode::ConfirmDelete { items, kind } = &app.mode else {
                panic!("delete dialog expected");
            };
            assert_eq!(*kind, DeleteKind::Permanent);
            assert_eq!(items, &[PathBuf::from("/r/a.txt")]);
            let _ = app.apply(Command::ConfirmDelete);
            assert!(!fs.exists("/r/a.txt"));
            assert_eq!(info(&app), "Deleted 1 item(s)");
        }

        #[test]
        fn deleting_on_a_host_shows_its_progress_and_can_be_cancelled() {
            let tmp = abcd();
            let tree = || {
                MemFs::with(
                    &["/r/sub/e"],
                    &[("/r/a.txt", "a"), ("/r/sub/b", "b"), ("/r/sub/c", "c")],
                )
            };
            let delete_all = |app: &mut App, stop_at: usize| {
                let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
                app.progress = Box::new(Recorder {
                    seen: Arc::clone(&seen),
                    stop_at,
                });
                let _ = app.apply(Command::GoTop); // sub
                let _ = app.apply(Command::ToggleMark);
                let _ = app.apply(Command::MoveDown(1)); // a.txt
                let _ = app.apply(Command::ToggleMark);
                let _ = app.apply(Command::Delete(DeleteKind::Permanent));
                let _ = app.apply(Command::ConfirmDelete);
                let seen = seen.lock().unwrap().clone();
                seen
            };

            // Counted first (sub, b, c, e, a.txt), then removed one by one.
            let fs = tree();
            let mut app = app_with(tmp.path(), &fs);
            let seen = delete_all(&mut app, usize::MAX);
            assert_eq!(seen[0], "Counting 1 sub  Esc: cancel");
            assert_eq!(seen[5], "Deleting 1/5 b  Esc: cancel");
            assert_eq!(seen[8], "Deleting 4/5 sub  Esc: cancel");
            assert_eq!(seen.last().unwrap(), "Deleting 5/5 a.txt  Esc: cancel");
            assert_eq!(info(&app), "Deleted 2 item(s)");
            assert!(!fs.exists("/r/sub") && !fs.exists("/r/a.txt"));

            // `Esc` after two entries of `sub`: they stay deleted, the rest
            // is left, and the status line says so.
            let fs = tree();
            let mut app = app_with(tmp.path(), &fs);
            let _ = delete_all(&mut app, 5 + 3);
            assert!(!fs.exists("/r/sub/b") && !fs.exists("/r/sub/c"));
            assert!(fs.exists("/r/sub/e") && fs.exists("/r/a.txt"));
            let msg = app.message.as_ref().unwrap();
            assert_eq!(msg.level, MessageLevel::Error);
            assert_eq!(
                msg.text,
                "Delete cancelled (deleted 0 item(s), removed 2/5 entries)"
            );
            // The listing shows what is left.
            let names: Vec<_> = app
                .left
                .items
                .iter()
                .map(crate::vfs::Entry::file_name)
                .collect();
            assert_eq!(names, ["sub", "a.txt"]);

            // `Esc` after `sub`, before `a.txt`.
            let fs = tree();
            let mut app = app_with(tmp.path(), &fs);
            let _ = delete_all(&mut app, 5 + 5);
            assert!(!fs.exists("/r/sub") && fs.exists("/r/a.txt"));
            assert_eq!(
                info(&app),
                "Delete cancelled (deleted 1 item(s), removed 4/5 entries)"
            );

            // `Esc` while counting: nothing is deleted.
            let fs = tree();
            let mut app = app_with(tmp.path(), &fs);
            let _ = delete_all(&mut app, 2);
            assert!(fs.exists("/r/sub/b") && fs.exists("/r/a.txt"));
            assert_eq!(info(&app), "Delete cancelled; nothing was deleted");
        }

        #[test]
        fn an_entry_on_a_host_that_cannot_be_deleted_leaves_the_others_going() {
            let tmp = abcd();
            let fs = fake();
            fs.make_unreadable("/r/sub/b");
            let mut app = app_with(tmp.path(), &fs);
            let _ = app.apply(Command::ToggleMark); // sub
            let _ = app.apply(Command::MoveDown(1)); // a.txt
            let _ = app.apply(Command::ToggleMark);
            let _ = app.apply(Command::Delete(DeleteKind::Permanent));
            let _ = app.apply(Command::ConfirmDelete);
            assert!(fs.exists("/r/sub/b"));
            assert!(!fs.exists("/r/a.txt"));
            let msg = app.message.as_ref().unwrap();
            assert_eq!(msg.level, MessageLevel::Error);
            assert_eq!(msg.text, "Permission denied: sub (deleted 1, failed 1)");
        }

        #[test]
        fn deleting_on_a_host_is_said_in_japanese() {
            let _ja = crate::i18n::use_lang(crate::i18n::Lang::Ja);
            let tmp = abcd();
            let fs = fake();
            let mut app = app_with(tmp.path(), &fs);
            app.progress = Box::new(Recorder {
                seen: Arc::new(std::sync::Mutex::new(Vec::new())),
                stop_at: 3 + 2,
            });
            let _ = app.apply(Command::ToggleMark); // sub
            let _ = app.apply(Command::MoveDown(1)); // a.txt
            let _ = app.apply(Command::ToggleMark);
            let _ = app.apply(Command::Delete(DeleteKind::Permanent));
            let _ = app.apply(Command::ConfirmDelete);
            assert_eq!(info(&app), "削除をやめた（0 件を削除・1/3 個を消した）");
        }

        /// A `~/.ssh/config` listing `web` and `db`.
        fn with_hosts(app: &mut App, home: &Path) {
            fs::create_dir_all(home.join(".ssh")).unwrap();
            fs::write(home.join(".ssh/config"), "Host web db\nHost *\n").unwrap();
            app.ssh_config = Some(crate::app::SshConfig {
                config: home.join(".ssh/config"),
                home: home.to_path_buf(),
            });
        }

        #[test]
        fn the_host_list_connects_and_goes_back_to_the_local_disk() {
            let tmp = abcd();
            let home = tempfile::tempdir().unwrap();
            let mut app = app_in(tmp.path());
            with_hosts(&mut app, home.path());
            let _ = app.apply(Command::ToggleHosts);
            let Mode::Hosts { items, selected } = &app.mode else {
                panic!("host list expected");
            };
            assert_eq!(items, &["web", "db"]);
            assert_eq!(*selected, 0); // Local
            let _ = app.apply(Command::MoveDown(5));
            let _ = app.apply(Command::MoveUp(1));
            let _ = app.apply(Command::Open); // web
            assert!(matches!(app.mode, Mode::Filer));
            assert_eq!(app.pending_connect.as_deref(), Some("web"));

            // What `remote::connect` does once ssh is up.
            let fs = fake();
            app.pending_connect = None;
            app.open_remote("web", Arc::<MemFs>::clone(&fs), "/r".into());
            assert_eq!(app.left.location, remote("/r"));
            assert_eq!(info(&app), "Connected to web");
            assert_eq!(names(&app), ["sub", "a.txt"]);

            // The other pane reuses the session: no second login.
            app.switch_pane();
            let _ = app.apply(Command::ToggleHosts);
            let _ = app.apply(Command::MoveDown(1));
            let _ = app.apply(Command::Open);
            assert_eq!(app.pending_connect, None);
            assert_eq!(app.right.location, remote("/r"));

            // "Local" takes it back to where it was.
            let _ = app.apply(Command::ToggleHosts);
            let Mode::Hosts { selected, .. } = &app.mode else {
                panic!("host list expected");
            };
            assert_eq!(*selected, 1); // starts on the pane's host
            let _ = app.apply(Command::GoTop);
            let _ = app.apply(Command::Open);
            assert_eq!(app.right.local_dir(), Some(tmp.path()));
            assert_eq!(app.exit_dir(), tmp.path());
            app.switch_pane();
            // The active pane is remote: the other one's directory.
            assert_eq!(app.exit_dir(), tmp.path());

            // `S` and `Esc` close the list.
            let _ = app.apply(Command::ToggleHosts);
            let _ = app.apply(Command::ToggleHosts);
            assert!(matches!(app.mode, Mode::Filer));
        }

        #[test]
        fn a_broken_session_is_not_reused() {
            let tmp = abcd();
            let mut app = app_in(tmp.path());
            let fs = fake();
            app.open_remote("web", Arc::<MemFs>::clone(&fs), "/r".into());
            fs.kill();
            app.switch_pane();
            app.connect_host("web");
            assert_eq!(app.pending_connect.as_deref(), Some("web"));
            assert_eq!(app.right.local_dir(), Some(tmp.path()));
            // The new session replaces the broken one.
            let fresh = fake();
            app.open_remote("web", Arc::<MemFs>::clone(&fresh), "/r".into());
            assert_eq!(app.connections.len(), 1);
            app.pending_connect = None;
            app.connect_host("web");
            assert_eq!(app.pending_connect, None);
        }

        #[test]
        fn the_history_goes_back_to_a_host_and_reconnects() {
            let tmp = abcd();
            let mut app = app_in(tmp.path());
            let fs = fake();
            app.open_remote("web", Arc::<MemFs>::clone(&fs), "/r".into());
            let _ = app.apply(Command::Open); // /r/sub
            assert_eq!(app.left.location, remote("/r/sub"));
            let _ = app.apply(Command::ToggleHosts);
            let _ = app.apply(Command::Open); // Local
            assert_eq!(app.left.local_dir(), Some(tmp.path()));

            // On the open session.
            let _ = app.apply(Command::HistoryBack(1));
            assert_eq!(app.left.location, remote("/r/sub"));
            assert_eq!(app.pending_connect, None);
            let _ = app.apply(Command::HistoryBack(1));
            assert_eq!(app.left.location, remote("/r"));
            let _ = app.apply(Command::HistoryForward(2));
            assert_eq!(app.left.local_dir(), Some(tmp.path()));

            // The list shows `host:/path`.
            let _ = app.apply(Command::ToggleHistory);
            let Mode::Dirs { items, .. } = &app.mode else {
                panic!("history list expected");
            };
            let labels: Vec<String> = items
                .iter()
                .map(|r| crate::history::location_label(&r.location, &[]))
                .collect();
            assert_eq!(labels[1..3], ["web:/r/sub", "web:/r"]);
            let now = std::time::Instant::now();
            // Folders on a host are not asked about.
            assert!(
                items
                    .iter()
                    .filter(|r| r.location.host().is_some())
                    .all(|r| app.dir_presence(&r.location, now)
                        == crate::dir_check::Presence::Unknown)
            );

            // The session ended: choosing /r/sub connects again, then
            // lists it (not the home) and makes it the current entry.
            fs.kill();
            let _ = app.apply(Command::MoveDown(1));
            let _ = app.apply(Command::Open);
            assert_eq!(app.pending_connect.as_deref(), Some("web"));
            assert_eq!(app.left.local_dir(), Some(tmp.path()));
            assert_eq!(app.left.history.index(), 3);
            app.pending_connect = None;
            app.open_remote("web", fake(), "/r".into());
            assert_eq!(app.left.location, remote("/r/sub"));
            assert_eq!(info(&app), "Connected to web");
            assert_eq!(app.left.history.index(), 2);
            assert_eq!(app.left.history.entries().len(), 4);
            // The next connection from the host list opens the home again.
            assert_eq!(app.pending_dir, None);
            assert_eq!(app.pending_history, None);
        }

        #[test]
        fn a_history_folder_gone_from_the_host_reports_an_error() {
            let tmp = abcd();
            let mut app = app_in(tmp.path());
            let fs = fake();
            app.open_remote("web", Arc::<MemFs>::clone(&fs), "/r".into());
            let _ = app.apply(Command::Open); // /r/sub
            let _ = app.apply(Command::ToggleHosts);
            let _ = app.apply(Command::Open); // Local
            fs.remove_dir_all(Path::new("/r/sub")).unwrap();
            let _ = app.apply(Command::HistoryBack(1));
            assert_eq!(app.left.local_dir(), Some(tmp.path()));
            assert_eq!(
                app.message.as_ref().map(|m| m.level),
                Some(crate::app::MessageLevel::Error)
            );
            assert_eq!(app.left.history.index(), 3);
        }

        #[test]
        fn a_bookmark_on_a_host_is_host_path_and_reconnects() {
            let tmp = abcd();
            let state = tempfile::tempdir().unwrap();
            let mut app = app_with_bookmarks(tmp.path(), state.path());
            let fs = fake();
            app.open_remote("web", Arc::<MemFs>::clone(&fs), "/r".into());
            let _ = app.apply(Command::Open); // /r/sub
            let _ = app.apply(Command::ToggleBookmark);
            assert_eq!(info(&app), "Bookmarked web:/r/sub");
            assert_eq!(bookmark_file(&app), "web:/r/sub\n");
            let _ = app.apply(Command::ToggleHosts);
            let _ = app.apply(Command::Open); // Local

            // On the open session.
            let _ = app.apply(Command::ToggleBookmarks);
            assert_eq!(bookmark_rows(&app), [(PathBuf::from("/r/sub"), false)]);
            let _ = app.apply(Command::Open);
            assert_eq!(app.left.location, remote("/r/sub"));
            assert_eq!(app.pending_connect, None);
            let _ = app.apply(Command::ToggleHosts);
            let _ = app.apply(Command::Open); // Local

            // The session ended: connect again, then list the folder.
            fs.kill();
            let _ = app.apply(Command::ToggleBookmarks);
            let _ = app.apply(Command::Open);
            assert_eq!(app.pending_connect.as_deref(), Some("web"));
            assert_eq!(app.left.local_dir(), Some(tmp.path()));
            app.pending_connect = None;
            app.open_remote("web", fake(), "/r".into());
            assert_eq!(app.left.location, remote("/r/sub"));
            assert_eq!(info(&app), "Connected to web");
            assert_eq!(app.pending_dir, None);

            // b on the host again removes it.
            let _ = app.apply(Command::ToggleBookmark);
            assert_eq!(info(&app), "Removed bookmark web:/r/sub");
            assert_eq!(bookmark_file(&app), "");
        }

        #[test]
        fn exit_dir_falls_back_to_the_launch_dir() {
            let tmp = abcd();
            let mut app = app_with(tmp.path(), &fake());
            app.right = Pane::with_fs(fake(), remote("/r")).unwrap();
            assert_eq!(app.exit_dir(), tmp.path());
        }

        #[test]
        fn no_hosts_still_offers_local() {
            let tmp = abcd();
            let home = tempfile::tempdir().unwrap();
            let mut app = app_in(tmp.path());
            app.ssh_config = Some(crate::app::SshConfig {
                config: home.path().join(".ssh/config"),
                home: home.path().to_path_buf(),
            });
            let _ = app.apply(Command::ToggleHosts);
            assert!(matches!(&app.mode, Mode::Hosts { items, .. } if items.is_empty()));
            assert_eq!(info(&app), "No hosts in ~/.ssh/config");
        }

        fn type_text(app: &mut App, text: &str) {
            for c in text.chars() {
                let _ = app.apply(Command::InsertChar(c));
            }
        }

        #[test]
        fn new_folders_on_a_host_and_locally() {
            let tmp = abcd();
            let fs = fake();
            let mut app = app_with(tmp.path(), &fs);
            let _ = app.apply(Command::MakeDirStart);
            type_text(&mut app, "newx");
            let _ = app.apply(Command::DeleteChar);
            let _ = app.apply(Command::MakeDirCommit);
            assert!(fs.exists("/r/new"));
            assert_eq!(selected_name(&app), "new");
            assert_eq!(info(&app), "Created new");

            let _ = app.apply(Command::MakeDirStart);
            type_text(&mut app, "new");
            let _ = app.apply(Command::MakeDirCommit);
            assert_eq!(app.message.as_ref().unwrap().level, MessageLevel::Error);

            let _ = app.apply(Command::MakeDirStart);
            type_text(&mut app, "a/b");
            let _ = app.apply(Command::MakeDirCommit);
            assert_eq!(info(&app), "Invalid folder name: a/b");

            let _ = app.apply(Command::MakeDirStart);
            let _ = app.apply(Command::Back);
            assert!(matches!(app.mode, Mode::Filer));

            app.switch_pane(); // local
            let _ = app.apply(Command::MakeDirStart);
            type_text(&mut app, "dir");
            let _ = app.apply(Command::MakeDirCommit);
            assert!(tmp.path().join("dir").is_dir());
            assert_eq!(selected_name(&app), "dir");
        }

        #[test]
        fn pastes_copy_between_a_host_and_the_local_disk() {
            let tmp = abcd();
            fs::create_dir(tmp.path().join("ld")).unwrap();
            fs::write(tmp.path().join("ld/x"), "x").unwrap();
            let fs = fake();
            let mut app = app_with(tmp.path(), &fs);

            // Host -> local: a file and a folder.
            let _ = app.apply(Command::ToggleMark); // sub
            let _ = app.apply(Command::MoveDown(1));
            let _ = app.apply(Command::ToggleMark); // a.txt
            let _ = app.apply(Command::Yank);
            app.switch_pane();
            let _ = app.apply(Command::Paste);
            assert_eq!(info(&app), "Pasted 2 item(s)");
            assert_eq!(
                fs::read_to_string(tmp.path().join("a.txt")).unwrap(),
                "hello"
            );
            assert_eq!(fs::read_to_string(tmp.path().join("sub/b")).unwrap(), "b");

            // Local -> host, with a collision answered "keep both".
            let _ = app.apply(Command::GoTop); // ld
            let _ = app.apply(Command::Yank);
            let pos = app
                .right
                .items
                .iter()
                .position(|e| e.file_name() == "a.txt");
            app.right.selected = pos.unwrap();
            let _ = app.apply(Command::ToggleMark);
            app.right.selected = 0;
            let _ = app.apply(Command::ToggleMark);
            let _ = app.apply(Command::Yank);
            app.switch_pane();
            let _ = app.apply(Command::Paste);
            assert!(matches!(app.mode, Mode::PasteConflict { .. }));
            let _ = app.apply(Command::ResolvePaste(ConflictChoice::Resolve(
                crate::paste::Resolution::KeepBoth,
                false,
            )));
            assert_eq!(info(&app), "Pasted 2 item(s)");
            assert_eq!(fs.read("/r/ld/x").as_deref(), Some("x"));
            assert_eq!(fs.read("/r/a (copy).txt").as_deref(), Some("hello"));
        }

        #[test]
        fn copying_from_one_host_to_another_is_refused() {
            let tmp = abcd();
            let mut app = app_with(tmp.path(), &fake());
            app.right = Pane::with_fs(
                fake(),
                Location::Remote {
                    host: "db".into(),
                    path: "/r".into(),
                },
            )
            .unwrap();
            let _ = app.apply(Command::Yank);
            app.switch_pane();
            let _ = app.apply(Command::Paste);
            assert_eq!(info(&app), "Cannot copy from one ssh host to another");
        }

        #[test]
        fn angle_brackets_share_the_ssh_session() {
            let tmp = abcd();
            let fs = fake();
            let mut app = app_with(tmp.path(), &fs);
            let _ = app.apply(Command::MoveDown(1)); // a.txt
            let _ = app.apply(Command::MoveRight); // focus the local pane
            let _ = app.apply(Command::SyncFromOther);
            assert_eq!(app.right.location, remote("/r"));
            assert!(Arc::ptr_eq(&app.left.fs, &app.right.fs));
            assert_eq!(selected_name(&app), "a.txt");
            assert_eq!(app.right.local_dir(), None);
            assert!(app.right.git.is_none());

            // `>` from a local pane brings the remote one back home.
            let local = tempfile::tempdir().unwrap();
            app.right
                .change_dir_local(local.path().to_path_buf())
                .unwrap();
            let _ = app.apply(Command::SyncToOther);
            assert_eq!(app.left.location, Location::Local(local.path().into()));
            assert!(matches!(app.active, PaneType::Right));
        }

        /// `/r` with `sub/b`, `a.txt` and an empty `dst`; the left pane
        /// lists `/r`, the right one `right` on the same host.
        fn same_host(right: &str) -> (App, Arc<MemFs>, tempfile::TempDir) {
            let tmp = abcd();
            let fs = MemFs::with(
                &["/r/sub/in", "/r/dst"],
                &[("/r/a.txt", "hello"), ("/r/sub/b", "b")],
            );
            let mut app = app_with(tmp.path(), &fs);
            app.right = Pane::with_fs(Arc::<MemFs>::clone(&fs), remote(right)).unwrap();
            (app, fs, tmp)
        }

        fn select(app: &mut App, name: &str) {
            let pane = app.current_pane_mut();
            pane.selected = pane
                .items
                .iter()
                .position(|e| e.file_name() == name)
                .unwrap();
        }

        #[test]
        fn c_and_m_copy_and_move_within_a_host() {
            let (mut app, fs, _tmp) = same_host("/r/dst");
            select(&mut app, "a.txt");
            let _ = app.apply(Command::CopyToOther);
            assert_eq!(info(&app), "Copied 1 item(s) to web:/r/dst");
            assert_eq!(fs.read("/r/dst/a.txt").as_deref(), Some("hello"));
            assert!(fs.exists("/r/a.txt"));
            assert_eq!(names_of(&app.right), ["a.txt"]);

            // Moving both: `a.txt` collides and is overwritten.
            select(&mut app, "sub");
            let _ = app.apply(Command::ToggleMark);
            select(&mut app, "a.txt");
            let _ = app.apply(Command::ToggleMark);
            let _ = app.apply(Command::MoveToOther);
            assert!(matches!(app.mode, Mode::PasteConflict { .. }));
            assert!(fs.exists("/r/sub"), "nothing moves before the answer");
            let _ = app.apply(Command::ResolvePaste(ConflictChoice::Resolve(
                crate::paste::Resolution::Overwrite,
                false,
            )));
            assert_eq!(info(&app), "Moved 2 item(s) to web:/r/dst");
            assert!(!fs.exists("/r/sub") && !fs.exists("/r/a.txt"));
            assert_eq!(fs.read("/r/dst/sub/b").as_deref(), Some("b"));
            assert_eq!(fs.read("/r/dst/a.txt").as_deref(), Some("hello"));
            // No staging leftovers; both panes re-read; marks cleared.
            assert_eq!(names_of(&app.right), ["sub", "a.txt"]);
            assert_eq!(names(&app), ["dst"]);
            assert!(app.left.marked.is_empty());
        }

        #[test]
        fn move_falls_back_to_copy_when_rename_crosses_devices() {
            let (mut app, fs, _tmp) = same_host("/r/dst");
            fs.refuse_moves();
            select(&mut app, "sub");
            let _ = app.apply(Command::MoveToOther);
            assert_eq!(info(&app), "Moved 1 item(s) to web:/r/dst");
            assert!(!fs.exists("/r/sub"));
            assert_eq!(fs.read("/r/dst/sub/b").as_deref(), Some("b"));
            assert!(fs.exists("/r/dst/sub/in"));
        }

        #[test]
        fn same_folder_and_folder_into_itself_are_refused() {
            let (mut app, fs, _tmp) = same_host("/r");
            let _ = app.apply(Command::MoveToOther);
            assert_eq!(info(&app), "Source and destination are the same");
            let _ = app.apply(Command::CopyToOther);
            assert_eq!(info(&app), "Source and destination are the same");

            let (mut app, fs2, _tmp) = same_host("/r/sub/in");
            select(&mut app, "sub");
            let _ = app.apply(Command::MoveToOther);
            assert_eq!(info(&app), "Cannot move a folder into itself: sub");
            assert_eq!(app.message.as_ref().unwrap().level, MessageLevel::Error);
            let _ = app.apply(Command::CopyToOther);
            assert_eq!(info(&app), "Cannot copy a folder into itself: sub");
            for f in [&fs, &fs2] {
                assert_eq!(f.read("/r/sub/b").as_deref(), Some("b"));
                assert!(f.exists("/r/sub/in") && !f.exists("/r/sub/in/sub"));
            }
            // A file next to it can still go there.
            select(&mut app, "a.txt");
            let _ = app.apply(Command::MoveToOther);
            assert_eq!(fs2.read("/r/sub/in/a.txt").as_deref(), Some("hello"));
        }

        #[test]
        fn cancelling_the_collision_dialog_moves_nothing() {
            let (mut app, fs, _tmp) = same_host("/r/dst");
            select(&mut app, "a.txt");
            let _ = app.apply(Command::CopyToOther);
            let _ = app.apply(Command::ToggleMark);
            let _ = app.apply(Command::MoveToOther);
            assert!(matches!(app.mode, Mode::PasteConflict { .. }));
            let _ = app.apply(Command::Back);
            assert_eq!(info(&app), "Move cancelled");
            assert!(fs.exists("/r/a.txt"));
            assert_eq!(app.left.marked.len(), 1);
        }

        #[test]
        fn m_moves_between_a_host_and_the_local_disk() {
            let tmp = abcd();
            let fs = fake();
            let mut app = app_with(tmp.path(), &fs);
            let _ = app.apply(Command::ToggleMark); // sub
            select(&mut app, "a.txt");
            let _ = app.apply(Command::ToggleMark);
            let _ = app.apply(Command::MoveToOther);
            assert!(
                info(&app).starts_with("Moved 2 item(s) to "),
                "{}",
                info(&app)
            );
            assert_eq!(fs::read_to_string(tmp.path().join("sub/b")).unwrap(), "b");
            assert_eq!(
                fs::read_to_string(tmp.path().join("a.txt")).unwrap(),
                "hello"
            );
            assert!(!fs.exists("/r/sub") && !fs.exists("/r/a.txt"));
            assert!(names_of(&app.right).contains(&"a.txt".to_string()));
            assert!(names(&app).is_empty());

            // And back with F5 semantics (copy): the local file stays.
            app.switch_pane();
            select(&mut app, "a");
            let _ = app.apply(Command::CopyToOther);
            assert_eq!(info(&app), "Copied 1 item(s) to web:/r");
            assert_eq!(fs.read("/r/a").as_deref(), Some("a"));
            assert!(tmp.path().join("a").exists());
        }

        #[test]
        fn a_folder_that_is_not_copied_completely_is_kept() {
            let tmp = abcd();
            let fs = fake();
            fs.make_unreadable("/r/sub/b");
            let mut app = app_with(tmp.path(), &fs);
            let _ = app.apply(Command::ToggleMark); // sub
            select(&mut app, "a.txt");
            let _ = app.apply(Command::ToggleMark);
            let _ = app.apply(Command::MoveToOther);
            let msg = app.message.as_ref().unwrap();
            assert_eq!(msg.level, MessageLevel::Error);
            assert_eq!(msg.text, "Permission denied: sub (moved 1, failed 1)");
            assert!(fs.exists("/r/sub/b"));
            assert!(!fs.exists("/r/a.txt"));
            assert!(tmp.path().join("a.txt").exists());
        }

        #[test]
        fn c_and_m_work_from_one_host_to_another() {
            let tmp = abcd();
            let web = fake();
            let db = MemFs::with(&["/d"], &[]);
            let mut app = app_with(tmp.path(), &web);
            app.right = Pane::with_fs(
                Arc::<MemFs>::clone(&db),
                Location::Remote {
                    host: "db".into(),
                    path: "/d".into(),
                },
            )
            .unwrap();
            select(&mut app, "a.txt");
            let _ = app.apply(Command::MoveToOther);
            assert_eq!(info(&app), "Moved 1 item(s) to db:/d");
            assert_eq!(db.read("/d/a.txt").as_deref(), Some("hello"));
            assert!(!web.exists("/r/a.txt"));
            let _ = app.apply(Command::CopyToOther); // sub
            assert_eq!(info(&app), "Copied 1 item(s) to db:/d");
            assert_eq!(db.read("/d/sub/b").as_deref(), Some("b"));
            assert!(web.exists("/r/sub/b"));
        }

        /// Records the progress and cancels at the `stop_at`-th report.
        struct Recorder {
            seen: Arc<std::sync::Mutex<Vec<String>>>,
            stop_at: usize,
        }

        impl crate::progress::Progress for Recorder {
            fn update(&mut self, s: &crate::progress::Status) -> bool {
                let mut seen = self.seen.lock().unwrap();
                seen.push(crate::progress::text(s));
                seen.len() < self.stop_at
            }
        }

        #[test]
        fn copies_with_a_host_report_progress_and_can_be_cancelled() {
            let tmp = abcd();
            let big = "z".repeat(600 * 1024);
            let fs = MemFs::with(&[], &[("/r/1big", &big), ("/r/2small", "s")]);
            let mut app = app_with(tmp.path(), &fs);
            let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
            app.progress = Box::new(Recorder {
                seen: Arc::clone(&seen),
                stop_at: usize::MAX,
            });
            let _ = app.apply(Command::ToggleMark);
            let _ = app.apply(Command::MoveDown(1));
            let _ = app.apply(Command::ToggleMark);
            let _ = app.apply(Command::Yank);
            app.switch_pane();
            let _ = app.apply(Command::Paste);
            assert_eq!(info(&app), "Pasted 2 item(s)");
            assert_eq!(
                seen.lock().unwrap().first().map(String::as_str),
                Some("Copying 1/2 1big 0.0/600.0 KiB  Esc: cancel")
            );
            assert_eq!(
                seen.lock().unwrap().last().map(String::as_str),
                Some("Copying 2/2 2small 1/1 B  Esc: cancel")
            );

            // Cancelled in the middle of the big file: it is removed and
            // the rest is not copied.
            let out = tempfile::tempdir().unwrap();
            let _ = app.apply(Command::ChangeDir(out.path().to_path_buf()));
            app.progress = Box::new(Recorder {
                seen: Arc::clone(&seen),
                stop_at: seen.lock().unwrap().len() + 2,
            });
            let _ = app.apply(Command::Paste);
            assert_eq!(info(&app), "Paste cancelled (pasted 0)");
            assert_eq!(fs::read_dir(out.path()).unwrap().count(), 0);
        }

        #[test]
        fn moves_with_a_host_report_moving() {
            let tmp = abcd();
            let fs = fake();
            let mut app = app_with(tmp.path(), &fs);
            let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
            app.progress = Box::new(Recorder {
                seen: Arc::clone(&seen),
                stop_at: usize::MAX,
            });
            select(&mut app, "a.txt");
            let _ = app.apply(Command::MoveToOther);
            assert!(info(&app).starts_with("Moved 1 item(s) to "));
            assert_eq!(
                seen.lock().unwrap().first().map(String::as_str),
                Some("Moving 1/1 a.txt 0/5 B  Esc: cancel")
            );
            // A copy still says `Copying`.
            seen.lock().unwrap().clear();
            let _ = app.apply(Command::CopyToOther); // sub
            assert_eq!(
                seen.lock().unwrap().first().map(String::as_str),
                Some("Copying 1/1 b 0/1 B  Esc: cancel")
            );
        }

        #[test]
        fn the_progress_is_in_japanese_on_a_japanese_screen() {
            let _ja = crate::i18n::use_lang(crate::i18n::Lang::Ja);
            let tmp = abcd();
            let fs = fake();
            let mut app = app_with(tmp.path(), &fs);
            let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
            app.progress = Box::new(Recorder {
                seen: Arc::clone(&seen),
                stop_at: usize::MAX,
            });
            select(&mut app, "a.txt");
            let _ = app.apply(Command::MoveToOther);
            assert_eq!(
                seen.lock().unwrap().first().map(String::as_str),
                Some("移動中 1/1 a.txt 0/5 B  Esc: 止める")
            );
            seen.lock().unwrap().clear();
            let _ = app.apply(Command::CopyToOther); // sub
            assert_eq!(
                seen.lock().unwrap().first().map(String::as_str),
                Some("コピー中 1/1 b 0/1 B  Esc: 止める")
            );
        }

        #[test]
        fn cancel_task_without_a_task_does_nothing() {
            let tmp = abcd();
            let mut app = app_in(tmp.path());
            let before = app.current_pane().selected;
            let _ = app.apply(Command::CancelTask);
            assert!(app.message.is_none());
            assert!(matches!(app.mode, Mode::Filer));
            assert_eq!(app.current_pane().selected, before);
            assert!(!app.tasks.active());
        }

        #[test]
        fn copies_between_local_panes_report_each_file_and_stop_between_files() {
            let tmp = abcd();
            fs::create_dir(tmp.path().join("e")).unwrap();
            for name in ["1.txt", "2.txt", "3.txt"] {
                fs::write(tmp.path().join("e").join(name), name).unwrap();
            }
            let out = tempfile::tempdir().unwrap();
            let mut app = app_in(tmp.path());
            app.right.change_dir(out.path().to_path_buf()).unwrap();
            let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
            app.progress = Box::new(Recorder {
                seen: Arc::clone(&seen),
                stop_at: usize::MAX,
            });
            select(&mut app, "a");
            let _ = app.apply(Command::Yank);
            app.switch_pane();
            let _ = app.apply(Command::Paste);
            assert_eq!(info(&app), "Pasted 1 item(s)");
            // Whole files (`fs::copy`), named without sizes.
            assert_eq!(*seen.lock().unwrap(), ["Copying 1/1 a  Esc: cancel"]);

            // Cancelled at the second file of a folder: the folder copied
            // in part is removed, the source stays.
            app.switch_pane();
            select(&mut app, "e");
            seen.lock().unwrap().clear();
            app.progress = Box::new(Recorder {
                seen: Arc::clone(&seen),
                stop_at: 2,
            });
            let _ = app.apply(Command::CopyToOther);
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 2, "{seen:?}");
            assert!(seen
                .iter()
                .all(|s| s.starts_with("Copying 1/1 ") && s.ends_with(".txt  Esc: cancel")));
            assert_eq!(info(&app), "Copy cancelled (copied 0)");
            assert!(!out.path().join("e").exists());
            assert!(tmp.path().join("e").join("3.txt").exists());
        }
    }

    mod ai_guard {
        use super::*;

        /// The start folder `proj` (with `a.txt`, `.env`, `secrets/key`), a
        /// folder `out` outside it, and an app started in `proj` whose AI
        /// log is `log`.
        struct Setup {
            _tmp: tempfile::TempDir,
            proj: PathBuf,
            out: PathBuf,
            log: PathBuf,
            app: App,
        }

        fn setup() -> Setup {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let (proj, out) = (root.join("proj"), root.join("out"));
            fs::create_dir_all(proj.join("secrets")).unwrap();
            fs::create_dir_all(&out).unwrap();
            fs::write(proj.join("a.txt"), "a").unwrap();
            fs::write(proj.join(".env"), "e").unwrap();
            fs::write(proj.join("secrets/key"), "k").unwrap();
            fs::write(out.join("o.txt"), "o").unwrap();
            fs::write(out.join("id.pem"), "p").unwrap();
            let mut app = app_in(&proj);
            app.guard = deny_policy(&proj, &[".env", "secrets", "*.pem"]);
            let log = root.join("state/ai-actions.log");
            app.ai_log = Some(log.clone());
            Setup {
                _tmp: tmp,
                proj,
                out,
                log,
                app,
            }
        }

        fn log_lines(log: &Path) -> Vec<serde_json::Value> {
            fs::read_to_string(log)
                .unwrap_or_default()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect()
        }

        #[test]
        fn kura_msg_is_refused_outside_the_allowed_folders() {
            let mut s = setup();
            let err = s
                .app
                .apply_external(Command::Reveal(s.out.join("o.txt")))
                .unwrap_err();
            assert!(err.starts_with("AI guard refused reveal:"), "{err}");
            assert!(!err.contains("o.txt") && !err.contains(s.out.to_str().unwrap()));
            assert_eq!(message(&s.app), err);
            assert_eq!(s.app.current_pane().current_dir(), s.proj);
            let err = s
                .app
                .apply_external(Command::ChangeDir(s.out.clone()))
                .unwrap_err();
            assert!(err.starts_with("AI guard refused cd:"), "{err}");
            // `..` and a link do not get out.
            let up = s.proj.join("../out");
            assert!(s.app.apply_external(Command::ChangeDir(up)).is_err());
            std::os::unix::fs::symlink(&s.out, s.proj.join("door")).unwrap();
            let door = s.proj.join("door");
            assert!(s.app.apply_external(Command::ChangeDir(door)).is_err());
            assert_eq!(s.app.current_pane().current_dir(), s.proj);
            // Revealing the start folder lists the folder above it.
            let proj = s.proj.clone();
            assert!(s.app.apply_external(Command::Reveal(proj)).is_err());
        }

        #[test]
        fn kura_msg_is_refused_in_denied_places_without_naming_them() {
            let mut s = setup();
            for path in [s.proj.join(".env"), s.proj.join("secrets/key")] {
                let err = s.app.apply_external(Command::Reveal(path)).unwrap_err();
                assert!(err.contains("[ai] deny"), "{err}");
                assert!(!err.contains(".env") && !err.contains("secrets"), "{err}");
            }
            let secrets = s.proj.join("secrets");
            assert!(s.app.apply_external(Command::ChangeDir(secrets)).is_err());
            // A link with a harmless name to a denied file.
            std::os::unix::fs::symlink(s.proj.join(".env"), s.proj.join("notes")).unwrap();
            let notes = s.proj.join("notes");
            assert!(s.app.apply_external(Command::Reveal(notes)).is_err());
            assert_eq!(s.app.current_pane().current_dir(), s.proj);
        }

        #[test]
        fn allowed_requests_run_and_everything_is_logged() {
            let mut s = setup();
            let a = s.proj.join("a.txt");
            assert_eq!(s.app.apply_external(Command::Reveal(a.clone())), Ok(()));
            assert_eq!(selected_name(&s.app), "a.txt");
            let _ = s.app.apply_external(Command::Reveal(s.out.join("o.txt")));
            let lines = log_lines(&s.log);
            assert_eq!(lines.len(), 2);
            assert_eq!(lines[0]["op"], "reveal");
            assert_eq!(lines[0]["path"], a.to_str().unwrap());
            assert_eq!(lines[0]["result"], "allowed");
            assert_eq!(lines[1]["result"], "refused");
            assert!(lines[1]["reason"].as_str().unwrap().contains("outside"));
            assert!(lines[0]["time"].as_str().unwrap().ends_with('Z'));
            // The log names the rule that matched.
            let _ = s.app.apply_external(Command::Reveal(s.proj.join(".env")));
            let last = log_lines(&s.log).pop().unwrap();
            assert!(last["reason"].as_str().unwrap().contains(".env"), "{last}");
        }

        #[test]
        fn nothing_from_ai_runs_unrecorded() {
            let mut s = setup();
            // The log's folder is a file: the log cannot be written.
            fs::write(s.log.parent().unwrap(), "").unwrap();
            let a = s.proj.join("a.txt");
            let err = s.app.apply_external(Command::Reveal(a)).unwrap_err();
            assert!(err.contains("cannot write the AI log"), "{err}");
            assert_ne!(selected_name(&s.app), "a.txt");
        }

        #[test]
        fn keys_are_not_checked() {
            let mut s = setup();
            let out = s.out.clone();
            let _ = s
                .app
                .apply_from(Origin::User, Command::ChangeDir(out.clone()));
            assert_eq!(s.app.current_pane().current_dir(), out);
            assert!(log_lines(&s.log).is_empty());
        }

        #[test]
        fn copying_a_denied_place_into_the_agents_folder_asks() {
            let mut s = setup();
            let out = s.out.clone();
            s.app.left.change_dir(out.clone()).unwrap();
            // `id.pem` (denied) from `out` to `proj` (allowed).
            while selected_name(&s.app) != "id.pem" {
                let _ = s.app.apply(Command::MoveDown(1));
            }
            let _ = s.app.apply(Command::CopyToOther);
            let Mode::ConfirmTransfer { reason, .. } = &s.app.mode else {
                panic!("no warning");
            };
            assert!(
                reason.contains("id.pem") && reason.contains("*.pem"),
                "{reason}"
            );
            let _ = s.app.apply(Command::Back);
            assert!(matches!(s.app.mode, Mode::Filer));
            assert_eq!(message(&s.app), "Copy cancelled");
            assert!(!s.proj.join("id.pem").exists());
            let _ = s.app.apply(Command::CopyToOther);
            let _ = s.app.apply(Command::ConfirmTransfer);
            assert!(s.proj.join("id.pem").exists());
            // `m` asks too.
            fs::remove_file(s.proj.join("id.pem")).unwrap();
            let _ = s.app.apply(Command::MoveToOther);
            assert!(matches!(s.app.mode, Mode::ConfirmTransfer { .. }));
            let _ = s.app.apply(Command::Back);
            assert!(out.join("id.pem").exists());
            // A file that is not denied is copied at once.
            while selected_name(&s.app) != "o.txt" {
                let _ = s.app.apply(Command::MoveDown(1));
            }
            let _ = s.app.apply(Command::CopyToOther);
            assert!(matches!(s.app.mode, Mode::Filer));
            assert!(s.proj.join("o.txt").exists());
        }

        #[test]
        fn the_reason_to_ask_keeps_the_denied_name_as_it_is() {
            let mut s = setup();
            let out = s.out.clone();
            let name = format!("{EVIL}.pem");
            fs::write(out.join(&name), "p").unwrap();
            s.app.left.change_dir(out.clone()).unwrap();
            while selected_name(&s.app) != name {
                let _ = s.app.apply(Command::MoveDown(1));
            }
            let _ = s.app.apply(Command::CopyToOther);
            let Mode::ConfirmTransfer { reason, .. } = &s.app.mode else {
                panic!("no warning");
            };
            // As it is; the dialog makes it harmless
            // (`ui::tests::the_transfer_reason_is_harmless`).
            assert!(reason.contains(&name), "{reason:?}");
            // The copy keeps the name as it is.
            let _ = s.app.apply(Command::ConfirmTransfer);
            assert!(s.proj.join(&name).is_file());
        }

        #[test]
        fn a_folder_holding_a_denied_place_asks_and_p_asks_too() {
            let mut s = setup();
            let out = s.out.clone();
            fs::create_dir_all(out.join("box/deep")).unwrap();
            fs::write(out.join("box/deep/.env"), "e").unwrap();
            s.app.left.change_dir(out.clone()).unwrap();
            let _ = s.app.apply(Command::GoTop);
            assert_eq!(selected_name(&s.app), "box");
            let _ = s.app.apply(Command::CopyToOther);
            assert!(matches!(s.app.mode, Mode::ConfirmTransfer { .. }));
            let _ = s.app.apply(Command::Back);
            // `y` then `p` in the agent's folder.
            let _ = s.app.apply(Command::Yank);
            s.app.switch_pane();
            let _ = s.app.apply(Command::Paste);
            assert!(matches!(s.app.mode, Mode::ConfirmTransfer { .. }));
            let _ = s.app.apply(Command::ConfirmTransfer);
            assert!(s.proj.join("box/deep/.env").exists());
        }

        #[test]
        fn copying_out_of_the_agents_folders_does_not_ask() {
            let mut s = setup();
            let out = s.out.clone();
            s.app.right.change_dir(out.clone()).unwrap();
            // `.env` from `proj` to `out` (not allowed to AI).
            while selected_name(&s.app) != ".env" {
                let _ = s.app.apply(Command::MoveDown(1));
            }
            let _ = s.app.apply(Command::CopyToOther);
            assert!(matches!(s.app.mode, Mode::Filer));
            assert!(out.join(".env").exists());
        }

        #[test]
        fn a_prompt_open_refuses_ai_requests_while_a_warning_is_shown() {
            let mut s = setup();
            let out = s.out.clone();
            s.app.left.change_dir(out).unwrap();
            while selected_name(&s.app) != "id.pem" {
                let _ = s.app.apply(Command::MoveDown(1));
            }
            let _ = s.app.apply(Command::CopyToOther);
            let a = s.proj.join("a.txt");
            assert_eq!(
                s.app.apply_external(Command::Reveal(a)),
                Err("Cannot reveal: finish the current prompt first".into())
            );
            assert!(matches!(s.app.mode, Mode::ConfirmTransfer { .. }));
        }
    }

    /// Files dropped on kura: from outside (pasted paths) and dragged from
    /// the other pane; see [`crate::drop`].
    mod drops {
        use super::*;

        /// The left pane lists `dst` (active), the right one `other`; the
        /// files dropped from outside are in a third folder.
        fn setup() -> (tempfile::TempDir, tempfile::TempDir, tempfile::TempDir, App) {
            let dst = tempfile::tempdir().unwrap();
            fs::write(dst.path().join("x"), "x").unwrap();
            let other = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            fs::write(outside.path().join("my file.txt"), "hello").unwrap();
            fs::create_dir(outside.path().join("写真")).unwrap();
            fs::write(outside.path().join("写真/a.jpg"), "jpg").unwrap();
            let mut app = app_in(dst.path());
            app.right.change_dir(other.path().to_path_buf()).unwrap();
            (dst, other, outside, app)
        }

        fn dropped(outside: &Path) -> Vec<PathBuf> {
            vec![outside.join("my file.txt"), outside.join("写真")]
        }

        #[test]
        fn a_drop_from_outside_opens_the_menu_for_the_active_pane() {
            let (_dst, _other, outside, mut app) = setup();
            app.switch_pane();
            let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
            let Mode::Drop { offer, selected } = &app.mode else {
                panic!("no drop menu");
            };
            assert_eq!(*selected, 0, "Copy is the default");
            assert_eq!(offer.from, DropFrom::Outside);
            assert_eq!(offer.to, PaneType::Right);
            assert_eq!(offer.paths, dropped(outside.path()));
            // Not while another mode is open, and not for nothing.
            app.mode = Mode::Filer;
            let _ = app.apply(Command::OfferDrop(vec![]));
            assert!(matches!(app.mode, Mode::Filer));
            app.mode = Mode::Sort { selected: 0 };
            let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
            assert!(matches!(app.mode, Mode::Sort { .. }));
        }

        #[test]
        fn copy_puts_the_dropped_files_in_the_folder_and_undo_takes_them_back() {
            let (dst, _other, outside, mut app) = setup();
            let _ = app.apply(Command::ToggleMark); // x: the marks stay
            let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
            let _ = app.apply(Command::Open); // Copy
            assert!(matches!(app.mode, Mode::Filer));
            assert!(message(&app).starts_with("Copied 2 item(s) to "));
            assert_eq!(
                fs::read_to_string(dst.path().join("my file.txt")).unwrap(),
                "hello"
            );
            assert!(dst.path().join("写真/a.jpg").is_file());
            assert!(outside.path().join("my file.txt").is_file());
            assert_eq!(app.left.marked.len(), 1);
            assert!(app.left.items.iter().any(|e| e.file_name() == "写真"));

            let _ = app.apply(Command::Undo);
            let _ = app.apply(Command::ConfirmUndo);
            assert!(!dst.path().join("my file.txt").exists());
            assert!(!dst.path().join("写真").exists());
            assert!(outside.path().join("my file.txt").is_file());
        }

        #[test]
        fn move_takes_the_dropped_files_and_undo_puts_them_back() {
            let (dst, _other, outside, mut app) = setup();
            let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
            let _ = app.apply(Command::DropChoose(DropChoice::Move));
            assert!(message(&app).starts_with("Moved 2 item(s) to "));
            assert!(dst.path().join("my file.txt").is_file());
            assert!(!outside.path().join("my file.txt").exists());
            assert!(!outside.path().join("写真").exists());

            let _ = app.apply(Command::Undo);
            let _ = app.apply(Command::ConfirmUndo);
            assert!(outside.path().join("my file.txt").is_file());
            assert!(outside.path().join("写真/a.jpg").is_file());
            assert!(!dst.path().join("my file.txt").exists());
        }

        #[test]
        fn the_menu_moves_and_cancels() {
            let (dst, _other, outside, mut app) = setup();
            let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
            let _ = app.apply(Command::MoveDown(1));
            assert!(matches!(app.mode, Mode::Drop { selected: 1, .. }));
            let _ = app.apply(Command::GoBottom);
            assert!(matches!(app.mode, Mode::Drop { selected: 3, .. }));
            let _ = app.apply(Command::MoveDown(5));
            assert!(matches!(app.mode, Mode::Drop { selected: 3, .. }));
            let _ = app.apply(Command::Open); // Cancel
            assert!(matches!(app.mode, Mode::Filer));
            assert_eq!(message(&app), "Drop cancelled");
            for cancel in [Command::Back, Command::DropChoose(DropChoice::Cancel)] {
                let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
                let _ = app.apply(cancel);
                assert!(matches!(app.mode, Mode::Filer));
                assert_eq!(message(&app), "Drop cancelled");
            }
            assert!(!dst.path().join("my file.txt").exists());
            // A click on a row chooses it.
            let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
            let _ = app.apply(Command::SelectRow(1));
            assert!(matches!(app.mode, Mode::Drop { selected: 1, .. }));
        }

        #[test]
        fn a_name_taken_asks_like_a_paste() {
            let (dst, _other, outside, mut app) = setup();
            fs::write(dst.path().join("my file.txt"), "old").unwrap();
            let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
            let _ = app.apply(Command::Open);
            assert!(matches!(app.mode, Mode::PasteConflict { .. }));
            let _ = app.apply(Command::ResolvePaste(ConflictChoice::Resolve(
                crate::paste::Resolution::Overwrite,
                false,
            )));
            assert_eq!(
                fs::read_to_string(dst.path().join("my file.txt")).unwrap(),
                "hello"
            );
        }

        #[test]
        fn dropping_into_the_same_folder_copies_but_does_not_move() {
            let (dst, _other, _outside, mut app) = setup();
            let x = dst.path().join("x");
            let _ = app.apply(Command::OfferDrop(vec![x.clone()]));
            let _ = app.apply(Command::DropChoose(DropChoice::Move));
            assert_eq!(message(&app), "Already in this folder: x");
            assert!(x.is_file());
            assert_eq!(fs::read_dir(dst.path()).unwrap().count(), 1);
            // A copy keeps both, like `p`.
            let _ = app.apply(Command::OfferDrop(vec![x.clone()]));
            let _ = app.apply(Command::DropChoose(DropChoice::Copy));
            assert!(dst.path().join("x (copy)").is_file());
        }

        #[test]
        fn a_folder_is_not_dropped_into_itself() {
            let (dst, _other, _outside, mut app) = setup();
            let sub = dst.path().join("sub");
            fs::create_dir(&sub).unwrap();
            app.left.change_dir(sub.clone()).unwrap();
            for choice in [DropChoice::Copy, DropChoice::Move] {
                let _ = app.apply(Command::OfferDrop(vec![sub.clone()]));
                let _ = app.apply(Command::DropChoose(choice));
                assert!(message(&app).contains("into itself"), "{}", message(&app));
            }
            assert_eq!(fs::read_dir(&sub).unwrap().count(), 0);
        }

        #[test]
        fn dragging_to_the_other_pane_copies_or_moves_the_marked_entries() {
            let (dst, other, _outside, mut app) = setup();
            fs::write(dst.path().join("y"), "y").unwrap();
            fs::write(dst.path().join("z"), "z").unwrap();
            app.left.refresh().unwrap();
            let _ = app.apply(Command::ToggleMark); // x
            let _ = app.apply(Command::MoveDown(1));
            let _ = app.apply(Command::ToggleMark); // y
            let _ = app.apply(Command::MoveDown(1)); // z under the cursor
            let _ = app.apply(Command::DragHover(Some(PaneType::Right)));
            assert_eq!(app.drag_hover, Some(PaneType::Right));
            let _ = app.apply(Command::DragToPane {
                from: PaneType::Left,
            });
            assert_eq!(app.drag_hover, None);
            let Mode::Drop { offer, .. } = &app.mode else {
                panic!("no drop menu");
            };
            assert_eq!(offer.from, DropFrom::Pane(PaneType::Left));
            assert_eq!(offer.to, PaneType::Right);
            assert_eq!(offer.paths, [dst.path().join("x"), dst.path().join("y")]);
            let _ = app.apply(Command::DropChoose(DropChoice::Move));
            assert!(other.path().join("x").is_file());
            assert!(other.path().join("y").is_file());
            assert!(!dst.path().join("x").exists());
            assert!(dst.path().join("z").exists());
            assert!(app.left.marked.is_empty());

            // Without marks: the entry under the cursor (pressed), copied.
            app.left.selected = 0; // z
            let _ = app.apply(Command::DragToPane {
                from: PaneType::Left,
            });
            let _ = app.apply(Command::Open);
            assert_eq!(fs::read_to_string(other.path().join("z")).unwrap(), "z");
            assert!(dst.path().join("z").exists());

            // From the right pane, while the left one was active.
            app.right.refresh().unwrap();
            app.right.selected = 0;
            let _ = app.apply(Command::DragToPane {
                from: PaneType::Right,
            });
            assert!(matches!(app.active, PaneType::Right));
            let Mode::Drop { offer, .. } = &app.mode else {
                panic!("no drop menu");
            };
            assert_eq!(offer.to, PaneType::Left);
        }

        /// The entries the pane `p` shows: its folder, the name under the
        /// cursor and the marked names (sorted).
        fn shown(p: &Pane) -> (PathBuf, String, Vec<String>) {
            let mut marked: Vec<String> = p
                .marked
                .iter()
                .map(|m| m.file_name().unwrap().to_string_lossy().into_owned())
                .collect();
            marked.sort();
            let cursor = p.items[p.selected]
                .file_name()
                .to_string_lossy()
                .into_owned();
            (p.location.path().to_path_buf(), cursor, marked)
        }

        #[test]
        fn reveal_opens_the_folder_of_a_dropped_file_without_taking_it_in() {
            let (dst, _other, outside, mut app) = setup();
            fs::write(outside.path().join("b.txt"), "b").unwrap();
            let file = outside.path().join("my file.txt");
            let _ = app.apply(Command::OfferDrop(vec![file.clone()]));
            let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
            assert!(matches!(app.mode, Mode::Filer));
            assert_eq!(
                shown(&app.left),
                (outside.path().to_path_buf(), "my file.txt".into(), vec![])
            );
            assert!(!dst.path().join("my file.txt").exists());
            assert!(file.is_file());
            // A folder is selected in its parent, as a file is.
            let _ = app.apply(Command::OfferDrop(vec![outside.path().join("写真")]));
            let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
            assert_eq!(
                shown(&app.left),
                (outside.path().to_path_buf(), "写真".into(), vec![])
            );
        }

        #[test]
        fn reveal_marks_the_dropped_entries_in_the_folder_and_counts_the_others() {
            let (dst, _other, outside, mut app) = setup();
            fs::write(outside.path().join("b.txt"), "b").unwrap();
            let elsewhere = dst.path().join("x");
            let mut paths = dropped(outside.path());
            paths.push(elsewhere);
            let _ = app.apply(Command::OfferDrop(paths));
            let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
            assert_eq!(
                shown(&app.left),
                (
                    outside.path().to_path_buf(),
                    "my file.txt".into(),
                    vec!["my file.txt".into(), "写真".into()]
                )
            );
            assert_eq!(
                message(&app),
                "1 dropped item(s) in other folders not shown"
            );
            // The marks are the dropped entries only, even in the folder
            // the pane showed already.
            app.left.marked.clear();
            app.left.selected = app
                .left
                .items
                .iter()
                .position(|e| e.file_name() == "b.txt")
                .unwrap();
            let _ = app.apply(Command::ToggleMark);
            assert_eq!(shown(&app.left).2, ["b.txt".to_string()]);
            let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
            let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
            assert_eq!(
                shown(&app.left).2,
                ["my file.txt".to_string(), "写真".to_string()]
            );
        }

        #[test]
        fn reveal_opens_the_folder_in_the_pane_chosen_in_the_menu() {
            let (dst, _other, outside, mut app) = setup();
            let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
            let _ = app.apply(Command::DropInto(PaneType::Right));
            let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
            assert_eq!(app.active, PaneType::Right);
            assert_eq!(app.right.location.path(), outside.path());
            assert_eq!(app.left.location.path(), dst.path());
        }

        #[test]
        fn reveal_on_an_ssh_host_switches_the_pane_to_the_local_files() {
            use crate::vfs::{mem::MemFs, Location};
            let (_dst, _other, outside, mut app) = setup();
            let fs = MemFs::with(&["/r"], &[("/r/a.txt", "hello")]);
            let remote = Location::Remote {
                host: "web".into(),
                path: "/r".into(),
            };
            app.open_remote("web", Arc::<MemFs>::clone(&fs), "/r".into());
            assert_eq!(app.left.location, remote);
            let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
            let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
            assert_eq!(
                app.left.location,
                Location::Local(outside.path().to_path_buf())
            );
            assert_eq!(app.left.items[app.left.selected].file_name(), "my file.txt");
            // Ctrl-o goes back to the host, on the open session.
            let _ = app.apply(Command::HistoryBack(1));
            assert_eq!(app.left.location, remote);
            assert_eq!(app.pending_connect, None);
            assert_eq!(app.left.items[0].file_name(), "a.txt");
        }

        #[test]
        fn reveal_of_a_hidden_first_entry_tells_both_and_selects_one_shown() {
            let (dst, _other, outside, mut app) = setup();
            fs::write(outside.path().join(".dot"), "d").unwrap();
            fs::write(outside.path().join("b.txt"), "b").unwrap();
            // Dot entries hidden (`.`).
            app.left.hiding = crate::app::Hiding::All;
            let paths = vec![
                outside.path().join(".dot"),
                outside.path().join("my file.txt"),
                dst.path().join("x"),
            ];
            let _ = app.apply(Command::OfferDrop(paths));
            let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
            assert_eq!(
                shown(&app.left),
                (
                    outside.path().to_path_buf(),
                    "my file.txt".into(),
                    vec!["my file.txt".into()]
                )
            );
            assert_eq!(
                message(&app),
                "Hidden by a filter: .dot; 1 dropped item(s) in other folders not shown"
            );
            // Alone, the filter is told of as by `reveal`.
            let _ = app.apply(Command::OfferDrop(vec![outside.path().join(".dot")]));
            let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
            assert_eq!(message(&app), "Hidden by a filter: .dot");
        }

        #[test]
        fn a_drag_between_the_panes_offers_no_reveal() {
            let (dst, other, _outside, mut app) = setup();
            let _ = app.apply(Command::DragToPane {
                from: PaneType::Left,
            });
            let Mode::Drop { offer, .. } = &app.mode else {
                panic!("no drop menu");
            };
            assert!(!offer.choices().contains(&DropChoice::Reveal));
            let _ = app.apply(Command::GoBottom);
            assert!(matches!(app.mode, Mode::Drop { selected: 2, .. }));
            let _ = app.apply(Command::Open); // Cancel
            assert_eq!(message(&app), "Drop cancelled");
            // Its key does nothing there: the menu stays.
            let _ = app.apply(Command::DragToPane {
                from: PaneType::Left,
            });
            let _ = app.apply(Command::DropChoose(DropChoice::Reveal));
            assert!(matches!(app.mode, Mode::Drop { .. }));
            assert_eq!(app.left.location.path(), dst.path());
            assert_eq!(app.right.location.path(), other.path());
            assert!(!other.path().join("x").exists());
        }

        #[test]
        fn the_menu_chooses_the_pane_the_dropped_files_go_into() {
            let (dst, other, outside, mut app) = setup();
            let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
            let _ = app.apply(Command::DropInto(PaneType::Right));
            assert!(matches!(
                &app.mode,
                Mode::Drop { offer, .. } if offer.to == PaneType::Right
            ));
            let _ = app.apply(Command::Open); // Copy
            assert!(other.path().join("my file.txt").is_file());
            assert!(other.path().join("写真/a.jpg").is_file());
            assert!(!dst.path().join("my file.txt").exists());
            assert!(matches!(app.active, PaneType::Left), "the focus stays");
            assert!(app.right.items.iter().any(|e| e.file_name() == "写真"));

            // And back: the right pane active, dropped into the left one.
            app.switch_pane();
            let _ = app.apply(Command::OfferDrop(vec![outside.path().join("my file.txt")]));
            let _ = app.apply(Command::DropInto(PaneType::Left));
            let _ = app.apply(Command::DropInto(PaneType::Left));
            let _ = app.apply(Command::DropChoose(DropChoice::Move));
            assert!(dst.path().join("my file.txt").is_file());
            assert!(!outside.path().join("my file.txt").exists());
        }

        #[test]
        fn the_pane_of_a_drag_and_one_hidden_by_the_preview_stay() {
            let (dst, _other, outside, mut app) = setup();
            // Dragged between the panes: the pane it was let go on.
            let _ = app.apply(Command::DragToPane {
                from: PaneType::Left,
            });
            let _ = app.apply(Command::DropInto(PaneType::Left));
            assert!(matches!(
                &app.mode,
                Mode::Drop { offer, .. } if offer.to == PaneType::Right
            ));
            let _ = app.apply(Command::Back);
            // The text preview covers the right pane.
            fs::write(dst.path().join("t.txt"), "t").unwrap();
            app.left.refresh().unwrap();
            let _ = app.apply(Command::ToggleTextPreview);
            assert!(app.text_preview.is_some());
            let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
            let _ = app.apply(Command::DropInto(PaneType::Right));
            assert!(matches!(
                &app.mode,
                Mode::Drop { offer, .. } if offer.to == PaneType::Left
            ));
            // Outside the menu it does nothing.
            let _ = app.apply(Command::Back);
            let _ = app.apply(Command::DropInto(PaneType::Right));
            assert!(matches!(app.mode, Mode::Filer));
        }

        #[test]
        fn a_drag_does_nothing_outside_the_file_list() {
            let (_dst, _other, _outside, mut app) = setup();
            app.mode = Mode::Sort { selected: 0 };
            let _ = app.apply(Command::DragHover(Some(PaneType::Right)));
            assert_eq!(app.drag_hover, None);
            let _ = app.apply(Command::DragToPane {
                from: PaneType::Left,
            });
            assert!(matches!(app.mode, Mode::Sort { .. }));
        }

        #[test]
        fn the_drop_menu_refuses_kura_msg_meanwhile() {
            let (_dst, other, outside, mut app) = setup();
            let _ = app.apply(Command::OfferDrop(dropped(outside.path())));
            assert!(app
                .apply_external(Command::ChangeDir(other.path().to_path_buf()))
                .is_err());
            assert!(matches!(app.mode, Mode::Drop { .. }));
        }
    }

    mod drops_elsewhere {
        use super::*;
        use crate::vfs::{mem::MemFs, Location};

        #[test]
        fn a_drop_on_a_host_pane_uploads() {
            let tmp = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            fs::write(outside.path().join("up.txt"), "up").unwrap();
            let memfs = MemFs::with(&["/r"], &[]);
            let mut app = app_in(tmp.path());
            let host = Location::Remote {
                host: "web".into(),
                path: "/r".into(),
            };
            app.left = Pane::with_fs(Arc::<MemFs>::clone(&memfs), host).unwrap();
            let _ = app.apply(Command::OfferDrop(vec![outside.path().join("up.txt")]));
            let _ = app.apply(Command::DropChoose(DropChoice::Copy));
            assert!(matches!(app.mode, Mode::Filer), "{}", message(&app));
            assert!(app.left.items.iter().any(|e| e.file_name() == "up.txt"));
            assert!(outside.path().join("up.txt").is_file());
        }

        #[test]
        fn choosing_a_host_pane_in_the_menu_uploads() {
            let tmp = tempfile::tempdir().unwrap();
            let outside = tempfile::tempdir().unwrap();
            fs::write(outside.path().join("up.txt"), "up").unwrap();
            let memfs = MemFs::with(&["/r"], &[]);
            let mut app = app_in(tmp.path());
            let host = Location::Remote {
                host: "web".into(),
                path: "/r".into(),
            };
            app.right = Pane::with_fs(Arc::<MemFs>::clone(&memfs), host).unwrap();
            let _ = app.apply(Command::OfferDrop(vec![outside.path().join("up.txt")]));
            let _ = app.apply(Command::DropInto(PaneType::Right));
            let _ = app.apply(Command::DropChoose(DropChoice::Copy));
            assert!(matches!(app.mode, Mode::Filer), "{}", message(&app));
            assert!(app.right.items.iter().any(|e| e.file_name() == "up.txt"));
            assert!(!tmp.path().join("up.txt").exists());
        }
    }
}
