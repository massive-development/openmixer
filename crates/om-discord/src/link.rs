//! The gateway connection of a logged-in bot. A lost link is resumed on another thread, so the
//! voice stream beside it plays on.

use crate::gateway::{GatewayEvent, GatewaySession};
use crate::util::{cancellable, pause, wait_for};
use crate::DiscordError;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

pub(crate) const STEP_TIMEOUT: Duration = Duration::from_secs(10);
// The first try is at once; Discord asks for that after "reconnect".
const RESUME_WAITS: [u64; 4] = [0, 1, 5, 15];

/// What it takes to resume this session.
#[derive(Clone)]
pub(crate) struct Ticket {
    pub url: String,
    pub token: String,
    pub session_id: String,
}

/// The new connection and what Discord replayed on it.
type Resumed = Result<(GatewaySession, Vec<GatewayEvent>), DiscordError>;

struct Resuming {
    done: Receiver<Resumed>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Resuming {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub(crate) struct GatewayLink {
    pub session: GatewaySession,
    ticket: Ticket,
    replayed: VecDeque<GatewayEvent>,
    resuming: Option<Resuming>,
}

impl GatewayLink {
    pub fn new(session: GatewaySession, ticket: Ticket) -> Self {
        Self {
            session,
            ticket,
            replayed: VecDeque::new(),
            resuming: None,
        }
    }

    pub fn is_down(&self) -> bool {
        self.resuming.is_some()
    }

    /// The next event, `None` while there is none or the link is being resumed. An error means
    /// this session is over.
    pub fn poll(&mut self) -> Result<Option<GatewayEvent>, DiscordError> {
        self.finish_resume()?;
        if self.is_down() {
            return Ok(None);
        }
        if let Some(event) = self.replayed.pop_front() {
            return Ok(Some(event));
        }
        let next = self.session.poll().and_then(|event| {
            event.as_ref().map_or(Ok(()), usable)?;
            Ok(event)
        });
        match next {
            Err(error) if survives(&error) => {
                tracing::warn!(%error, "discord gateway lost; resuming it");
                self.start_resume()?;
                Ok(None)
            }
            other => other,
        }
    }

    fn start_resume(&mut self) -> Result<(), DiscordError> {
        let (sender, done) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (ticket, seq, flag) = (self.ticket.clone(), self.session.seq(), cancel.clone());
        thread::Builder::new()
            .name("discord-resume".into())
            // A stopped bot no longer listens for the answer.
            .spawn(move || drop(sender.send(resume(&ticket, seq, &flag))))
            .map_err(|e| DiscordError::Network(e.to_string()))?;
        self.resuming = Some(Resuming { done, cancel });
        Ok(())
    }

    fn finish_resume(&mut self) -> Result<(), DiscordError> {
        let Some(resuming) = &self.resuming else {
            return Ok(());
        };
        let resumed = match resuming.done.try_recv() {
            Ok(resumed) => resumed,
            Err(TryRecvError::Empty) => return Ok(()),
            Err(TryRecvError::Disconnected) => {
                Err(DiscordError::Network("a network thread failed".into()))
            }
        };
        self.resuming = None;
        let (session, missed) = resumed?;
        tracing::info!("discord gateway resumed");
        self.session = session;
        self.replayed.extend(missed);
        Ok(())
    }
}

/// Tries until the session is back, Discord refuses it or the tries are used up.
fn resume(ticket: &Ticket, seq: Option<u64>, cancel: &AtomicBool) -> Resumed {
    let mut last = DiscordError::Timeout("the resumed session");
    for wait in RESUME_WAITS {
        pause(cancel, Duration::from_secs(wait))?;
        match resume_once(ticket, seq, cancel) {
            Err(error) if survives(&error) => {
                tracing::warn!(%error, "discord gateway not resumed yet");
                last = error;
            }
            done => return done,
        }
    }
    Err(last)
}

fn resume_once(ticket: &Ticket, seq: Option<u64>, cancel: &AtomicBool) -> Resumed {
    let url = ticket.url.clone();
    let mut session = cancellable(cancel, move || GatewaySession::connect(&url))?;
    await_event(cancel, &mut session, "the gateway greeting", |event| {
        matches!(event, GatewayEvent::Hello { .. }).then_some(())
    })?;
    session.resume(&ticket.token, &ticket.session_id, seq)?;
    let mut missed = Vec::new();
    await_event(cancel, &mut session, "the resumed session", |event| {
        if event == GatewayEvent::Resumed {
            return Some(());
        }
        missed.push(event);
        None
    })?;
    Ok((session, missed))
}

/// Polls `session` until `wanted` yields a value.
pub(crate) fn await_event<T>(
    stop: &AtomicBool,
    session: &mut GatewaySession,
    what: &'static str,
    mut wanted: impl FnMut(GatewayEvent) -> Option<T>,
) -> Result<T, DiscordError> {
    wait_for(stop, STEP_TIMEOUT, what, || {
        while let Some(event) = session.poll()? {
            usable(&event)?;
            if let Some(value) = wanted(event) {
                return Ok(Some(value));
            }
        }
        Ok(None)
    })
}

// Events that end this connection.
fn usable(event: &GatewayEvent) -> Result<(), DiscordError> {
    match event {
        GatewayEvent::Reconnect => Err(DiscordError::Network(
            "Discord asked the bot to reconnect".into(),
        )),
        GatewayEvent::InvalidSession { resumable: true } => Err(DiscordError::Network(
            "Discord dropped the gateway connection".into(),
        )),
        GatewayEvent::InvalidSession { resumable: false } => Err(DiscordError::SessionEnded),
        _ => Ok(()),
    }
}

/// Whether the session can still be taken up after this failure.
fn survives(error: &DiscordError) -> bool {
    !error.is_fatal() && !matches!(error, DiscordError::SessionEnded)
}
