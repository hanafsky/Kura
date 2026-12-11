//! `Y` on a background thread: looking for the agents and typing into one
//! talk to the ADE (`tmux`, ...) and may be slow, so they run off the event
//! loop and the event loop picks up the reply ([`App::poll_ade_sends`]).
//!
//! Each job gets a generation number; a reply for an older one (a `Y`
//! pressed again meanwhile) is dropped, so it never overwrites what the
//! newer one shows.

use std::sync::mpsc::{self, Receiver, Sender};

use super::{on_sent, on_targets, Ask, Sent, Targets};
use crate::app::App;
use crate::i18n::tt;

/// What a background job brings back.
#[derive(Debug)]
pub(super) enum Reply {
    /// [`super::Sink::targets`] for what `Y` asked to send.
    Targets {
        found: Result<Targets, String>,
        confirm_always: bool,
        ask: Ask,
    },
    /// [`super::Sink::send_text`] was done.
    Sent {
        result: Result<(), String>,
        sent: Sent,
    },
    /// The job panicked.
    Failed,
}

/// The background jobs of `Y` ([`crate::app::AgentLinks::ade_sends`]).
pub struct Sends {
    /// The generation of the newest job.
    generation: u64,
    /// Whether the newest job has not replied yet.
    waiting: bool,
    tx: Sender<(u64, Reply)>,
    rx: Receiver<(u64, Reply)>,
}

impl Default for Sends {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Sends {
            generation: 0,
            waiting: false,
            tx,
            rx,
        }
    }
}

impl Sends {
    /// Whether a reply is awaited (the event loop then polls often).
    pub fn busy(&self) -> bool {
        self.waiting
    }

    /// The reply of the newest job, if it came; older ones are dropped.
    fn take(&mut self) -> Option<Reply> {
        let mut newest = None;
        while let Ok((generation, reply)) = self.rx.try_recv() {
            if generation == self.generation {
                self.waiting = false;
                newest = Some(reply);
            }
        }
        newest
    }
}

/// Run `job` on a background thread as the newest job of `Y`.
pub(super) fn spawn(app: &mut App, job: impl FnOnce() -> Reply + Send + 'static) {
    let sends = &mut app.agent.ade_sends;
    sends.generation = sends.generation.wrapping_add(1);
    sends.waiting = true;
    let (generation, tx) = (sends.generation, sends.tx.clone());
    let started = std::thread::Builder::new()
        .name("kura-ade-send".into())
        .spawn(move || {
            // A panic here must not reach the terminal (see CLAUDE.md).
            let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job))
                .unwrap_or(Reply::Failed);
            let _ = tx.send((generation, reply));
        });
    if let Err(e) = started {
        app.agent.ade_sends.waiting = false;
        app.notify_error(tt!("Send failed: {e}", "送れなかった: {e}"));
    }
}

impl App {
    /// Act on the reply of `Y`'s background job, if it came. Called in the
    /// event loop; whether the screen changed.
    pub fn poll_ade_sends(&mut self) -> bool {
        let Some(reply) = self.agent.ade_sends.take() else {
            return false;
        };
        match reply {
            Reply::Targets {
                found,
                confirm_always,
                ask,
            } => on_targets(self, found, confirm_always, ask, true),
            Reply::Sent { result, sent } => on_sent(self, result, &sent, true),
            Reply::Failed => self.notify_error(crate::i18n::Tr::new(
                "Send failed: internal error",
                "送れなかった: 内部のエラー",
            )),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_newest_reply_is_taken() {
        let mut sends = Sends::default();
        assert!(!sends.busy());
        sends.generation = 2;
        sends.waiting = true;
        let failed = |g| (g, Reply::Failed);
        sends.tx.send(failed(1)).unwrap();
        // An older job's reply neither shows nor ends the wait.
        assert!(sends.take().is_none());
        assert!(sends.busy());
        sends.tx.send(failed(2)).unwrap();
        assert!(matches!(sends.take(), Some(Reply::Failed)));
        assert!(!sends.busy());
    }
}
