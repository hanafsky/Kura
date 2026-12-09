use std::path::PathBuf;

use crate::delete_confirm::DeleteKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneType {
    Left,
    Right,
}

pub enum Mode {
    Filer,
    /// Visual multi-selection mode. The anchor is the path of the entry
    /// where the selection started, so it survives refreshes.
    Visual {
        anchor: PathBuf,
    },
    Viewer {
        /// Rendered text (title, lines); see [`crate::text_view`].
        doc: crate::text_view::TextDoc,
        offset: usize,
        /// Scrolled to the end (`G`, or `j` / a page down reaching it):
        /// the draw keeps the last row at the bottom when the size
        /// changes. Moving up clears it.
        at_end: bool,
        /// Showing `git diff` output (`D`): lines are coloured and
        /// `q` / `Esc` close the viewer instead of quitting.
        diff: bool,
    },
    ConfirmDelete {
        items: Vec<PathBuf>,
        kind: DeleteKind,
    },
    /// Search mode: prompt for a query and jump to matching entries
    Search {
        query: String,
    },
    /// Rename mode: inline editing of the selected filename
    Rename {
        original: String,
        buffer: String,
    },
    /// New folder (`F`): the name being typed, created in the active
    /// pane's directory.
    MakeDir {
        buffer: String,
    },
    /// A name pattern being typed (`+`, `-`, `|`), applied to the active
    /// pane with `Enter`; see [`crate::pattern`].
    Pattern {
        kind: PatternKind,
        buffer: String,
    },
    /// How to compare the folders of the two panes (`=`), listed in the
    /// active pane; see [`crate::compare`].
    Compare {
        selected: usize,
    },
    /// Sort mode: choose a sort order for the file list
    Sort {
        selected: usize,
    },
    /// Image/video preview shown in the pane opposite to the active one
    /// (content lives in `App::preview`).
    Preview,
    /// The red pen on the preview (`a`): what is drawn lives in
    /// `App::annotation`; see [`crate::annotate`].
    Annotate {
        step: AnnotateStep,
    },
    /// Paste collision dialog: an entry with the same name already exists
    /// in the destination (Overwrite / Skip / Keep both).
    PasteConflict {
        pending: crate::paste::PendingPaste,
    },
    /// Files dropped on a pane (from outside, or dragged from the other
    /// pane): copy or move them into its folder, or not; see
    /// [`crate::drop`].
    Drop {
        offer: crate::drop::DropOffer,
        selected: usize,
    },
    /// What to copy as text (`t`): the names, the relative paths or the
    /// full paths of the entries; see [`crate::copy_names`].
    CopyNames {
        offer: crate::copy_names::CopyOffer,
        selected: usize,
    },
    /// `c` / `m` / `p` would bring a place denied to AI into a folder AI
    /// may use ([`crate::guard`]): `y` goes on, any other key cancels.
    ConfirmTransfer {
        pending: crate::paste::PendingPaste,
        /// Which rule the entry falls under, for the dialog.
        reason: String,
    },
    /// Files the coding agent changed (`A`), listed in the active pane
    /// newest first; see [`crate::agent_changes`].
    Changes {
        items: Vec<PathBuf>,
        selected: usize,
    },
    /// What the user did to files (`Tab` in the agent changes list),
    /// newest first; see [`crate::human_log`].
    MyChanges {
        items: Vec<crate::human_log::Entry>,
        selected: usize,
    },
    /// Git worktrees of the active pane's repository (`W`), listed in the
    /// active pane; see [`crate::worktrees`].
    Worktrees {
        items: Vec<crate::worktrees::Worktree>,
        selected: usize,
    },
    /// ssh hosts of `~/.ssh/config` (`S`), listed in the active pane
    /// after a "Local" row (row 0); see [`crate::remote`].
    Hosts {
        items: Vec<String>,
        selected: usize,
    },
    /// A list of directories, in the active pane: the folder history
    /// (`H`), the bookmarks (`B`) or the folders zoxide knows (`z`); see
    /// [`crate::history`].
    Dirs {
        kind: crate::history::DirListKind,
        items: Vec<crate::history::DirRow>,
        selected: usize,
    },
    /// The external commands of the config file (`:`), listed in the
    /// active pane; see [`crate::external`].
    Commands {
        selected: usize,
    },
    /// The config file read again (`Ctrl-r`) changes `[ai]` or adds or
    /// changes external commands: `y` uses it, any other key keeps the
    /// current config. See [`crate::reload`].
    ConfirmReload {
        /// What was read, used as it is on `y` (not read a third time).
        config: Box<crate::config::Config>,
        /// The changes to show, one per line.
        changes: Vec<String>,
    },
    /// Quitting while external commands still run in the background, or
    /// copies run or wait ([`crate::task`]): `y` quits (the commands keep
    /// running, the copies are cancelled), any other key cancels.
    ConfirmQuit {
        /// External commands running in the background.
        running: usize,
        /// Copies and moves running or waiting ([`crate::task`]).
        tasks: usize,
        /// The mode to go back to.
        back: Box<Mode>,
    },
    /// Choose the agent pane to send `@path` references to (`Y` in herdr
    /// with several agents).
    SendTarget {
        targets: Vec<crate::ade::Agent>,
        selected: usize,
        /// The entries to send.
        paths: Vec<PathBuf>,
        /// The numbered notes of the red pen: the one path is a marked-up
        /// image, sent with a request to fix it ([`crate::annotate`]).
        request: Option<Vec<String>>,
        /// Where the dialog was opened (the file list or the agent
        /// changes list), restored when it closes.
        back: Box<Mode>,
    },
    /// A plan from an AI waiting for the user's approval, or running; the
    /// plan is [`crate::app::App::plan`]. See [`crate::plan`].
    Plan,
    /// An AI asks the user to fill in a file (`kura mcp` `ask_edit`): `y`
    /// opens the editor, any other key declines. The question is
    /// [`crate::app::App::ask`]; see [`crate::ask_edit`].
    AskEdit,
    /// `u`: undo the last operation? `y` undoes it, any other key keeps it.
    ConfirmUndo {
        /// What would be undone, as the question shown.
        question: String,
    },
    /// `E`: rename these entries of `dir`? `y` renames them, any other
    /// key cancels; see [`crate::bulk_rename`].
    ConfirmBulkRename {
        dir: PathBuf,
        fs: std::sync::Arc<dyn crate::vfs::Fs>,
        /// Old name → new name, in the order of the list.
        renames: Vec<crate::bulk_rename::Rename>,
    },
    /// The keys of the mode it was opened from (`?`), listed in the
    /// active pane; see [`crate::keymap::help_rows`].
    Help {
        /// The mode the keys are for.
        of: crate::keymap::KeyMode,
        rows: Vec<crate::keymap::HelpRow>,
        selected: usize,
        /// The mode to go back to.
        back: Box<Mode>,
    },
}

/// Where the red pen ([`Mode::Annotate`]) is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnnotateStep {
    /// Placing frames, drawing lines.
    Draw,
    /// Typing the note of the frame just put down.
    Note { buffer: String },
    /// `Esc` with marks drawn: `y` throws them away, other keys go back.
    Discard,
}

/// What a typed name pattern ([`Mode::Pattern`]) is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatternKind {
    /// Mark the matching entries (`+`).
    Mark,
    /// Unmark the matching entries (`-`).
    Unmark,
    /// List only the matching entries and the folders (`|`); empty lifts it.
    Mask,
}
