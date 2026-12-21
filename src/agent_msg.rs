//! The requests of `kura msg` ([`crate::ipc::Request`]) carried out by the
//! event loop. They all come from an AI ([`Origin::Agent`]): each is
//! checked by the AI guard ([`crate::guard`]) and logged.
//!
//! - `reveal` / `cd`: [`App::apply_external`].
//! - `do <action>`: only the actions of [`crate::keymap::AI_ACTIONS`].
//!   Every folder a pane would move to, every entry `c` copies (and what
//!   is inside it) and where it goes are checked first ([`App::touches`]).
//! - `run <name>`: only `[[commands]]` with `ai = true`; their paths are
//!   checked by [`App::run_external`].
//! - `state`: the panes as far as the guard lets an AI see them: a pane in
//!   a place it may not use shows nothing (`"hidden": true`), and entries
//!   it may not use are left out.
//! - `plan`: file operations for the user to approve ([`crate::plan`]);
//!   every step is checked and logged, and checked again when it runs.
//! - `show`, `annotations` and `ask-edit` of `kura mcp` ([`crate::mcp`]):
//!   `show` is checked like `reveal` (and the preview like `state`);
//!   `ask-edit` is [`crate::ask_edit`]. A kura in private mode refuses
//!   them.
//!
//! While a prompt or dialog holds the user's input, `do` and `run` are
//! refused, so that an AI never answers a question meant for the user.
//! The preview shows files on the screen, which an agent in the same
//! terminal can read (herdr's `pane.read`): the entry it would show is
//! checked too, and in the text viewer and the gallery an AI may only
//! close them.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::actions::target_paths;
use crate::app::{AgentCursor, App, Cursors, MessageLevel, Pane};
use crate::command::Command;
use crate::external::RunMode;
use crate::guard::{Origin, Refusal};
use crate::i18n::{tt, Text};
use crate::ipc::{Failure, Outcome, Request, Responder};
use crate::keymap::KeyMode;
use crate::mode::{Mode, PaneType};
use crate::vfs::Location;

/// What an action from an AI would touch, checked before it runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Touch {
    /// A folder a pane would list.
    Folder(Location),
    /// An entry `c` would copy, with everything inside it.
    Source(Location),
    /// Where `c` would put a copy (the folder and each new entry).
    Dest(Location),
    /// An entry the preview would show on the screen (which an agent in
    /// the same terminal can read).
    Shown(Location),
}

impl Touch {
    fn location(&self) -> &Location {
        match self {
            Touch::Folder(l) | Touch::Source(l) | Touch::Dest(l) | Touch::Shown(l) => l,
        }
    }
}

/// A request the red pen saved (`s`), kept for `kura mcp`
/// `get_annotations`.
#[derive(Clone, Debug, PartialEq)]
pub struct SentAnnotation {
    /// The marked-up image (always local).
    pub image: PathBuf,
    /// The file marked up (on `host`, if any).
    pub file: PathBuf,
    pub host: Option<String>,
    pub remote: bool,
    /// The page of a document, from 0.
    pub page: Option<usize>,
    /// The numbered notes.
    pub notes: Vec<String>,
    /// The file is denied to AI: never given.
    pub denied: bool,
    /// When it was saved (UTC).
    pub time: String,
}

/// How many saved requests are kept for `get_annotations`.
pub const KEEP_ANNOTATIONS: usize = 20;

fn private_failure() -> Failure {
    Failure::new(
        "kura is in private mode; it takes no requests from AI",
        "private",
    )
}

/// Name of `mode` in the answer to `state`: the name of its keys in the
/// config file ([`KeyMode::name`]), or of the prompt or dialog.
pub fn mode_name(mode: &Mode) -> &'static str {
    if let Some(m) = KeyMode::of(mode) {
        return m.name();
    }
    match mode {
        Mode::Search { .. } => "search",
        Mode::Rename { .. } => "rename",
        Mode::MakeDir { .. } => "make_dir",
        Mode::Pattern { .. } => "pattern",
        Mode::ConfirmDelete { .. } => "confirm_delete",
        Mode::PasteConflict { .. } => "paste_conflict",
        Mode::ConfirmTransfer { .. } => "confirm_transfer",
        Mode::Drop { .. } => "drop",
        Mode::CopyNames { .. } => "copy_names",
        Mode::ConfirmReload { .. } => "confirm_reload",
        Mode::ConfirmQuit { .. } => "confirm_quit",
        Mode::SendTarget { .. } => "send_target",
        Mode::Help { .. } => "help",
        Mode::Plan => "plan",
        Mode::Annotate { .. } => "annotate",
        Mode::ConfirmUndo { .. } => "confirm_undo",
        Mode::AskEdit => "ask_edit",
        Mode::ConfirmBulkRename { .. } => "confirm_bulk_rename",
        Mode::Dirs {
            kind: crate::history::DirListKind::Zoxide,
            ..
        } => "zoxide",
        Mode::Dirs {
            kind: crate::history::DirListKind::Find,
            ..
        } => "find",
        // Covered by `KeyMode::of`.
        Mode::Filer
        | Mode::Visual { .. }
        | Mode::Viewer { .. }
        | Mode::Preview
        | Mode::Changes { .. }
        | Mode::MyChanges { .. }
        | Mode::Worktrees { .. }
        | Mode::Hosts { .. }
        | Mode::Dirs { .. }
        | Mode::Sort { .. }
        | Mode::Compare { .. }
        | Mode::Commands { .. } => "filer",
    }
}

impl App {
    /// A request taken from the socket: answered now, or for a `plan`
    /// that waits, once the user has decided.
    pub fn handle_incoming(&mut self, request: Request, responder: Responder) {
        if let Request::AskEdit {
            path,
            message,
            timeout,
        } = request
        {
            let timeout = std::time::Duration::from_secs(timeout);
            let before = self.cursors();
            self.start_ask_edit(&path, &message, timeout, responder);
            // What is listed again after the edit is not the user's move.
            let _ = self.agent_acted("ask_edit", &before);
            return;
        }
        let waits = matches!(request, Request::Plan { wait: true, .. });
        let since = self.background.tasks.last_id();
        let outcome = self.handle_request(request);
        if waits && outcome.is_ok() {
            if let Some(review) = self.plan.as_mut() {
                review.reply = Some(responder);
                return;
            }
        }
        // A copy that started in the background: answered when it is
        // done, or after a while with its task ([`crate::task`]).
        let responder = match outcome {
            Ok(_) => match self.background.tasks.hold_reply(since, responder) {
                Some(responder) => responder,
                None => return,
            },
            Err(_) => responder,
        };
        responder.send(outcome);
    }

    /// Carry out a request of `kura msg` and say how it went. Like a key
    /// press, it replaces the status message (except `state`).
    pub fn handle_request(&mut self, request: Request) -> Outcome {
        let op = match &request {
            Request::Cd { .. } => "cd".to_string(),
            Request::Reveal { .. } => "reveal".to_string(),
            Request::Show { .. } => "show".to_string(),
            Request::Do { action, .. } => format!("do {action}"),
            Request::Run { name } => format!("run {name}"),
            Request::Plan { .. } => "plan".to_string(),
            // They move nothing.
            Request::State | Request::Info | Request::Annotations | Request::AskEdit { .. } => {
                return self.handle_acting(request);
            }
        };
        let before = self.cursors();
        self.guard.agent_op = Some(op.clone());
        let outcome = self.handle_acting(request);
        self.guard.agent_op = None;
        // Whatever it answered, and also if it failed: where it left the
        // cursor is checked, here and from now on.
        match (self.agent_acted(&op, &before), outcome) {
            (Some((text, reason)), Ok(_)) => Err(self.agent_failure(text, reason)),
            (Some((text, _)), failed) => {
                self.notify_error(text);
                failed
            }
            (None, outcome) => outcome,
        }
    }

    /// [`App::handle_request`], before where it left the cursors is
    /// looked at.
    fn handle_acting(&mut self, request: Request) -> Outcome {
        if let Request::State = request {
            return self.agent_state();
        }
        if let Request::Info = request {
            // Answered by the socket thread; nothing to say here.
            return Ok(Map::new());
        }
        self.message = None;
        self.guard.last_refusal = None;
        match request {
            Request::Annotations => return self.agent_annotations(),
            Request::Show {
                path,
                page,
                fullscreen,
            } => self.agent_show(&path, page, fullscreen)?,
            Request::AskEdit { .. } => {
                // Needs the way back: see `handle_incoming`.
                return Err(Failure::new("ask_edit must wait for its answer", "invalid"));
            }
            Request::Do { action, count } => self.agent_do(&action, count)?,
            Request::Run { name } => self.agent_run(&name)?,
            Request::Plan { plan, sender, .. } => {
                self.no_prompt("send a plan")?;
                if !self.leave_for_external("send a plan") {
                    let text = self.message.as_ref().map(|m| m.en.clone());
                    return Err(Failure::new(text.unwrap_or_default(), "prompt"));
                }
                return self.open_plan(plan, sender);
            }
            other => {
                let op = match other {
                    Request::Reveal { .. } => "reveal",
                    _ => "cd",
                };
                if let Some(cmd) = other.into_command() {
                    if self.apply_external(cmd).is_ok() {
                        self.check_shown(op)?;
                    }
                }
            }
        }
        self.message_outcome()
    }

    /// The answer the status message gives: an error fails, any other
    /// message is told.
    pub(crate) fn message_outcome(&self) -> Outcome {
        let mut data = Map::new();
        match &self.message {
            Some(m) if m.level == MessageLevel::Error => Err(Failure::new(
                m.en.clone(),
                self.guard.last_refusal.unwrap_or("error"),
            )),
            Some(m) => {
                data.insert("message".into(), Value::String(m.en.clone()));
                Ok(data)
            }
            None => Ok(data),
        }
    }

    /// Show `text` in the status line and give it back as a failure.
    /// The sender gets the English.
    fn agent_failure(&mut self, text: Text, reason: &'static str) -> Failure {
        let en = text.en.clone();
        self.notify_error(text);
        Failure::new(en, reason)
    }

    /// Whether a prompt or dialog holds the user's input.
    pub fn prompt_open(&self) -> bool {
        matches!(
            self.mode,
            Mode::Search { .. }
                | Mode::Rename { .. }
                | Mode::MakeDir { .. }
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
                | Mode::AskEdit
                | Mode::Dirs {
                    kind: crate::history::DirListKind::Find,
                    ..
                }
        )
    }

    /// Refuse `op` while a prompt or dialog is open.
    fn no_prompt(&mut self, op: &str) -> Result<(), Failure> {
        if self.prompt_open() {
            let text = tt!(
                "Cannot {op}: finish the current prompt first",
                "{op} はできない: 先に入力中のプロンプトを終える"
            );
            return Err(self.agent_failure(text, "prompt"));
        }
        Ok(())
    }

    /// Log a refusal of `op` that is not about a path and fail with it.
    fn refuse_agent(&mut self, op: &str, refusal: Refusal) -> Failure {
        let _ = self.guard.record(op, Path::new(""), &Err(refusal.clone()));
        let text = refusal.message(op);
        self.agent_failure(text, refusal.reason())
    }

    /// `kura msg do <action>`.
    fn agent_do(&mut self, action: &str, count: usize) -> Result<(), Failure> {
        let op = format!("do {action}");
        self.no_prompt(&op)?;
        let Some((_, cmd, _)) = crate::keymap::ai_action(action) else {
            return Err(self.refuse_agent(&op, Refusal::NotExposed));
        };
        // The text viewer and the gallery show a file the user opened;
        // an AI may only close them.
        if matches!(self.mode, Mode::Viewer { .. } | Mode::Preview) && action != "back" {
            let text = tt!(
                "Cannot {op} in the viewer or the preview: only back closes it",
                "ビューアやプレビューでは {op} はできない: back で閉じるだけ"
            );
            return Err(self.agent_failure(text, "viewer"));
        }
        // A folder is being read to go there ([`crate::dir_check`]): the
        // file list would act on the folder still shown, so (like the
        // user's keys) only going on in the history waits for nothing.
        let steps = matches!(action, "history_back" | "history_forward");
        if self.background.dir_open.active() && matches!(self.mode, Mode::Filer) && !steps {
            let text = tt!(
                "Cannot {op}: a folder is still being opened; try again later",
                "{op} はできない: フォルダを開いている途中。後でやり直す"
            );
            return Err(self.agent_failure(text, "busy"));
        }
        let cmd = cmd.clone().with_count(count);
        let touches = self.touches(&cmd);
        for touch in &touches {
            let result = self.check_touch(touch);
            let path = touch.location().path().to_path_buf();
            let logged = self.guard.record(&op, &path, &result);
            if let Err(refusal) = result {
                let text = refusal.message(&op);
                return Err(self.agent_failure(text, refusal.reason()));
            }
            self.logged_or_refuse(&op, logged)?;
        }
        if touches.is_empty() {
            let logged = self.guard.record(&op, Path::new(""), &Ok(()));
            self.logged_or_refuse(&op, logged)?;
        }
        match cmd {
            // The counts leave out what the AI may not see.
            Command::Compare(by)
                if matches!(self.mode, Mode::Filer) && self.text.preview.is_none() =>
            {
                self.compare_dirs(by, crate::guard::Origin::Agent);
            }
            cmd => {
                // A folder it goes to that is read in the background is
                // checked again when shown ([`crate::dir_check`]).
                let checked = touches
                    .iter()
                    .filter_map(|t| match t {
                        Touch::Folder(l) => Some(l.clone()),
                        _ => None,
                    })
                    .collect();
                self.background.dir_open.agent = Some(crate::dir_check::AgentGo {
                    op: op.clone(),
                    checked,
                });
                let _ = self.apply(cmd);
                self.background.dir_open.agent = None;
                // Read in the background: where the pane ends up (a
                // folder found gone is gone past, and checked again) is
                // not known yet.
                if steps && self.background.dir_open.active() && self.message.is_none() {
                    self.notify_info(crate::i18n::Tr::new(
                        "Moving in the background: state and the AI log tell where the pane went",
                        "裏で移動中: ペインの行き先は state と AI のログで分かる",
                    ));
                }
            }
        }
        self.check_shown(&op)
    }

    /// Whether an AI's `op` may go to the folder `location` that was not
    /// checked before it ran (`Ctrl-o` going past a folder found gone):
    /// checked by the AI guard and logged; refused, with the error shown.
    pub(crate) fn agent_may_go(&mut self, op: &str, location: &Location) -> bool {
        let result = self.check_touch(&Touch::Folder(location.clone()));
        let logged = self.guard.record(op, location.path(), &result);
        if let Err(refusal) = result {
            let text = refusal.message(op);
            let _ = self.agent_failure(text, refusal.reason());
            return false;
        }
        self.logged_or_refuse(op, logged).is_ok()
    }

    /// After an action from an AI: when the preview is on, the entry it
    /// would show next must be one an AI may use, or the preview is closed
    /// before it is drawn.
    pub(crate) fn check_shown(&mut self, op: &str) -> Result<(), Failure> {
        match self.close_refused_preview(op, false) {
            Some((text, reason)) => Err(self.agent_failure(text, reason)),
            None => Ok(()),
        }
    }

    /// Where the panes are now ([`App::agent_acted`], [`App::user_moved`]).
    pub(crate) fn cursors(&self) -> Cursors {
        [&self.left, &self.right].map(|p| (p.location.clone(), p.selected_path()))
    }

    /// The request `op` of an AI ran (or failed), the panes having been at
    /// `before`: from now on their cursors are where an AI's request left
    /// them ([`AgentCursor`]). A pane it moved is looked at now, also when
    /// the request failed after moving it; one it did not move is looked
    /// at once its cursor is on another entry (what the request started
    /// may list it again later: a copy, an external command, an edit).
    /// Returns what to say if the preview was closed.
    pub(crate) fn agent_acted(
        &mut self,
        op: &str,
        before: &Cursors,
    ) -> Option<(Text, &'static str)> {
        self.guard.agent_moved = true;
        for (pane, was) in [&mut self.left, &mut self.right].into_iter().zip(before) {
            let now = (&pane.location, pane.selected_path());
            if (now.0, &now.1) != (&was.0, &was.1) {
                pane.agent_cursor = Some(AgentCursor::fresh(op));
            } else if pane.agent_cursor.is_none() {
                pane.agent_cursor = Some(AgentCursor {
                    op: op.to_string(),
                    fresh: false,
                    seen: now.1,
                });
            }
        }
        self.check_agent_cursor(false)
    }

    /// Look at the entry under the cursor of the active pane if an AI's
    /// request left the cursor there ([`AgentCursor`]) and it is another
    /// entry than the one looked at last: with the preview on, it must be
    /// one an AI may use, or the preview is closed and the refusal logged.
    /// Returns what to say then. The reason of the refusal is not kept
    /// for a request answered next. `later`: the request was answered
    /// before (the listing was read again since), which the log and the
    /// status line say.
    fn check_agent_cursor(&mut self, later: bool) -> Option<(Text, &'static str)> {
        // The gallery shows the file it was opened for, not the cursor:
        // looked at when it closes.
        if matches!(self.mode, Mode::Preview) {
            return None;
        }
        let pane = self.current_pane_mut();
        let path = pane.selected_path();
        let mark = pane.agent_cursor.as_mut()?;
        if !mark.fresh && mark.seen == path {
            return None;
        }
        // With the preview off there is nothing to close: if the user
        // turns it on later, they chose to look.
        mark.fresh = false;
        mark.seen = path;
        let op = mark.op.clone();
        let before = self.guard.last_refusal;
        let refused = self.close_refused_preview(&op, later);
        self.guard.last_refusal = before;
        refused
    }

    /// Before every draw ([`App::sync_text_preview`]): the entry an AI's
    /// request, and the listing read again since, left under the cursor
    /// is not shown in the preview if an AI may not use it. The request
    /// was answered long ago, so the refusal shows in the status line and
    /// the AI log only.
    pub(crate) fn guard_agent_cursor(&mut self) {
        if let Some((text, _)) = self.check_agent_cursor(true) {
            self.notify_error(text);
        }
    }

    /// The user's key (or mouse) is about to be handled: where the panes
    /// are, if an AI's request left a cursor ([`App::user_moved`]).
    pub fn user_event_begins(&mut self) -> Option<Cursors> {
        self.guard.agent_moved = false;
        let marked = self.left.agent_cursor.is_some() || self.right.agent_cursor.is_some();
        marked.then(|| self.cursors())
    }

    /// The user's key was handled, the panes having been at `before`: a
    /// pane the user moved is where they put it, and what it shows is
    /// theirs to look at. Moved by the user means that its folder is
    /// another one, or that the cursor left an entry that is still
    /// listed. A cursor that slid because its entry is gone from the
    /// listing (removed meanwhile and found so by `R`, hidden by `M`) was
    /// not put there by the user: it is still looked at. Not if a
    /// request of an AI was carried on by that key (the edit an AI asked
    /// for).
    pub fn user_moved(&mut self, before: Option<Cursors>) {
        let Some(before) = before else {
            return;
        };
        if std::mem::take(&mut self.guard.agent_moved) {
            return;
        }
        for (pane, was) in [&mut self.left, &mut self.right].into_iter().zip(&before) {
            let left_entry = was.1.as_ref().is_some_and(|before| {
                pane.selected_path().as_ref() != Some(before)
                    && pane.items.iter().any(|e| e.path() == before)
            });
            if pane.location != was.0 || left_entry {
                pane.agent_cursor = None;
            }
        }
    }

    /// Close the preview if the entry it would show is not one an AI may
    /// use, logging it for `op`: what to say, and the reason. `later`:
    /// not while `op` ran but once the listing was read again after it;
    /// the log then says `preview after <op>`, so that the refusal is not
    /// read as one of the request itself.
    fn close_refused_preview(&mut self, op: &str, later: bool) -> Option<(Text, &'static str)> {
        if self.text.preview.is_none() || matches!(self.mode, Mode::Preview) {
            return None;
        }
        let pane = self.current_pane();
        let path = pane.selected_path()?;
        let place = pane.location.with_path(path.clone());
        let refusal = self.guard.policy.check(&place).err()?;
        self.toggle_text_preview();
        let text = if later {
            let logged = format!("preview after {op}");
            let _ = self.guard.record(&logged, &path, &Err(refusal.clone()));
            let Text { en, ja } = refusal.why();
            tt!(
                "AI guard closed the preview: the cursor moved after {op} ({en})",
                "AI ガードがプレビューを閉じた: {op} のあとでカーソルが動いた（{ja}）"
            )
        } else {
            let _ = self.guard.record(op, &path, &Err(refusal.clone()));
            let Text { en, ja } = refusal.message(op);
            tt!("{en}; the preview was closed", "{ja}。プレビューを閉じた")
        };
        Some((text, refusal.reason()))
    }

    /// Nothing from an AI runs unrecorded.
    fn logged_or_refuse(&mut self, op: &str, logged: Result<(), String>) -> Result<(), Failure> {
        logged.map_err(|e| {
            let text = tt!(
                "AI guard refused {op}: cannot write the AI log ({e})",
                "AI ガードが {op} を拒否: AI のログを書けない ({e})"
            );
            self.agent_failure(text, "log")
        })
    }

    /// What `cmd` would touch if it ran now: the folders a pane would move
    /// to, and for `c` the entries and where they go. Commands that do
    /// nothing in the current mode touch nothing.
    pub fn touches(&self, cmd: &Command) -> Vec<Touch> {
        if !matches!(self.mode, Mode::Filer) {
            return Vec::new();
        }
        let (current, other) = match self.active {
            PaneType::Left => (&self.left, &self.right),
            PaneType::Right => (&self.right, &self.left),
        };
        let parent = |pane: &Pane| -> Vec<Touch> {
            pane.current_dir()
                .parent()
                .map(|p| Touch::Folder(pane.location.with_path(p.to_path_buf())))
                .into_iter()
                .collect()
        };
        let preview = self.text.preview.is_some();
        match cmd {
            Command::MoveLeft if self.active == PaneType::Left => parent(current),
            Command::MoveRight if self.active == PaneType::Right => parent(current),
            // `<` / `>` do nothing while the preview hides the other pane.
            Command::SyncFromOther if !preview => vec![Touch::Folder(other.location.clone())],
            Command::SyncToOther if !preview => vec![Touch::Folder(current.location.clone())],
            Command::HistoryBack(n) | Command::HistoryForward(n) => {
                let back = matches!(cmd, Command::HistoryBack(_));
                let history = &current.history;
                // As `Ctrl-o` / `Ctrl-i` go ([`App::history_target`]).
                self.history_target(*n, back, std::time::Instant::now())
                    .and_then(|i| history.entries().get(i))
                    .map(|l| Touch::Folder(l.clone()))
                    .into_iter()
                    .collect()
            }
            // The entry the preview would show (afterwards it follows the
            // cursor: [`App::check_shown`]).
            Command::ToggleTextPreview if !preview => current
                .selected_path()
                .map(|p| Touch::Shown(current.location.with_path(p)))
                .into_iter()
                .collect(),
            // Both folders are read; their names show in the marks and
            // the counts. Refused (like `c`) while the preview is open.
            Command::Compare(_) if !preview => vec![
                Touch::Folder(current.location.clone()),
                Touch::Folder(other.location.clone()),
            ],
            Command::CopyToOther if !preview => {
                let sources = target_paths(self);
                if sources.is_empty() {
                    return Vec::new();
                }
                let mut touches: Vec<Touch> = sources
                    .iter()
                    .map(|p| Touch::Source(current.location.with_path(p.clone())))
                    .collect();
                touches.push(Touch::Dest(other.location.clone()));
                for p in &sources {
                    if let Some(name) = p.file_name() {
                        let to: PathBuf = other.current_dir().join(name);
                        touches.push(Touch::Dest(other.location.with_path(to)));
                    }
                }
                touches
            }
            _ => Vec::new(),
        }
    }

    /// Check one [`Touch`] with the AI guard. An entry to copy must not be
    /// or hold a denied place (a folder too large to look through counts
    /// as holding one).
    pub fn check_touch(&self, touch: &Touch) -> Result<(), Refusal> {
        self.guard.policy.check(touch.location())?;
        if let Touch::Source(Location::Local(p)) = touch {
            match self.guard.policy.denied_inside(p) {
                Ok(None) => {}
                Ok(Some(rule)) => return Err(Refusal::Denied(rule.clone())),
                Err(()) => return Err(Refusal::Unresolvable),
            }
        }
        Ok(())
    }

    /// `kura msg run <name>`: only a command with `ai = true`.
    fn agent_run(&mut self, name: &str) -> Result<(), Failure> {
        let op = format!("run {name}");
        self.no_prompt(&op)?;
        let found: Vec<usize> = self
            .externals
            .iter()
            .enumerate()
            .filter(|(_, e)| e.name == name)
            .map(|(i, _)| i)
            .collect();
        match found[..] {
            [] => {
                let text = tt!(
                    "No command named \"{name}\" in [[commands]]",
                    "[[commands]] に \"{name}\" という名前のコマンドはない"
                );
                Err(self.agent_failure(text, "unknown"))
            }
            // `kura config check` refuses `ai = true` without background.
            [i] if self.externals[i].ai && self.externals[i].mode == RunMode::Background => {
                self.run_external(Origin::Agent, i);
                Ok(())
            }
            [_] => Err(self.refuse_agent(&op, Refusal::NotExposed)),
            _ => {
                let text = tt!(
                    "Several commands are named \"{name}\"; rename them",
                    "\"{name}\" という名前のコマンドが複数ある。名前を変える"
                );
                Err(self.agent_failure(text, "ambiguous"))
            }
        }
    }

    /// `kura msg state`: the mode, the active pane and what each pane
    /// shows, as far as the AI guard allows. Logged.
    fn agent_state(&mut self) -> Outcome {
        let logged = self.guard.record("state", Path::new(""), &Ok(()));
        if let Err(e) = logged {
            let text = format!("AI guard refused state: cannot write the AI log ({e})");
            return Err(Failure::new(text, "log"));
        }
        let active = match self.active {
            PaneType::Left => "left",
            PaneType::Right => "right",
        };
        let visible = |place: &crate::vfs::Location| self.guard.policy.check(place).is_ok();
        let state = json!({
            "mode": mode_name(&self.mode),
            "active": active,
            "preview": self.text.preview.is_some(),
            // A folder being read to go there (`history_back`).
            "opening": self.background.dir_open.active(),
            "left": self.pane_state(&self.left),
            "right": self.pane_state(&self.right),
            "tasks": self.background.tasks.state(&visible),
            "finished_tasks": self.background.tasks.finished(),
        });
        let mut data = Map::new();
        data.insert("state".into(), state);
        Ok(data)
    }

    /// One pane for `state`: nothing but `"hidden": true` in a place an AI
    /// may not use; else its folder, the entry under the cursor and the
    /// marked entries, without those an AI may not use.
    fn pane_state(&self, pane: &Pane) -> Value {
        if self.guard.policy.check(&pane.location).is_err() {
            return json!({ "hidden": true });
        }
        let visible = |p: &Path| {
            self.guard
                .policy
                .check(&pane.location.with_path(p.to_path_buf()))
                .is_ok()
        };
        let name = |p: &Path| {
            p.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let cursor = pane
            .selected_path()
            .filter(|p| visible(p))
            .map(|p| name(&p));
        let marked: Vec<String> = pane
            .items
            .iter()
            .map(crate::vfs::Entry::path)
            .filter(|p| pane.marked.contains(*p) && visible(p))
            .map(name)
            .collect();
        json!({
            "hidden": false,
            "dir": pane.current_dir().to_string_lossy(),
            "host": pane.location.host(),
            // Inside an archive (#204): the archive file; `dir` goes on
            // through it and is not a folder on the disk.
            "archive": pane.location.archive().map(|outer| outer.path().to_string_lossy()),
            "cursor": cursor,
            "marked": marked,
        })
    }

    /// `kura mcp` `show`: reveal `path` and preview it — an image, a video
    /// or a document in the preview (`page`, from 1, of a document; over
    /// the whole screen with `fullscreen`), anything else in the pane
    /// preview. A folder is only revealed. Like `reveal`, refused for a
    /// place denied to AI (the screen can be read by an agent).
    fn agent_show(
        &mut self,
        path: &Path,
        page: Option<usize>,
        fullscreen: bool,
    ) -> Result<(), Failure> {
        const OP: &str = "show";
        if self.journal.is_private() {
            return Err(private_failure());
        }
        self.no_prompt(OP)?;
        if self
            .apply_external(Command::Reveal(path.to_path_buf()))
            .is_err()
        {
            let text = self.message.as_ref().map(|m| m.en.clone());
            return Err(Failure::new(
                text.unwrap_or_default(),
                self.guard.last_refusal.unwrap_or("error"),
            ));
        }
        let Some(shown) = self.selected_path() else {
            return Ok(());
        };
        let pane = self.current_pane();
        if pane.local_dir().is_none() || pane.fs.is_dir(&shown) {
            return Ok(());
        }
        if self.open_preview(&shown) {
            self.agent.wanted_page = page.filter(|&p| p > 1).map(|p| (shown, p - 1));
            // For this preview only: closing it gives the user's back.
            if fullscreen && !self.layout.preview_fullscreen {
                self.layout.fullscreen_after_preview = Some(false);
                self.layout.toggle_fullscreen();
            }
            return Ok(());
        }
        if self.text.preview.is_none() {
            self.toggle_text_preview();
        }
        self.check_shown(OP)
    }

    /// Turn the shown document to the page `show` asked for, once its
    /// pages are known. Returns whether it turned.
    pub fn turn_to_wanted_page(&mut self) -> bool {
        let Some((path, want)) = &self.agent.wanted_page else {
            return false;
        };
        if !matches!(self.mode, Mode::Preview) || self.preview.current() != Some(path.as_path()) {
            self.agent.wanted_page = None;
            return false;
        }
        let Some((page, total)) = self.preview.page() else {
            return false;
        };
        let want = (*want).min(total.saturating_sub(1));
        self.agent.wanted_page = None;
        if want == page {
            return false;
        }
        let forward = want > page;
        self.preview.set_guard(&self.journal.sensitive);
        self.preview
            .step_page(want.abs_diff(page), forward)
            .is_some_and(|n| n > 0)
    }

    /// `kura mcp` `get_annotations`: the red pen's requests saved since
    /// the last time, taken out. Those about a place denied to AI, or
    /// saved where AI may not look, are left out (only counted).
    fn agent_annotations(&mut self) -> Outcome {
        if self.journal.is_private() {
            return Err(private_failure());
        }
        let logged = self.guard.record("get_annotations", Path::new(""), &Ok(()));
        self.logged_or_refuse("get_annotations", logged)?;
        let sent = std::mem::take(&mut self.agent.annotations_sent);
        let mut given = Vec::new();
        let mut withheld = 0;
        for a in sent {
            // A file on an ssh host: only where `[ai] allow` lets AI go,
            // and not denied there.
            let file_ok = match (&a.host, a.remote) {
                (Some(host), true) => self
                    .guard
                    .policy
                    .check(&Location::Remote {
                        host: host.clone(),
                        path: a.file.clone(),
                    })
                    .is_ok(),
                (None, true) => false,
                (_, false) => self.guard.policy.check_local(&a.file).is_ok(),
            };
            if a.denied || !file_ok || self.guard.policy.check_local(&a.image).is_err() {
                withheld += 1;
                continue;
            }
            given.push(json!({
                "image": a.image.to_string_lossy(),
                "file": a.file.to_string_lossy(),
                "host": a.host,
                "page": a.page.map(|p| p + 1),
                "notes": a.notes,
                "time": a.time,
            }));
        }
        let mut data = Map::new();
        data.insert("annotations".into(), Value::Array(given));
        data.insert("withheld".into(), withheld.into());
        Ok(data)
    }

    /// Tell `kura mcp` whether private mode is on (it may change at any
    /// key; called once per turn of the event loop).
    pub fn publish_private(&self) {
        if let Some(info) = &self.agent.ipc_info {
            info.set_private(self.journal.is_private());
        }
    }

    /// Tell `kura msg list` the start folder when the AI guard allows it.
    pub fn publish_dir(&self) {
        if let Some(info) = &self.agent.ipc_info {
            let dir = self.guard.policy.check_local(&self.launch_dir).ok();
            info.set_dir(dir.map(|r| r.apparent));
        }
    }
}

impl crate::app::AgentLinks {
    /// Keep a request the red pen saved for `get_annotations` (the
    /// newest [`KEEP_ANNOTATIONS`]).
    pub fn keep_annotation(&mut self, sent: SentAnnotation) {
        self.annotations_sent.push(sent);
        let over = self.annotations_sent.len().saturating_sub(KEEP_ANNOTATIONS);
        self.annotations_sent.drain(..over);
    }

    /// The user pressed a key or used the mouse (`kura mcp` picks the
    /// kura last used).
    pub fn touched(&self) {
        if let Some(info) = &self.ipc_info {
            info.touched();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::external::{External, Template, Wait};
    use ratatui_image::picker::Picker;
    use std::fs;

    /// The start folder `proj` (with `a.txt`, `b.txt`, `.env`,
    /// `secrets/key`, `sub/` and `box/.env`), a folder `out` outside it,
    /// and an app with the left pane in `proj` and the right one in
    /// `proj/sub`, whose AI log is `log`.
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
        for d in [
            proj.join("secrets"),
            proj.join("sub"),
            proj.join("box"),
            out.clone(),
        ] {
            fs::create_dir_all(d).unwrap();
        }
        for f in ["a.txt", "b.txt", ".env", "secrets/key", "box/.env"] {
            fs::write(proj.join(f), f).unwrap();
        }
        fs::write(out.join("o.txt"), "o").unwrap();
        let mut app = App::with_panes(
            Picker::halfblocks(),
            proj.clone(),
            proj.join("sub"),
            proj.clone(),
        )
        .unwrap();
        let src = crate::guard::Sources {
            launch_dir: proj.clone(),
            deny: vec![".env".into(), "secrets".into()],
            ..Default::default()
        };
        app.guard.policy = crate::guard::Policy::build(&src).0;
        let log = root.join("state/ai-actions.log");
        app.guard.log = Some(log.clone());
        Setup {
            _tmp: tmp,
            proj,
            out,
            log,
            app,
        }
    }

    fn log_lines(log: &Path) -> Vec<Value> {
        fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    fn act(app: &mut App, action: &str) -> Outcome {
        app.handle_request(Request::Do {
            action: action.into(),
            count: 1,
        })
    }

    fn reason(outcome: Outcome) -> &'static str {
        outcome.unwrap_err().reason
    }

    /// Put the cursor of the active pane on `name`.
    fn select(app: &mut App, name: &str) {
        let pane = app.current_pane_mut();
        pane.selected = pane
            .items
            .iter()
            .position(|e| e.file_name() == name)
            .unwrap_or_else(|| panic!("{name}"));
    }

    fn show(app: &mut App, path: &Path, page: Option<usize>, fullscreen: bool) -> Outcome {
        app.handle_request(Request::Show {
            path: path.to_path_buf(),
            page,
            fullscreen,
        })
    }

    #[test]
    fn show_previews_an_image_on_its_page_and_over_the_screen() {
        let mut s = setup();
        // An image (a PDF needs a converter, which CI may not have); the
        // page waits for the pages to be known.
        let pdf = s.proj.join("sub/pic.png");
        fs::write(&pdf, "not really").unwrap();
        assert!(show(&mut s.app, &pdf, Some(3), true).is_ok());
        assert!(matches!(s.app.mode, Mode::Preview));
        assert_eq!(s.app.agent.wanted_page, Some((pdf.clone(), 2)));
        assert!(s.app.layout.preview_fullscreen);
        // Closed by the user: the full screen goes back to what it was.
        let _ = s.app.apply(Command::Back);
        assert!(matches!(s.app.mode, Mode::Filer));
        assert!(!s.app.layout.preview_fullscreen);
        // Shown again over the full screen, then without asking for it.
        assert!(show(&mut s.app, &pdf, None, true).is_ok());
        assert!(s.app.layout.preview_fullscreen);
        assert_eq!(s.app.agent.wanted_page, None);
        assert!(show(&mut s.app, &pdf, None, false).is_ok());
        assert!(!s.app.layout.preview_fullscreen);
        let _ = s.app.apply(Command::Back);
        // The user's own full screen is kept.
        s.app.layout.toggle_fullscreen();
        assert!(show(&mut s.app, &pdf, None, true).is_ok());
        let _ = s.app.apply(Command::Back);
        assert!(s.app.layout.preview_fullscreen);
        s.app.layout.toggle_fullscreen();
        assert!(show(&mut s.app, &pdf, None, false).is_ok());
        // Another file closes the preview and moves the cursor.
        assert!(show(&mut s.app, &s.proj.join("a.txt"), None, false).is_ok());
        assert!(matches!(s.app.mode, Mode::Filer));
        assert!(s.app.text.preview.is_some());
        assert!(!s.app.turn_to_wanted_page());
        // A folder is only revealed.
        s.app.toggle_text_preview();
        assert!(show(&mut s.app, &s.proj.join("sub"), None, false).is_ok());
        assert!(s.app.text.preview.is_none());
        // Logged as the AI's.
        let ops: Vec<String> = log_lines(&s.log)
            .iter()
            .map(|l| l["op"].as_str().unwrap_or_default().to_string())
            .collect();
        assert!(ops.iter().all(|o| o == "reveal"), "{ops:?}");
    }

    /// Poll until no folder is waited for (read in the background).
    fn until_shown(app: &mut App) {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.background.dir_open.active() && std::time::Instant::now() < until {
            app.poll_dirs();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!app.background.dir_open.active(), "the folder was not read");
    }

    #[test]
    fn going_back_past_a_folder_found_gone_checks_where_it_goes_instead() {
        // On the spot (as in the other tests), and read in the background.
        for threaded in [false, true] {
            let mut s = setup();
            let gone = s.proj.join("gone");
            fs::create_dir(&gone).unwrap();
            for d in [&s.out, &gone, &s.proj] {
                s.app.left.change_dir_local(d.clone()).unwrap();
            }
            fs::remove_dir(&gone).unwrap();
            s.app.background.dir_checks.threaded = threaded;
            s.app.background.dir_open.threaded = threaded;
            let outcome = act(&mut s.app, "history_back");
            if threaded {
                // Not known yet when it answers: it says so.
                let said = outcome.unwrap();
                let said = said["message"].as_str().unwrap_or_default();
                assert!(said.contains("in the background"), "{said}");
                until_shown(&mut s.app);
            } else {
                assert_eq!(reason(outcome), "outside");
            }
            // Not gone past `gone` to `out`, outside the start folder.
            assert_eq!(s.app.left.current_dir(), s.proj, "threaded: {threaded}");
            assert_eq!(s.app.left.history.index(), 3);
            let msg = s.app.message.as_ref().unwrap();
            assert_eq!(msg.level, MessageLevel::Error, "{}", msg.text);
            // The AI log names the folder refused.
            let out = s.out.to_string_lossy().to_string();
            assert!(
                log_lines(&s.log)
                    .iter()
                    .any(|l| l["result"] == "refused" && l["path"] == out.as_str()),
                "{:?}",
                log_lines(&s.log)
            );
        }
    }

    #[test]
    fn file_list_actions_wait_while_a_folder_is_read() {
        let mut s = setup();
        s.app.left.change_dir_local(s.proj.join("sub")).unwrap();
        s.app.left.change_dir_local(s.proj.clone()).unwrap();
        s.app.background.dir_checks.threaded = true;
        s.app.background.dir_open.threaded = true;
        s.app.background.dir_open.read = Some(std::sync::Arc::new(|p: &Path| {
            std::thread::sleep(std::time::Duration::from_millis(300));
            crate::vfs::Fs::read_dir(&crate::vfs::LocalFs, p)
        }));
        assert!(act(&mut s.app, "history_back").is_ok());
        assert!(s.app.background.dir_open.active());
        let state = s.app.handle_request(Request::State).unwrap();
        assert_eq!(state["state"]["opening"], true);
        // Not on the folder still shown.
        let before = s.app.left.selected;
        assert_eq!(reason(act(&mut s.app, "move_down")), "busy");
        assert_eq!(s.app.left.selected, before);
        assert_eq!(s.app.left.current_dir(), s.proj);
        until_shown(&mut s.app);
        assert_eq!(s.app.left.current_dir(), s.proj.join("sub"));
        assert!(act(&mut s.app, "move_down").is_ok());
        let state = s.app.handle_request(Request::State).unwrap();
        assert_eq!(state["state"]["opening"], false);
    }

    #[test]
    fn a_folder_read_later_is_checked_for_the_preview_when_shown() {
        let mut s = setup();
        // `box` holds only `.env`, which an AI may not see.
        let boxed = s.proj.join("box");
        s.app.left.change_dir_local(boxed.clone()).unwrap();
        s.app.left.change_dir_local(s.proj.clone()).unwrap();
        select(&mut s.app, "a.txt");
        s.app.toggle_text_preview();
        assert!(s.app.text.preview.is_some());
        s.app.background.dir_checks.threaded = true;
        s.app.background.dir_open.threaded = true;
        assert!(act(&mut s.app, "history_back").is_ok());
        until_shown(&mut s.app);
        assert_eq!(s.app.left.current_dir(), boxed);
        assert!(s.app.text.preview.is_none());
        let env = boxed.join(".env").to_string_lossy().to_string();
        assert!(log_lines(&s.log)
            .iter()
            .any(|l| l["result"] == "refused" && l["path"] == env.as_str()));
    }

    /// `mix` in the project: the folder `d` and `.env` (which an AI may
    /// not see), with a git (held until `go` is set, a few seconds at
    /// most) saying `.env` changed. The left pane reads git with it in
    /// the background; `M` is on, and the preview shows `a.txt`.
    fn filtered_later(s: &mut Setup) -> (PathBuf, std::sync::Arc<std::sync::atomic::AtomicBool>) {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;
        let mix = s.proj.join("mix");
        fs::create_dir_all(mix.join("d")).unwrap();
        fs::write(mix.join(".env"), "secret").unwrap();
        let go = Arc::new(AtomicBool::new(false));
        let gate = Arc::clone(&go);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        s.app.left.git_load = crate::git_load::GitLoad::with_live(Arc::new(AtomicUsize::new(0)));
        s.app.left.git_load.read = Some(Arc::new(move |_: &Path, _: &dyn Fn() -> bool| {
            while !gate.load(Ordering::SeqCst) && std::time::Instant::now() < until {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Some(crate::git::parse_status(
                b"# branch.head main\x001 .M N... 100644 100644 100644 a a .env\0",
                "",
            ))
        }));
        s.app.left.git = None;
        s.app.left.git_filter = true;
        select(&mut s.app, "a.txt");
        s.app.toggle_text_preview();
        assert!(s.app.text.preview.is_some());
        (mix, go)
    }

    /// Let the held git answer and take its status: the listing of `mix`
    /// is filtered to `.env`, where the cursor is then.
    fn git_comes(app: &mut App, go: &std::sync::atomic::AtomicBool) {
        go.store(true, std::sync::atomic::Ordering::SeqCst);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.left.git_loading() && std::time::Instant::now() < until {
            app.poll_git();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(!app.left.git_loading(), "the git status never came");
        let names: Vec<_> = app
            .left
            .items
            .iter()
            .map(crate::vfs::Entry::file_name)
            .collect();
        assert_eq!(names, [".env"]);
    }

    /// The refusals of the AI log about `path`.
    fn refusals_of(log: &Path, path: &Path) -> usize {
        let path = path.to_string_lossy().to_string();
        log_lines(log)
            .iter()
            .filter(|l| l["result"] == "refused" && l["path"] == path.as_str())
            .count()
    }

    /// What the event loop does before every draw: what the preview
    /// shows is decided ([`crate::ui::ui`]).
    fn drawn(app: &mut App) {
        app.sync_text_preview();
    }

    /// The user's key for `cmd`, as the event loop handles it
    /// ([`crate::input`]).
    fn user(app: &mut App, cmd: Command) {
        let before = app.user_event_begins();
        let _ = app.apply(cmd);
        app.user_moved(before);
    }

    /// The `op` of each refusal of the AI log.
    fn refused_ops(log: &Path) -> Vec<String> {
        log_lines(log)
            .iter()
            .filter(|l| l["result"] == "refused")
            .map(|l| l["op"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    /// All the refusals of the AI log.
    fn refusals(log: &Path) -> usize {
        log_lines(log)
            .iter()
            .filter(|l| l["result"] == "refused")
            .count()
    }

    #[test]
    fn a_listing_filtered_once_git_comes_is_checked_for_the_preview_again() {
        // Entered at once (`cd`), and read in the background
        // (`history_back`).
        for back in [false, true] {
            let mut s = setup();
            let (mix, go) = filtered_later(&mut s);
            if back {
                s.app.left.change_dir_local(mix.clone()).unwrap();
                s.app.left.change_dir_local(s.proj.clone()).unwrap();
                s.app.left.git_filter = true;
                select(&mut s.app, "a.txt");
                s.app.background.dir_checks.threaded = true;
                s.app.background.dir_open.threaded = true;
                assert!(act(&mut s.app, "history_back").is_ok());
                until_shown(&mut s.app);
            } else {
                let cd = Request::Cd { path: mix.clone() };
                assert!(s.app.handle_request(cd).is_ok());
            }
            // Listed in full, the cursor on `d`: the preview may show it.
            drawn(&mut s.app);
            assert_eq!(s.app.left.current_dir(), mix, "back: {back}");
            assert_eq!(s.app.left.items.len(), 2);
            assert!(s.app.text.preview.is_some());
            let env = mix.join(".env");
            assert_eq!(refusals(&s.log), 0);

            // Filtered once git answers: the cursor is on `.env`.
            s.app.message = None;
            git_comes(&mut s.app, &go);
            drawn(&mut s.app);
            assert!(s.app.text.preview.is_none(), "back: {back}");
            assert_eq!(refusals_of(&s.log, &env), 1);
            let msg = s.app.message.as_ref().unwrap();
            assert_eq!(msg.level, MessageLevel::Error, "{}", msg.text);
            // Told apart from a refusal of the request itself, on the
            // screen and in the log.
            let op = if back { "do history_back" } else { "cd" };
            let said = format!("closed the preview: the cursor moved after {op} ");
            assert!(msg.text.contains(&said), "{}", msg.text);
            let ops = refused_ops(&s.log);
            assert_eq!(ops, [format!("preview after {op}")]);
            // Not the reason of a request answered next.
            assert_eq!(s.app.guard.last_refusal, None);
            // Said once.
            drawn(&mut s.app);
            assert_eq!(refusals(&s.log), 1);
        }
    }

    #[test]
    fn a_listing_the_user_entered_is_not_checked_once_git_comes() {
        let mut s = setup();
        let (mix, go) = filtered_later(&mut s);
        // The user's own key: they may look at anything.
        user(&mut s.app, Command::ChangeDir(mix.clone()));
        assert_eq!(s.app.left.current_dir(), mix);
        git_comes(&mut s.app, &go);
        drawn(&mut s.app);
        assert!(s.app.text.preview.is_some());
        assert_eq!(refusals(&s.log), 0);

        // Nor after an AI went somewhere and the user went on from it.
        let mut s = setup();
        let (mix, go) = filtered_later(&mut s);
        let cd = Request::Cd {
            path: s.proj.join("sub"),
        };
        assert!(s.app.handle_request(cd).is_ok());
        assert!(s.app.left.agent_cursor.is_some());
        user(&mut s.app, Command::ChangeDir(mix.clone()));
        assert_eq!(s.app.left.agent_cursor, None);
        git_comes(&mut s.app, &go);
        drawn(&mut s.app);
        assert!(s.app.text.preview.is_some());
        assert_eq!(refusals(&s.log), 0);
    }

    #[test]
    fn a_listing_filtered_while_the_other_pane_is_shown_is_checked_when_gone_back_to() {
        let mut s = setup();
        let (mix, go) = filtered_later(&mut s);
        let cd = Request::Cd { path: mix.clone() };
        assert!(s.app.handle_request(cd).is_ok());
        // The user goes to the other pane and puts the cursor on a file
        // of their own choice: the preview shows that one.
        s.app.right.change_dir_local(s.proj.clone()).unwrap();
        user(&mut s.app, Command::MoveRight);
        assert_eq!(s.app.active, crate::mode::PaneType::Right);
        let before = s.app.user_event_begins();
        select(&mut s.app, ".env");
        s.app.user_moved(before);
        git_comes(&mut s.app, &go);
        drawn(&mut s.app);
        assert!(
            s.app.text.preview.is_some(),
            "closed for the pane not shown"
        );
        assert_eq!(refusals(&s.log), 0);
        // Back in the pane the AI moved: its cursor is on `.env` now.
        user(&mut s.app, Command::MoveLeft);
        assert_eq!(s.app.active, crate::mode::PaneType::Left);
        drawn(&mut s.app);
        assert!(s.app.text.preview.is_none());
        assert_eq!(refusals_of(&s.log, &mix.join(".env")), 1);
    }

    #[test]
    fn an_entry_the_user_chose_after_a_request_is_not_checked_by_later_reads() {
        let mut s = setup();
        let (mix, go) = filtered_later(&mut s);
        s.app.left.git_filter = false;
        let cd = Request::Cd { path: mix.clone() };
        assert!(s.app.handle_request(cd).is_ok());
        drawn(&mut s.app);
        // The user puts the cursor on `.env` themselves.
        user(&mut s.app, Command::MoveDown(1));
        assert_eq!(s.app.selected_path(), Some(mix.join(".env")));
        drawn(&mut s.app);
        // The git status comes, and comes again for each refresh.
        go.store(true, std::sync::atomic::Ordering::SeqCst);
        for _ in 0..3 {
            s.app.left.refresh().unwrap();
            let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while s.app.left.git_loading() && std::time::Instant::now() < until {
                s.app.poll_git();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(!s.app.left.git_loading());
            drawn(&mut s.app);
        }
        assert!(
            s.app.text.preview.is_some(),
            "closed on the user's own choice"
        );
        assert_eq!(refusals(&s.log), 0);
    }

    #[test]
    fn a_folder_shown_by_show_is_checked_once_git_comes() {
        let mut s = setup();
        let (mix, go) = filtered_later(&mut s);
        // A folder: `show` only puts the cursor on it.
        assert!(show(&mut s.app, &mix.join("d"), None, false).is_ok());
        drawn(&mut s.app);
        assert_eq!(s.app.selected_path(), Some(mix.join("d")));
        assert!(s.app.text.preview.is_some());
        git_comes(&mut s.app, &go);
        drawn(&mut s.app);
        assert!(s.app.text.preview.is_none());
        assert_eq!(refusals_of(&s.log, &mix.join(".env")), 1);
    }

    #[test]
    fn an_image_shown_by_show_is_checked_when_its_preview_closes() {
        let mut s = setup();
        let (mix, go) = filtered_later(&mut s);
        let pic = mix.join("pic.png");
        fs::write(&pic, "not really").unwrap();
        // An image: shown in the gallery, over the pane preview.
        assert!(show(&mut s.app, &pic, None, false).is_ok());
        assert!(matches!(s.app.mode, Mode::Preview));
        drawn(&mut s.app);
        git_comes(&mut s.app, &go);
        // The gallery still shows the image, not the cursor.
        drawn(&mut s.app);
        assert!(s.app.text.preview.is_some());
        assert_eq!(refusals(&s.log), 0);
        // Closed (no entry is moved to): the pane preview would show
        // `.env`, where the cursor went meanwhile.
        user(&mut s.app, Command::Back);
        assert!(matches!(s.app.mode, Mode::Filer));
        drawn(&mut s.app);
        assert!(s.app.text.preview.is_none());
        assert_eq!(refusals_of(&s.log, &mix.join(".env")), 1);
    }

    #[test]
    fn a_request_that_fails_after_moving_the_pane_is_checked() {
        // `reveal` and `show` of a file hidden by `[startup] hide`: the
        // pane goes to its folder, where the cursor is on `.env`.
        for shows in [false, true] {
            let mut s = setup();
            let nd = s.proj.join("nd");
            fs::create_dir(&nd).unwrap();
            for f in [".env", "z.log"] {
                fs::write(nd.join(f), f).unwrap();
            }
            let hide = crate::pattern::Pattern::parse("*.log").unwrap();
            s.app.left.set_hide(vec![hide]).unwrap();
            select(&mut s.app, "a.txt");
            s.app.toggle_text_preview();
            let log = nd.join("z.log");
            let outcome = if shows {
                show(&mut s.app, &log, None, false)
            } else {
                s.app.handle_request(Request::Reveal { path: log })
            };
            assert!(outcome.is_err(), "shows: {shows}");
            assert_eq!(s.app.left.current_dir(), nd);
            assert_eq!(s.app.selected_path(), Some(nd.join(".env")));
            // Closed before anything is drawn.
            assert!(s.app.text.preview.is_none(), "shows: {shows}");
            assert_eq!(refusals_of(&s.log, &nd.join(".env")), 1);
            // The request's own refusal: logged under its name.
            let op = if shows { "show" } else { "reveal" };
            assert_eq!(refused_ops(&s.log), [op]);
            drawn(&mut s.app);
            assert_eq!(refusals(&s.log), 1);
        }
    }

    #[test]
    fn a_listing_read_again_after_a_request_is_checked() {
        // A pane the request moved: `d`, under the cursor, goes away.
        let mut s = setup();
        let mix = s.proj.join("mix");
        fs::create_dir_all(mix.join("d")).unwrap();
        fs::write(mix.join(".env"), "secret").unwrap();
        select(&mut s.app, "a.txt");
        s.app.toggle_text_preview();
        let cd = Request::Cd { path: mix.clone() };
        assert!(s.app.handle_request(cd).is_ok());
        drawn(&mut s.app);
        assert!(s.app.text.preview.is_some());
        fs::remove_dir(mix.join("d")).unwrap();
        // The watcher, the end of a task, an external command.
        s.app.refresh_panes(true, true);
        drawn(&mut s.app);
        assert!(s.app.text.preview.is_none());
        assert_eq!(refusals_of(&s.log, &mix.join(".env")), 1);

        // A pane a request did not move (what it started lists it again
        // later): the files after `.env` go away, the cursor ends on it.
        for by_ai in [true, false] {
            let mut s = setup();
            select(&mut s.app, "b.txt");
            s.app.toggle_text_preview();
            if by_ai {
                assert!(act(&mut s.app, "toggle_columns").is_ok());
            }
            drawn(&mut s.app);
            for f in ["a.txt", "b.txt"] {
                fs::remove_file(s.proj.join(f)).unwrap();
            }
            s.app.refresh_panes(true, true);
            assert_eq!(s.app.selected_path(), Some(s.proj.join(".env")));
            drawn(&mut s.app);
            // With no request of an AI, it is the user's pane.
            assert_eq!(s.app.text.preview.is_none(), by_ai);
            assert_eq!(refusals(&s.log), usize::from(by_ai));
        }
    }

    /// `mix2` in the project with `.env` and `z.tmp`, the preview on, and
    /// an AI's `reveal` of `z.tmp` done: the cursor is on it.
    fn revealed(s: &mut Setup) -> PathBuf {
        let mix2 = s.proj.join("mix2");
        fs::create_dir(&mix2).unwrap();
        for f in [".env", "z.tmp"] {
            fs::write(mix2.join(f), f).unwrap();
        }
        select(&mut s.app, "a.txt");
        s.app.toggle_text_preview();
        let reveal = Request::Reveal {
            path: mix2.join("z.tmp"),
        };
        assert!(s.app.handle_request(reveal).is_ok());
        drawn(&mut s.app);
        assert_eq!(s.app.selected_path(), Some(mix2.join("z.tmp")));
        assert!(s.app.text.preview.is_some());
        mix2
    }

    #[test]
    fn a_cursor_that_slid_when_the_user_read_the_folder_again_is_still_checked() {
        // The entry under the cursor goes away, and the user's `R` finds
        // it so before the watcher does.
        let mut s = setup();
        let mix2 = revealed(&mut s);
        fs::remove_file(mix2.join("z.tmp")).unwrap();
        user(&mut s.app, Command::Refresh);
        assert_eq!(s.app.selected_path(), Some(mix2.join(".env")));
        drawn(&mut s.app);
        assert!(s.app.text.preview.is_none());
        assert_eq!(refusals_of(&s.log, &mix2.join(".env")), 1);

        // The same from the other pane (`R` reads both again), seen when
        // the user comes back.
        let mut s = setup();
        let mix2 = revealed(&mut s);
        user(&mut s.app, Command::MoveRight);
        fs::remove_file(mix2.join("z.tmp")).unwrap();
        user(&mut s.app, Command::Refresh);
        drawn(&mut s.app);
        assert!(s.app.text.preview.is_some());
        user(&mut s.app, Command::MoveLeft);
        assert_eq!(s.app.selected_path(), Some(mix2.join(".env")));
        drawn(&mut s.app);
        assert!(s.app.text.preview.is_none());
        assert_eq!(refusals_of(&s.log, &mix2.join(".env")), 1);
    }

    #[test]
    fn a_cursor_that_slid_when_the_user_filtered_the_listing_is_still_checked() {
        let mut s = setup();
        let (mix, go) = filtered_later(&mut s);
        s.app.left.git_filter = false;
        let cd = Request::Cd { path: mix.clone() };
        assert!(s.app.handle_request(cd).is_ok());
        go.store(true, std::sync::atomic::Ordering::SeqCst);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while s.app.left.git.is_none() && std::time::Instant::now() < until {
            s.app.poll_git();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        drawn(&mut s.app);
        assert_eq!(s.app.selected_path(), Some(mix.join("d")));
        assert!(s.app.text.preview.is_some());
        // `M`: `d` is hidden, the cursor slides to `.env`.
        user(&mut s.app, Command::ToggleGitFilter);
        assert_eq!(s.app.selected_path(), Some(mix.join(".env")));
        drawn(&mut s.app);
        assert!(s.app.text.preview.is_none());
        assert_eq!(refusals_of(&s.log, &mix.join(".env")), 1);
    }

    #[test]
    fn a_folder_the_user_goes_to_in_the_background_is_theirs() {
        let mut s = setup();
        // `box` holds only `.env`.
        let boxed = s.proj.join("box");
        s.app.left.change_dir_local(boxed.clone()).unwrap();
        s.app.left.change_dir_local(s.proj.clone()).unwrap();
        select(&mut s.app, "a.txt");
        s.app.toggle_text_preview();
        // An AI did something before.
        assert!(act(&mut s.app, "toggle_columns").is_ok());
        assert!(s.app.left.agent_cursor.is_some());
        // `Ctrl-o`, read in the background: shown after the key.
        s.app.background.dir_checks.threaded = true;
        s.app.background.dir_open.threaded = true;
        s.app.background.dir_open.read = Some(std::sync::Arc::new(|p: &Path| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            crate::vfs::Fs::read_dir(&crate::vfs::LocalFs, p)
        }));
        user(&mut s.app, Command::HistoryBack(1));
        assert!(s.app.background.dir_open.active());
        until_shown(&mut s.app);
        drawn(&mut s.app);
        assert_eq!(s.app.selected_path(), Some(boxed.join(".env")));
        assert!(s.app.text.preview.is_some(), "closed where the user went");
        assert_eq!(refusals(&s.log), 0);
        assert_eq!(s.app.left.agent_cursor, None);
    }

    #[test]
    fn a_preview_the_user_turns_on_later_is_theirs() {
        let mut s = setup();
        let (mix, go) = filtered_later(&mut s);
        // Off while the AI's request runs and the listing is filtered.
        user(&mut s.app, Command::ToggleTextPreview);
        assert!(s.app.text.preview.is_none());
        let cd = Request::Cd { path: mix.clone() };
        assert!(s.app.handle_request(cd).is_ok());
        git_comes(&mut s.app, &go);
        drawn(&mut s.app);
        assert_eq!(s.app.selected_path(), Some(mix.join(".env")));
        // `P`: the user chose to look.
        user(&mut s.app, Command::ToggleTextPreview);
        drawn(&mut s.app);
        assert!(s.app.text.preview.is_some());
        assert_eq!(refusals(&s.log), 0);
    }

    #[test]
    fn a_listing_filtered_by_a_status_read_once_more_is_checked_too() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        let mut s = setup();
        let (mix, _) = filtered_later(&mut s);
        fs::write(mix.join("d/f"), "").unwrap();
        // The first status says `d/f` and `.env` changed, the ones after
        // only `.env`; each waits for `let_go` to pass its number.
        let (calls, let_go) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (n, gate) = (Arc::clone(&calls), Arc::clone(&let_go));
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        s.app.left.git_load.read = Some(Arc::new(move |_: &Path, _: &dyn Fn() -> bool| {
            let call = n.fetch_add(1, Ordering::SeqCst) + 1;
            while gate.load(Ordering::SeqCst) < call && std::time::Instant::now() < until {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let d = if call == 1 {
                "1 .M N... 100644 100644 100644 a a d/f\0"
            } else {
                ""
            };
            let out = format!("# branch.head main\0{d}1 .M N... 100644 100644 100644 a a .env\0");
            Some(crate::git::parse_status(out.as_bytes(), ""))
        }));
        let cd = Request::Cd { path: mix.clone() };
        assert!(s.app.handle_request(cd).is_ok());
        // The folder changes while git runs: read once more after.
        s.app.left.refresh().unwrap();
        let poll_until = |app: &mut App, done: &dyn Fn(&App) -> bool| {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !done(app) && std::time::Instant::now() < until {
                app.poll_git();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(done(app), "never came");
        };
        let_go.store(1, Ordering::SeqCst);
        poll_until(&mut s.app, &|app| app.left.git.is_some());
        drawn(&mut s.app);
        // Filtered, the cursor still on `d`.
        assert_eq!(s.app.left.items.len(), 2);
        assert!(s.app.text.preview.is_some());
        assert!(s.app.left.git_loading());
        let_go.store(2, Ordering::SeqCst);
        poll_until(&mut s.app, &|app| app.left.items.len() == 1);
        drawn(&mut s.app);
        assert!(s.app.text.preview.is_none());
        assert_eq!(refusals_of(&s.log, &mix.join(".env")), 1);
    }

    #[test]
    fn show_refuses_denied_and_outside_places_and_works_from_a_host() {
        let mut s = setup();
        assert_eq!(
            reason(show(&mut s.app, &s.proj.join(".env"), None, false)),
            "denied"
        );
        assert_eq!(
            reason(show(&mut s.app, &s.out.join("o.txt"), None, false)),
            "outside"
        );
        assert!(matches!(s.app.mode, Mode::Filer));
        // The active pane on an ssh host: the local file is shown.
        let fs = crate::vfs::mem::MemFs::with(&["/r"], &[("/r/x", "x")]);
        s.app.left = Pane::with_fs(
            fs,
            Location::Remote {
                host: "web".into(),
                path: "/r".into(),
            },
        )
        .unwrap();
        assert!(show(&mut s.app, &s.proj.join("b.txt"), None, false).is_ok());
        assert_eq!(s.app.current_pane().local_dir(), Some(s.proj.as_path()));
        assert!(s.app.text.preview.is_some());
        // Refused while a prompt is open.
        s.app.mode = Mode::MakeDir {
            buffer: String::new(),
        };
        assert_eq!(
            reason(show(&mut s.app, &s.proj.join("a.txt"), None, false)),
            "prompt"
        );
    }

    #[test]
    fn exposed_actions_run_and_are_logged() {
        let mut s = setup();
        let before = s.app.current_pane().selected;
        assert_eq!(
            s.app.handle_request(Request::Do {
                action: "move_down".into(),
                count: 2
            }),
            Ok(Map::new())
        );
        assert_eq!(s.app.current_pane().selected, before + 2);
        assert_eq!(act(&mut s.app, "go_top"), Ok(Map::new()));
        assert_eq!(s.app.current_pane().selected, 0);
        let _ = act(&mut s.app, "toggle_mark");
        assert_eq!(s.app.current_pane().marked.len(), 1);
        let _ = act(&mut s.app, "move_right");
        assert!(s.app.active == PaneType::Right);
        let lines = log_lines(&s.log);
        assert_eq!(lines[0]["op"], "do move_down");
        assert_eq!(lines[0]["result"], "allowed");
        assert_eq!(lines.len(), 4);
    }

    #[test]
    fn actions_that_are_not_exposed_are_refused() {
        let mut s = setup();
        select(&mut s.app, "a.txt");
        for action in [
            "delete",
            "delete_permanent",
            "quit",
            "paste",
            "rename_start",
            "open",
        ] {
            assert_eq!(reason(act(&mut s.app, action)), "not_exposed", "{action}");
            assert!(matches!(s.app.mode, Mode::Filer), "{action}");
        }
        // Not an action at all, or a dialog answer.
        for action in ["confirm_delete", "nothing"] {
            assert_eq!(reason(act(&mut s.app, action)), "not_exposed");
        }
        assert!(s.proj.join("a.txt").exists());
        let err = act(&mut s.app, "delete").unwrap_err();
        assert!(
            err.error.starts_with("AI guard refused do delete:"),
            "{}",
            err.error
        );
        let last = log_lines(&s.log).pop().unwrap();
        assert_eq!(last["result"], "refused");
        assert_eq!(last["op"], "do delete");
    }

    #[test]
    fn a_prompt_or_dialog_is_left_to_the_user() {
        let mut s = setup();
        s.app.mode = Mode::Rename {
            original: "a.txt".into(),
            buffer: "b".into(),
        };
        assert_eq!(reason(act(&mut s.app, "move_down")), "prompt");
        assert_eq!(reason(act(&mut s.app, "back")), "prompt");
        assert!(matches!(s.app.mode, Mode::Rename { .. }));
        let run = s.app.handle_request(Request::Run { name: "x".into() });
        assert_eq!(reason(run), "prompt");
    }

    #[test]
    fn moving_out_of_the_allowed_folders_is_refused() {
        let mut s = setup();
        // `h` in the left pane: the parent of the start folder.
        assert_eq!(reason(act(&mut s.app, "move_left")), "outside");
        assert_eq!(s.app.left.current_dir(), s.proj);
        // `<` from a pane the user moved outside.
        s.app.right.change_dir_local(s.out.clone()).unwrap();
        assert_eq!(reason(act(&mut s.app, "sync_from_other")), "outside");
        assert_eq!(s.app.left.current_dir(), s.proj);
        // `>` into it is fine (the start folder).
        assert_eq!(act(&mut s.app, "sync_to_other"), Ok(Map::new()));
        assert_eq!(s.app.right.current_dir(), s.proj);
        // Back in the history to a place the user went.
        s.app.left.change_dir_local(s.out.clone()).unwrap();
        s.app.left.change_dir_local(s.proj.clone()).unwrap();
        assert_eq!(reason(act(&mut s.app, "history_back")), "outside");
        assert_eq!(s.app.left.current_dir(), s.proj);
        // ... and to a denied one.
        s.app.left.change_dir_local(s.proj.join("secrets")).unwrap();
        s.app.left.change_dir_local(s.proj.clone()).unwrap();
        assert_eq!(reason(act(&mut s.app, "history_back")), "denied");
        let refused = log_lines(&s.log)
            .into_iter()
            .filter(|l| l["result"] == "refused")
            .count();
        assert_eq!(refused, 4);
    }

    #[test]
    fn copies_have_every_source_and_the_destination_checked() {
        let mut s = setup();
        select(&mut s.app, "a.txt");
        let data = act(&mut s.app, "copy_to_other").unwrap();
        // The status line comes back with it.
        let message = data["message"].as_str().unwrap();
        assert!(message.starts_with("Copied 1 item(s)"), "{message}");
        assert!(s.proj.join("sub/a.txt").exists());
        // A denied file, or a folder that holds one, is not copied (and no
        // dialog asks the user instead).
        select(&mut s.app, ".env");
        assert_eq!(reason(act(&mut s.app, "copy_to_other")), "denied");
        select(&mut s.app, "box");
        assert_eq!(reason(act(&mut s.app, "copy_to_other")), "denied");
        assert!(matches!(s.app.mode, Mode::Filer));
        assert!(!s.proj.join("sub/box").exists());
        // Marked with an allowed one: all or nothing.
        select(&mut s.app, "b.txt");
        let _ = s.app.apply(Command::ToggleMark);
        select(&mut s.app, ".env");
        let _ = s.app.apply(Command::ToggleMark);
        assert_eq!(reason(act(&mut s.app, "copy_to_other")), "denied");
        assert!(!s.proj.join("sub/b.txt").exists());
        // Into a folder outside.
        s.app.left.marked.clear();
        s.app.right.change_dir_local(s.out.clone()).unwrap();
        select(&mut s.app, "b.txt");
        assert_eq!(reason(act(&mut s.app, "copy_to_other")), "outside");
        assert!(!s.out.join("b.txt").exists());
    }

    #[test]
    fn comparing_needs_both_folders_allowed() {
        let mut s = setup();
        let data = act(&mut s.app, "compare_names").unwrap();
        let message = data["message"].as_str().unwrap();
        assert!(message.starts_with("Left only "), "{message}");
        // The other pane in a denied folder, or outside.
        s.app.left.marked.clear();
        s.app
            .right
            .change_dir_local(s.proj.join("secrets"))
            .unwrap();
        assert_eq!(reason(act(&mut s.app, "compare_sizes")), "denied");
        assert!(s.app.left.marked.is_empty() && s.app.right.marked.is_empty());
        s.app.right.change_dir_local(s.out.clone()).unwrap();
        assert_eq!(reason(act(&mut s.app, "compare_times")), "outside");
        assert!(s.app.left.marked.is_empty() && s.app.right.marked.is_empty());
        // Contents and the menu are not for an AI.
        assert!(act(&mut s.app, "compare_contents").is_err());
        assert!(act(&mut s.app, "compare_dirs").is_err());
    }

    #[test]
    fn counts_for_an_ai_leave_out_what_it_may_not_see() {
        let mut s = setup();
        // `proj` against an empty folder in it: `.env` and `secrets` are
        // denied; `a.txt`, `b.txt`, `box`, `sub` and the new folder are not.
        fs::create_dir(s.proj.join("empty")).unwrap();
        s.app.refresh_all();
        s.app.right.change_dir_local(s.proj.join("empty")).unwrap();
        let data = act(&mut s.app, "compare_names").unwrap();
        assert_eq!(data["message"], "Left only 5, right only 0");
        assert_eq!(
            s.app.message.as_ref().unwrap().en,
            "Left only 5, right only 0"
        );
        // The marks on the user's screen include the denied entries.
        assert!(s.app.left.marked.contains(&s.proj.join(".env")));
        assert!(s.app.left.marked.contains(&s.proj.join("secrets")));
        assert_eq!(s.app.left.marked.len(), 7);
        // The user's own `=` counts everything.
        let _ = s
            .app
            .apply(Command::Compare(crate::compare::CompareBy::Name));
        assert_eq!(
            s.app.message.as_ref().unwrap().en,
            "Left only 7, right only 0"
        );
    }

    /// Inside an archive (#204), `dir` goes on through it: `archive` says
    /// which file it is.
    #[test]
    fn state_says_the_archive_a_pane_is_in() {
        let mut s = setup();
        let zip = crate::archive::fixtures::zip_bytes(&[(b"d/f", 0, b"")]);
        std::fs::write(s.proj.join("a.zip"), zip).unwrap();
        s.app.left.refresh().unwrap();
        select(&mut s.app, "a.zip");
        let _ = s.app.apply(Command::Open);
        let data = s.app.handle_request(Request::State).unwrap();
        let left = &data["state"]["left"];
        let zip = s.proj.join("a.zip");
        assert_eq!(left["archive"], zip.to_string_lossy().as_ref());
        assert_eq!(left["dir"], zip.to_string_lossy().as_ref());
        assert_eq!(left["cursor"], "d");
    }

    #[test]
    fn state_hides_what_ai_may_not_see() {
        let mut s = setup();
        select(&mut s.app, ".env");
        let _ = s.app.apply(Command::ToggleMark);
        select(&mut s.app, "a.txt");
        let _ = s.app.apply(Command::ToggleMark);
        s.app.right.change_dir_local(s.out.clone()).unwrap();
        let data = s.app.handle_request(Request::State).unwrap();
        let state = &data["state"];
        assert_eq!(state["mode"], "filer");
        assert_eq!(state["active"], "left");
        assert_eq!(state["left"]["hidden"], false);
        assert_eq!(state["left"]["dir"], s.proj.to_string_lossy().as_ref());
        assert_eq!(state["left"]["cursor"], "a.txt");
        assert_eq!(state["left"]["marked"], json!(["a.txt"]));
        assert_eq!(state["left"]["archive"], Value::Null);
        assert_eq!(state["right"], json!({ "hidden": true }));
        let text = data.get("state").unwrap().to_string();
        assert!(!text.contains("out") && !text.contains(".env"), "{text}");
        // A denied entry under the cursor is not named.
        select(&mut s.app, ".env");
        let data = s.app.handle_request(Request::State).unwrap();
        assert_eq!(data["state"]["left"]["cursor"], Value::Null);
        assert_eq!(log_lines(&s.log)[0]["op"], "state");
        // Rules that cannot be read hide everything.
        s.app.guard.policy = crate::guard::Policy::build(&crate::guard::Sources {
            launch_dir: s.proj.clone(),
            config_unsure: Some("x".into()),
            ..Default::default()
        })
        .0;
        let data = s.app.handle_request(Request::State).unwrap();
        assert_eq!(data["state"]["left"], json!({ "hidden": true }));
    }

    #[test]
    fn reveal_and_cd_say_why_they_were_refused() {
        let mut s = setup();
        let cd = |p: PathBuf| Request::Cd { path: p };
        assert_eq!(reason(s.app.handle_request(cd(s.out.clone()))), "outside");
        let secrets = s.proj.join("secrets");
        assert_eq!(reason(s.app.handle_request(cd(secrets))), "denied");
        assert_eq!(s.app.handle_request(cd(s.proj.join("sub"))), Ok(Map::new()));
        assert_eq!(s.app.left.current_dir(), s.proj.join("sub"));
        // A refusal that is not the guard's.
        s.app.mode = Mode::Search {
            query: String::new(),
        };
        assert_eq!(reason(s.app.handle_request(cd(s.proj.clone()))), "error");
    }

    fn command(name: &str, run: &str, ai: bool) -> External {
        let words = crate::external::split_words(run).unwrap();
        External {
            name: name.into(),
            run: Template::parse(&words).unwrap(),
            run_text: run.into(),
            key: None,
            mode: RunMode::Background,
            wait: Wait::Never,
            remote: crate::external::Remote::Refuse,
            ai,
        }
    }

    #[test]
    fn only_commands_with_ai_true_run() {
        let mut s = setup();
        select(&mut s.app, "a.txt");
        s.app.externals = vec![
            command("Mine", "echo {file}", false),
            command("Shared", "echo {file}", true),
            command("Twice", "true", true),
            command("Twice", "false", true),
        ];
        let run =
            |app: &mut App, name: &str| app.handle_request(Request::Run { name: name.into() });
        assert_eq!(reason(run(&mut s.app, "Mine")), "not_exposed");
        assert!(s.app.pending.run.is_none());
        assert_eq!(reason(run(&mut s.app, "Nope")), "unknown");
        assert_eq!(reason(run(&mut s.app, "Twice")), "ambiguous");
        let data = run(&mut s.app, "Shared").unwrap();
        assert_eq!(data["message"], "Shared: running");
        assert_eq!(s.app.background.external_jobs.running, 1);
        // Its paths are checked like any other.
        select(&mut s.app, ".env");
        assert_eq!(reason(run(&mut s.app, "Shared")), "denied");
        assert_eq!(s.app.background.external_jobs.running, 1);
        // A terminal command (which `kura config check` refuses with ai =
        // true) would take over the screen: not run.
        let mut terminal = command("Screen", "true", true);
        terminal.mode = RunMode::Terminal;
        s.app.externals.push(terminal);
        assert_eq!(reason(run(&mut s.app, "Screen")), "not_exposed");
        assert!(s.app.pending.run.is_none());
    }

    #[test]
    fn the_preview_never_shows_what_ai_may_not_use() {
        let mut s = setup();
        select(&mut s.app, ".env");
        assert_eq!(reason(act(&mut s.app, "toggle_text_preview")), "denied");
        assert!(s.app.text.preview.is_none());
        select(&mut s.app, "a.txt");
        assert_eq!(act(&mut s.app, "toggle_text_preview"), Ok(Map::new()));
        assert!(s.app.text.preview.is_some());
        // Moving onto a denied entry closes the preview before it is drawn.
        let err = act(&mut s.app, "move_up").unwrap_err();
        assert_eq!(err.reason, "denied");
        assert!(
            err.error.ends_with("the preview was closed"),
            "{}",
            err.error
        );
        assert!(s.app.text.preview.is_none());
        // `cd` lands the cursor on the first entry, which the preview
        // would show.
        s.app.left.change_dir_local(s.proj.join("sub")).unwrap();
        s.app.toggle_text_preview();
        let cd = Request::Cd {
            path: s.proj.join("box"),
        };
        assert_eq!(reason(s.app.handle_request(cd)), "denied");
        assert!(s.app.text.preview.is_none());
        // In the gallery and the text viewer an AI may only close them.
        s.app.mode = Mode::Preview;
        assert_eq!(reason(act(&mut s.app, "move_down")), "viewer");
        assert_eq!(reason(act(&mut s.app, "go_bottom")), "viewer");
        assert!(act(&mut s.app, "back").is_ok());
    }

    #[test]
    fn mode_names() {
        assert_eq!(mode_name(&Mode::Filer), "filer");
        assert_eq!(mode_name(&Mode::Preview), "preview");
        assert_eq!(mode_name(&Mode::Sort { selected: 0 }), "sort");
        assert_eq!(
            mode_name(&Mode::Search {
                query: String::new()
            }),
            "search"
        );
    }

    /// On a Japanese screen the answers to an AI stay English: every
    /// `message` and `error` a request gives back is ASCII here (the
    /// test's paths are).
    #[test]
    fn answers_stay_english_on_a_japanese_screen() {
        let _ja = crate::i18n::use_lang(crate::i18n::Lang::Ja);
        let mut s = setup();
        s.app.externals = vec![
            command("Other", "cat {other_file}", true),
            command("File", "cat {file}", true),
        ];
        let mut answers = Vec::new();
        let mut keep = |o: Outcome| match o {
            Ok(data) => answers.extend(data.get("message").map(std::string::ToString::to_string)),
            Err(f) => answers.push(f.error.clone()),
        };
        for _ in 0..2 {
            for action in crate::keymap::AI_ACTIONS {
                keep(act(&mut s.app, action));
            }
        }
        // Copying onto what is there, and from an emptied folder.
        let _ = s.app.apply(Command::Back);
        select(&mut s.app, "a.txt");
        fs::write(s.proj.join("sub/a.txt"), "x").unwrap();
        keep(act(&mut s.app, "copy_to_other"));
        let _ = s.app.apply(Command::Back);
        for path in [s.proj.join("gone"), s.proj.join("sub/gone"), s.out.clone()] {
            keep(s.app.handle_request(Request::Cd { path: path.clone() }));
            keep(s.app.handle_request(Request::Reveal { path }));
        }
        // Hidden by a filter.
        let _ = s.app.apply(Command::ToggleHidden);
        let _ = s.app.apply(Command::ToggleHidden);
        keep(s.app.handle_request(Request::Reveal {
            path: s.proj.join("box/.env"),
        }));
        keep(s.app.handle_request(Request::Reveal {
            path: s.proj.join(".hidden"),
        }));
        fs::write(s.proj.join(".hidden"), "").unwrap();
        keep(s.app.handle_request(Request::Reveal {
            path: s.proj.join(".hidden"),
        }));
        // Commands that cannot run here.
        for name in ["Other", "File", "None"] {
            keep(s.app.handle_request(Request::Run { name: name.into() }));
        }
        s.app.current_pane_mut().items.clear();
        keep(s.app.handle_request(Request::Run {
            name: "File".into(),
        }));
        assert!(answers.len() > 20, "{answers:?}");
        // ... while the screen says it in Japanese.
        let answer = act(&mut s.app, "refresh").unwrap();
        assert_eq!(answer["message"], "Refreshed");
        let shown = s.app.message.as_ref().map(|m| m.text.as_str());
        assert_eq!(shown, Some("読み直した"));
        let japanese: Vec<&String> = answers.iter().filter(|a| !a.is_ascii()).collect();
        assert_eq!(japanese, Vec::<&String>::new());
    }

    /// The refusals and errors of `kura msg` are shown in the language of
    /// the screen; the answer and the AI log stay English.
    #[test]
    fn refusals_are_shown_in_the_language_of_the_screen() {
        for lang in [crate::i18n::Lang::En, crate::i18n::Lang::Ja] {
            let _lang = crate::i18n::use_lang(lang);
            let ja = lang == crate::i18n::Lang::Ja;
            let mut s = setup();
            let secrets = s.proj.join("secrets");
            let requests = [
                (
                    Request::Cd {
                        path: s.out.clone(),
                    },
                    "AI guard refused cd: the path is outside the folders AI may use",
                    "AI ガードが cd を拒否: AI が使えるフォルダ",
                ),
                (
                    Request::Cd { path: secrets },
                    "AI guard refused cd: the path is denied by [ai] deny",
                    "AI ガードが cd を拒否: [ai] deny で禁じられた場所",
                ),
                (
                    Request::Do {
                        action: "quit".into(),
                        count: 1,
                    },
                    "AI guard refused do quit: not an operation AI may use",
                    "AI ガードが do quit を拒否: AI が使える操作ではない",
                ),
                (
                    Request::Run { name: "x".into() },
                    "No command named \"x\" in [[commands]]",
                    "[[commands]] に \"x\" という名前のコマンドはない",
                ),
            ];
            for (request, en, shown) in requests {
                let failure = s.app.handle_request(request).unwrap_err();
                assert!(failure.error.starts_with(en), "{}", failure.error);
                let m = s.app.message.as_ref().unwrap();
                assert_eq!(m.en, failure.error);
                let expected = if ja { shown } else { en };
                assert!(m.text.starts_with(expected), "{}", m.text);
            }
            // A prompt is open.
            s.app.mode = Mode::Search {
                query: String::new(),
            };
            let failure = act(&mut s.app, "refresh").unwrap_err();
            assert_eq!(
                failure.error,
                "Cannot do refresh: finish the current prompt first"
            );
            let shown = &s.app.message.as_ref().unwrap().text;
            assert_eq!(shown.is_ascii(), !ja, "{shown}");
            // The log says why in English.
            let log = log_lines(&s.log);
            assert!(log.len() >= 3, "{log:?}");
            for line in log {
                let why = line["reason"].as_str().unwrap();
                assert!(why.is_ascii(), "{why}");
            }
        }
    }
}
