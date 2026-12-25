//! Stop requests for a worker: wake its backoff sleep, unblock its socket, or abandon it.

use om_core::sync::LockExt;
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

#[derive(Default)]
struct Slot {
    socket: Option<TcpStream>,
    /// Nothing worth finishing yet, so a stop may cut the socket at once.
    handshaking: bool,
    /// The control half gave up waiting; the worker must not touch shared state again.
    abandoned: bool,
}

#[derive(Default)]
pub(crate) struct Cancel {
    requested: AtomicBool,
    slot: Mutex<Slot>,
    wake: Condvar,
}

/// Already-closed sockets are fine: the worker is on its way out either way.
fn cut(slot: &mut Slot) {
    if let Some(socket) = slot.socket.take() {
        let _ = socket.shutdown(Shutdown::Both);
    }
}

impl Cancel {
    pub fn requested(&self) -> bool {
        self.requested.load(Ordering::Acquire)
    }

    pub fn cancel(&self) {
        let mut slot = self.slot.lock_unpoisoned();
        self.requested.store(true, Ordering::Release);
        if slot.handshaking {
            cut(&mut slot);
        }
        self.wake.notify_all();
    }

    /// Cuts the socket whatever it is doing and stops the worker reporting.
    pub fn abandon(&self) {
        let mut slot = self.slot.lock_unpoisoned();
        slot.abandoned = true;
        cut(&mut slot);
    }

    /// Runs `report` unless the worker was abandoned; `abandon` cannot slip in meanwhile.
    pub fn publish(&self, report: impl FnOnce()) {
        let slot = self.slot.lock_unpoisoned();
        if !slot.abandoned {
            report();
        }
    }

    /// Like [`Self::publish`], but also not once a stop was asked for.
    pub fn publish_unless_stopping(&self, report: impl FnOnce()) {
        let _slot: MutexGuard<'_, Slot> = self.slot.lock_unpoisoned();
        if !self.requested() {
            report();
        }
    }

    /// Makes `cancel` close this socket until `release` is called.
    pub fn watch(&self, socket: &TcpStream) -> std::io::Result<()> {
        let mut slot = self.slot.lock_unpoisoned();
        if self.requested() {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        slot.socket = Some(socket.try_clone()?);
        slot.handshaking = true;
        Ok(())
    }

    /// From here a stop finishes the stream cleanly instead of cutting it.
    pub fn release(&self) {
        self.slot.lock_unpoisoned().handshaking = false;
    }

    /// Sleeps for `wait`; returns false as soon as a stop is asked for.
    pub fn sleep(&self, wait: Duration) -> bool {
        let slot = self.slot.lock_unpoisoned();
        let _ = self
            .wake
            .wait_timeout_while(slot, wait, |_| !self.requested());
        !self.requested()
    }
}
