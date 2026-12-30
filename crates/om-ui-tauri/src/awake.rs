//! Keeps the displays awake while a show runs: the video output is open, or a deck plays. A DJ
//! who only touches a controller looks idle to the desktop, which would blank the projector.
//!
//! It has its own thread: asking the system can block (D-Bus), and Windows ties the request to the
//! thread that made it.

use keepawake::KeepAwake;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

/// How often the show is looked at.
const CHECK_EVERY: Duration = Duration::from_secs(1);
/// Longest the exit waits for the thread; the system drops the request with the process anyway.
const STOP_WAIT: Duration = Duration::from_secs(1);

/// What the system must do to stay awake; the request ends when the hold is dropped.
pub(crate) trait Inhibitor {
    type Hold;
    fn hold(&self) -> Result<Self::Hold, String>;
}

/// The real system: freedesktop `ScreenSaver` and logind, `SetThreadExecutionState` or an IOPM
/// assertion.
struct System;

impl Inhibitor for System {
    type Hold = KeepAwake;

    fn hold(&self) -> Result<KeepAwake, String> {
        let mut request = keepawake::Builder::default();
        request
            .display(true)
            .reason("OpenMixer is playing or showing video")
            .app_name("OpenMixer")
            .app_reverse_domain("org.openmixer.OpenMixer");
        // Also no idle suspend where the system can say so; else the displays alone.
        request
            .idle(true)
            .create()
            .or_else(|_| request.idle(false).create())
            .map_err(|e| e.to_string())
    }
}

/// Holds one request while wanted.
struct Awake<I: Inhibitor> {
    system: I,
    held: Option<I::Hold>,
    /// The system said no; asked again only after the show stopped and started.
    refused: bool,
}

impl<I: Inhibitor> Awake<I> {
    fn new(system: I) -> Self {
        Self {
            system,
            held: None,
            refused: false,
        }
    }

    fn set(&mut self, wanted: bool) {
        if !wanted {
            self.refused = false;
            self.release();
        } else if self.held.is_none() && !self.refused {
            match self.system.hold() {
                Ok(hold) => {
                    tracing::info!("keeping the displays awake");
                    self.held = Some(hold);
                }
                Err(error) => {
                    self.refused = true;
                    tracing::warn!(%error, "cannot keep the displays awake; check the screen saver settings");
                }
            }
        }
    }

    fn release(&mut self) {
        let Some(hold) = self.held.take() else {
            return;
        };
        // keepawake unwraps the D-Bus reply when it lets go on Linux.
        if catch_unwind(AssertUnwindSafe(|| drop(hold))).is_err() {
            tracing::warn!("releasing the display inhibitor failed");
        }
    }
}

impl<I: Inhibitor> Drop for Awake<I> {
    fn drop(&mut self) {
        self.release();
    }
}

/// The watching thread; dropping it releases the request.
pub(crate) struct Watch {
    stop: Option<Sender<()>>,
    /// Disconnects when the thread ends.
    ended: Receiver<()>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stop = None;
        if let Err(RecvTimeoutError::Timeout) = self.ended.recv_timeout(STOP_WAIT) {
            tracing::debug!("the display inhibitor is still busy");
        }
    }
}

/// Keeps the displays awake whenever `running` says so.
pub(crate) fn watch(running: impl Fn() -> bool + Send + 'static) -> Option<Watch> {
    let (stop, stopped) = mpsc::channel::<()>();
    let (alive, ended) = mpsc::channel::<()>();
    let spawned = thread::Builder::new()
        .name("keep-awake".into())
        .spawn(move || {
            let _alive = alive;
            let mut awake = Awake::new(System);
            loop {
                awake.set(running());
                if stopped.recv_timeout(CHECK_EVERY) != Err(RecvTimeoutError::Timeout) {
                    break;
                }
            }
        });
    match spawned {
        Ok(_) => Some(Watch {
            stop: Some(stop),
            ended,
        }),
        Err(error) => {
            tracing::warn!(%error, "the displays may sleep during a show");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    #[derive(Default)]
    struct Fake {
        log: Rc<RefCell<Vec<&'static str>>>,
        refuse: Rc<Cell<bool>>,
    }

    struct Hold(Rc<RefCell<Vec<&'static str>>>);

    impl Drop for Hold {
        fn drop(&mut self) {
            self.0.borrow_mut().push("release");
        }
    }

    impl Inhibitor for Fake {
        type Hold = Hold;

        fn hold(&self) -> Result<Hold, String> {
            let refused = self.refuse.get();
            self.log
                .borrow_mut()
                .push(if refused { "refused" } else { "hold" });
            (!refused)
                .then(|| Hold(Rc::clone(&self.log)))
                .ok_or_else(|| "no screen saver".into())
        }
    }

    #[test]
    fn one_hold_lasts_as_long_as_the_show() {
        let fake = Fake::default();
        let log = Rc::clone(&fake.log);
        let mut awake = Awake::new(fake);
        for running in [false, true, true, false, false, true] {
            awake.set(running);
        }
        assert_eq!(*log.borrow(), ["hold", "release", "hold"]);
        drop(awake);
        assert_eq!(log.borrow().last(), Some(&"release"));
    }

    #[test]
    fn a_refusal_is_not_repeated_until_the_show_restarts() {
        let fake = Fake::default();
        let (log, refuse) = (Rc::clone(&fake.log), Rc::clone(&fake.refuse));
        refuse.set(true);
        let mut awake = Awake::new(fake);
        awake.set(true);
        awake.set(true);
        assert_eq!(*log.borrow(), ["refused"]);
        refuse.set(false);
        awake.set(false);
        awake.set(true);
        assert_eq!(*log.borrow(), ["refused", "hold"]);
    }
}
