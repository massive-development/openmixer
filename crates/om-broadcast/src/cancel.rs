//! Stop request for a worker, able to unblock a handshake that is waiting on the server.

use om_core::sync::LockExt;
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

#[derive(Default)]
pub(crate) struct Cancel {
    requested: AtomicBool,
    handshake: Mutex<Option<TcpStream>>,
}

impl Cancel {
    pub fn requested(&self) -> bool {
        self.requested.load(Ordering::Acquire)
    }

    pub fn cancel(&self) {
        let mut socket = self.handshake.lock_unpoisoned();
        self.requested.store(true, Ordering::Release);
        if let Some(socket) = socket.take() {
            // Already-closed sockets are fine: the worker is on its way out either way.
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    /// Makes `cancel` close this socket until `release` is called.
    pub fn watch(&self, socket: &TcpStream) -> std::io::Result<()> {
        let mut slot = self.handshake.lock_unpoisoned();
        if self.requested() {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        *slot = Some(socket.try_clone()?);
        Ok(())
    }

    /// From here a stop finishes the stream cleanly instead of cutting it.
    pub fn release(&self) {
        *self.handshake.lock_unpoisoned() = None;
    }
}
