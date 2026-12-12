//! `ask_edit` of `kura mcp`: an AI asks the user to fill in a file (an
//! API key in `.env`, say) in the editor `e` opens.
//!
//! kura shows the question ("AI asks you to fill in <path>") with the
//! AI's message; `y` opens the editor in kura's terminal, any other key
//! declines. The AI is told only `saved` (the file changed), `cancelled`
//! (declined, not changed, or the editor failed) or `timeout` (nobody
//! answered in time): never what the file holds or how it changed. A file
//! denied to AI (`[ai] deny`, Claude Code's `Read(...)`) may be asked for —
//! that is what this is for — and the answer is the same three words.
//!
//! The path must lie where AI may work (the AI guard's folders); one
//! outside is refused before the user is asked. While a prompt or dialog
//! holds the user's input, the question waits for it to close (the status
//! line says so). The time limit counts until the user answers; once the
//! editor is open, kura waits for it to close.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Map, Value};

use crate::app::App;
use crate::guard::Refusal;
use crate::i18n::{tt, Tr};
use crate::ipc::{Failure, Responder};
use crate::mode::Mode;

/// Longest message from the AI shown in the question, in characters.
pub const MAX_MESSAGE: usize = 500;

/// Files larger than this are compared by size and time only.
const HASH_LIMIT: u64 = 16 * 1024 * 1024;

/// What the AI is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Saved,
    Cancelled,
    Timeout,
}

impl Answer {
    pub fn word(self) -> &'static str {
        match self {
            Answer::Saved => "saved",
            Answer::Cancelled => "cancelled",
            Answer::Timeout => "timeout",
        }
    }

    /// The answer to the request: nothing but the word.
    pub fn outcome(self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("result".into(), Value::String(self.word().into()));
        m
    }
}

/// A question from an AI waiting for the user, or being answered in the
/// editor.
#[derive(Debug)]
pub struct Ask {
    /// The file to fill in (its folder resolved).
    pub path: PathBuf,
    /// What the AI says, made safe to show ([`clean_message`]).
    pub message: String,
    /// Until when the user may answer.
    pub deadline: Instant,
    /// Shown as a dialog (else it waits for a prompt to close).
    pub shown: bool,
    /// The user said yes: the editor opens (or is open).
    pub editing: bool,
    pub reply: Option<Responder>,
}

impl Ask {
    fn answer(&mut self, answer: Answer) {
        if let Some(reply) = self.reply.take() {
            reply.send(Ok(answer.outcome()));
        }
    }
}

/// The AI's message for the screen: control characters (escape sequences)
/// made spaces, writing-direction characters `?`
/// ([`crate::archive::shown`]), at most [`MAX_MESSAGE`] characters.
pub fn clean_message(text: &str) -> String {
    let spaced: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let cleaned = crate::archive::shown(&spaced);
    let trimmed = cleaned.trim();
    let mut out: String = trimmed.chars().take(MAX_MESSAGE).collect();
    if trimmed.chars().count() > MAX_MESSAGE {
        out.push('…');
    }
    out
}

/// What a file looks like, to tell whether the editor changed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stamp {
    exists: bool,
    len: u64,
    modified: Option<SystemTime>,
    hash: Option<u64>,
}

/// The [`Stamp`] of `path` now (a missing file is one).
pub fn stamp(path: &Path) -> Stamp {
    let Ok(meta) = std::fs::metadata(path) else {
        return Stamp {
            exists: false,
            len: 0,
            modified: None,
            hash: None,
        };
    };
    let hash = (meta.len() <= HASH_LIMIT)
        .then(|| std::fs::read(path).ok())
        .flatten()
        .map(|bytes| {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            bytes.hash(&mut h);
            h.finish()
        });
    Stamp {
        exists: true,
        len: meta.len(),
        modified: meta.modified().ok(),
        hash,
    }
}

/// The answer once the editor has closed: saved only when it exited
/// successfully and the file changed (`:q!` exits successfully too).
pub fn finished(editor_ok: bool, before: &Stamp, after: &Stamp) -> Answer {
    if editor_ok && after.exists && before != after {
        Answer::Saved
    } else {
        Answer::Cancelled
    }
}

impl App {
    /// `kura mcp` `ask_edit`: check the request and ask the user (now, or
    /// once a prompt closes). The answer goes through `reply`: at once
    /// when the request is refused, else once the user has answered.
    pub fn start_ask_edit(
        &mut self,
        path: &Path,
        message: &str,
        timeout: Duration,
        reply: Responder,
    ) {
        let path = match self.check_ask_edit(path) {
            Ok(p) => p,
            Err(f) => return reply.send(Err(f)),
        };
        self.ask = Some(Box::new(Ask {
            path,
            message: clean_message(message),
            deadline: Instant::now() + timeout,
            shown: false,
            editing: false,
            reply: Some(reply),
        }));
        self.step_ask(Instant::now());
    }

    /// Whether an AI may ask for `path`: where AI may work, denied places
    /// included (filling in a secret is the point, and nothing of it goes
    /// back to the AI).
    fn may_ask(&self, path: &Path) -> Result<crate::guard::Resolved, Refusal> {
        match self.guard.policy.check_local(path) {
            Err(Refusal::Denied(_)) => crate::guard::resolve(path),
            other => other,
        }
    }

    /// Just before the editor opens: check the file again (the AI may have
    /// put a link to somewhere else in its place meanwhile). If it fails,
    /// the AI is told `cancelled` and the editor does not open.
    pub fn recheck_ask_edit(&mut self) -> bool {
        let Some(path) = self.ask.as_ref().map(|a| a.path.clone()) else {
            return false;
        };
        let result = self.may_ask(&path).and_then(|r| {
            if r.real.is_dir() {
                Err(Refusal::Unresolvable)
            } else {
                Ok(())
            }
        });
        let Err(refusal) = result else {
            return true;
        };
        let _ = self.guard.record("ask_edit", &path, &Err(refusal.clone()));
        if let Some(mut ask) = self.ask.take() {
            ask.answer(Answer::Cancelled);
        }
        self.notify_error(refusal.message("ask_edit"));
        false
    }

    /// The file to ask for, or why not (refused by the AI guard: outside
    /// the folders AI may use; a folder; another question waiting).
    fn check_ask_edit(&mut self, path: &Path) -> Result<PathBuf, Failure> {
        const OP: &str = "ask_edit";
        if self.journal.is_private() {
            return Err(Failure::new(
                "kura is in private mode; it takes no requests from AI",
                "private",
            ));
        }
        if self.ask.is_some() {
            return Err(Failure::new(
                "kura is already asking the user to fill in a file",
                "busy",
            ));
        }
        let checked = self.may_ask(path);
        let logged = self.guard.record(
            OP,
            path,
            &checked.as_ref().map(|_| ()).map_err(Clone::clone),
        );
        let resolved = match checked {
            Ok(r) => r,
            Err(refusal) => {
                let text = refusal.message(OP);
                let en = text.en.clone();
                self.notify_error(text);
                return Err(Failure::new(en, refusal.reason()));
            }
        };
        if let Err(e) = logged {
            let text = tt!(
                "AI guard refused {OP}: cannot write the AI log ({e})",
                "AI ガードが {OP} を拒否: AI のログを書けない ({e})"
            );
            let en = text.en.clone();
            self.notify_error(text);
            return Err(Failure::new(en, "log"));
        }
        let path = resolved.apparent;
        if path.is_dir() {
            return Err(Failure::new(
                "ask_edit needs a file, not a folder",
                "not_file",
            ));
        }
        Ok(path)
    }

    /// Once per turn of the event loop: show a waiting question when no
    /// prompt holds the user's input, and give up on one nobody answered
    /// in time. Returns whether the screen changed.
    pub fn step_ask(&mut self, now: Instant) -> bool {
        let Some(ask) = self.ask.as_mut() else {
            return false;
        };
        if ask.editing {
            return false;
        }
        if now >= ask.deadline {
            ask.answer(Answer::Timeout);
            let shown = ask.shown;
            self.ask = None;
            if shown && matches!(self.mode, Mode::AskEdit) {
                self.mode = Mode::Filer;
            }
            self.notify_info(Tr::new(
                "The AI's request to fill in a file timed out",
                "AI からの記入の依頼は時間切れになった",
            ));
            return true;
        }
        if ask.shown {
            return false;
        }
        if self.prompt_open() {
            if self.message.is_none() {
                self.notify_info(Tr::new(
                    "An AI asks you to fill in a file: finish the current prompt to see it",
                    "AI が記入を頼んでいる: 今の入力を終えると表示する",
                ));
            }
            return false;
        }
        if !self.leave_for_external("ask_edit") {
            return false;
        }
        if let Some(ask) = self.ask.as_mut() {
            ask.shown = true;
        }
        self.mode = Mode::AskEdit;
        true
    }

    /// `y` in the question: open the editor (the event loop does, as it
    /// owns the terminal).
    pub fn confirm_ask_edit(&mut self) {
        if !matches!(self.mode, Mode::AskEdit) {
            return;
        }
        self.mode = Mode::Filer;
        match self.ask.as_mut() {
            Some(ask) => ask.editing = true,
            None => return,
        }
        self.pending.ask_edit = true;
    }

    /// Any other key in the question: tell the AI the user declined.
    pub fn decline_ask_edit(&mut self) {
        self.mode = Mode::Filer;
        if let Some(mut ask) = self.ask.take() {
            ask.answer(Answer::Cancelled);
        }
        self.notify_info(Tr::new(
            "Declined; the AI was told \"cancelled\"",
            "断った。AI には「cancelled」と伝えた",
        ));
    }

    /// The editor closed with `answer`: tell the AI and the user.
    pub fn finish_ask_edit(&mut self, answer: Answer) {
        if let Some(mut ask) = self.ask.take() {
            ask.answer(answer);
        }
        let word = answer.word();
        self.notify_info(tt!(
            "The AI was told \"{word}\" (nothing of the file)",
            "AI には「{word}」とだけ伝えた (ファイルの中身は伝えない)"
        ));
    }
}

/// Open the editor for the question the user said yes to, then answer the
/// AI. Called by the event loop, which owns the terminal.
pub fn edit<B: ratatui::backend::Backend<Error = std::io::Error>>(
    terminal: &mut ratatui::Terminal<B>,
    app: &mut App,
) -> std::io::Result<()> {
    let Some(path) = app.ask.as_ref().map(|a| a.path.clone()) else {
        return Ok(());
    };
    if !app.recheck_ask_edit() {
        return Ok(());
    }
    let before = stamp(&path);
    let ok = match crate::editor::run(terminal, app, &path) {
        Ok(ok) => ok,
        Err(e) => {
            // The terminal failed: the AI is not left waiting.
            app.finish_ask_edit(Answer::Cancelled);
            return Err(e);
        }
    };
    let after = stamp(&path);
    // Listed again for the edit an AI asked for: not the user's move.
    let cursors = app.cursors();
    let _ = app.left.refresh();
    let _ = app.right.refresh();
    let _ = app.agent_acted("ask_edit", &cursors);
    // An AI asks for a local file only (the AI guard's paths).
    app.background
        .sizes
        .invalidate(&crate::vfs::Location::Local(path.clone()));
    app.panes_reread();
    app.finish_ask_edit(finished(ok, &before, &after));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Command;
    use crate::ipc::Outcome;
    use ratatui_image::picker::Picker;
    use std::fs;
    use std::sync::mpsc::Receiver;

    struct Setup {
        _tmp: tempfile::TempDir,
        proj: PathBuf,
        out: PathBuf,
        app: App,
    }

    /// The start folder `proj` (with `a.txt` and `.env`, denied to AI) and
    /// a folder `out` outside it.
    fn setup() -> Setup {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (proj, out) = (root.join("proj"), root.join("out"));
        fs::create_dir_all(&proj).unwrap();
        fs::create_dir_all(&out).unwrap();
        fs::write(proj.join("a.txt"), "a").unwrap();
        fs::write(proj.join(".env"), "KEY=secret").unwrap();
        fs::write(out.join("o.txt"), "o").unwrap();
        let mut app = App::with_dir(Picker::halfblocks(), proj.clone()).unwrap();
        let src = crate::guard::Sources {
            launch_dir: proj.clone(),
            deny: vec![".env".into()],
            ..Default::default()
        };
        app.guard.policy = crate::guard::Policy::build(&src).0;
        app.guard.log = Some(root.join("state/ai-actions.log"));
        Setup {
            _tmp: tmp,
            proj,
            out,
            app,
        }
    }

    /// Ask for `path`: `Err` when refused at once, else the way the answer
    /// comes.
    fn ask(app: &mut App, path: &Path, secs: u64) -> Result<Receiver<Outcome>, Failure> {
        let (reply, rx) = Responder::channel();
        let message = "Put your API key\x1b[2J here";
        app.start_ask_edit(path, message, Duration::from_secs(secs), reply);
        match rx.try_recv() {
            Ok(Err(f)) => Err(f),
            Ok(Ok(o)) => panic!("answered at once: {o:?}"),
            Err(_) => Ok(rx),
        }
    }

    #[test]
    fn a_denied_file_may_be_asked_for_and_only_the_word_comes_back() {
        let mut s = setup();
        let env = s.proj.join(".env");
        let rx = ask(&mut s.app, &env, 60).unwrap();
        assert!(matches!(s.app.mode, Mode::AskEdit));
        let shown = s.app.ask.as_ref().unwrap();
        assert_eq!(shown.path, env);
        // The escape sequence cannot reach the terminal.
        assert!(!shown.message.contains('\x1b'));
        let _ = s.app.apply(Command::ConfirmAskEdit);
        assert!(s.app.pending.ask_edit);
        assert!(matches!(s.app.mode, Mode::Filer));
        // The editor changed it.
        let before = stamp(&env);
        fs::write(&env, "KEY=new-secret-value").unwrap();
        let after = stamp(&env);
        s.app.finish_ask_edit(finished(true, &before, &after));
        let answer = rx.recv().unwrap().unwrap();
        assert_eq!(answer, Answer::Saved.outcome());
        let text = serde_json::to_string(&answer).unwrap();
        assert!(!text.contains("secret"), "{text}");
        assert!(s.app.ask.is_none());
    }

    #[test]
    fn a_path_outside_the_ai_folders_is_refused_before_asking() {
        let mut s = setup();
        let r = ask(&mut s.app, &s.out.join("o.txt"), 60);
        assert_eq!(r.unwrap_err().reason, "outside");
        assert!(matches!(s.app.mode, Mode::Filer));
        assert!(s.app.ask.is_none());
        // A folder is not a file.
        assert_eq!(ask(&mut s.app, &s.proj, 60).unwrap_err().reason, "not_file");
    }

    #[test]
    fn a_file_swapped_for_a_link_outside_is_not_opened() {
        let mut s = setup();
        let a = s.proj.join("a.txt");
        let rx = ask(&mut s.app, &a, 60).unwrap();
        // Meanwhile the AI puts a link to a file outside in its place.
        fs::remove_file(&a).unwrap();
        std::os::unix::fs::symlink(s.out.join("o.txt"), &a).unwrap();
        let _ = s.app.apply(Command::ConfirmAskEdit);
        assert!(s.app.pending.ask_edit);
        assert!(!s.app.recheck_ask_edit());
        assert_eq!(rx.recv().unwrap().unwrap(), Answer::Cancelled.outcome());
        assert!(s.app.ask.is_none());
        // Unchanged, a denied file passes.
        let env = s.proj.join(".env");
        let _rx = ask(&mut s.app, &env, 60).unwrap();
        let _ = s.app.apply(Command::ConfirmAskEdit);
        assert!(s.app.recheck_ask_edit());
    }

    #[test]
    fn declining_answers_cancelled() {
        let mut s = setup();
        let rx = ask(&mut s.app, &s.proj.join("a.txt"), 60).unwrap();
        let _ = s.app.apply(Command::Back);
        assert!(matches!(s.app.mode, Mode::Filer));
        assert_eq!(rx.recv().unwrap().unwrap(), Answer::Cancelled.outcome());
        assert!(s.app.ask.is_none());
    }

    #[test]
    fn a_new_file_may_be_asked_for() {
        let mut s = setup();
        let new = s.proj.join("notes.md");
        let _rx = ask(&mut s.app, &new, 60).unwrap();
        let before = stamp(&new);
        assert_eq!(finished(true, &before, &stamp(&new)), Answer::Cancelled);
        fs::write(&new, "x").unwrap();
        assert_eq!(finished(true, &before, &stamp(&new)), Answer::Saved);
        // The editor failed: not saved, whatever happened to the file.
        assert_eq!(finished(false, &before, &stamp(&new)), Answer::Cancelled);
    }

    #[test]
    fn an_unanswered_question_times_out() {
        let mut s = setup();
        let rx = ask(&mut s.app, &s.proj.join("a.txt"), 1).unwrap();
        assert!(!s.app.step_ask(Instant::now()));
        assert!(s.app.step_ask(Instant::now() + Duration::from_secs(2)));
        assert!(matches!(s.app.mode, Mode::Filer));
        assert_eq!(rx.recv().unwrap().unwrap(), Answer::Timeout.outcome());
    }

    #[test]
    fn the_question_waits_for_an_open_prompt_and_one_at_a_time() {
        let mut s = setup();
        s.app.mode = Mode::MakeDir { buffer: "x".into() };
        let _rx = ask(&mut s.app, &s.proj.join("a.txt"), 60).unwrap();
        assert!(matches!(s.app.mode, Mode::MakeDir { .. }));
        assert!(s.app.message.is_some());
        let r2 = ask(&mut s.app, &s.proj.join("a.txt"), 60);
        assert_eq!(r2.unwrap_err().reason, "busy");
        s.app.mode = Mode::Filer;
        assert!(s.app.step_ask(Instant::now()));
        assert!(matches!(s.app.mode, Mode::AskEdit));
        // An AI cannot answer it.
        assert!(s.app.prompt_open());
    }

    #[test]
    fn private_mode_takes_no_question() {
        let mut s = setup();
        s.app.journal = crate::human_log::Journal::start(
            Some(s.proj.join("log")),
            &s.proj,
            true,
            true,
            crate::guard::Sensitive::new(&s.app.guard.policy, &[], None, false),
            crate::human_log::Instance::new(1, 0, String::new(), &crate::ade::AdeVars::default()),
            crate::human_log::Keep::default(),
        );
        assert!(s.app.journal.is_private());
        let r = ask(&mut s.app, &s.proj.join("a.txt"), 60);
        assert_eq!(r.unwrap_err().reason, "private");
    }

    #[test]
    fn the_message_is_cleaned_and_cut() {
        assert_eq!(clean_message(" a\nb\x1b[31m "), "a b [31m");
        assert_eq!(clean_message("a\u{202e}b\u{2067}c"), "a?b?c");
        let long = "x".repeat(MAX_MESSAGE + 10);
        assert_eq!(clean_message(&long).chars().count(), MAX_MESSAGE + 1);
    }
}
