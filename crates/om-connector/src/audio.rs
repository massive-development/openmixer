//! `/audio.ogg`: the live master for one listener.

use crate::endpoints::not_ready;
use crate::hub::Hub;
use crate::response;
use crate::server::{peer_closed, Service};
use std::io::{self, Write};
use std::net::TcpStream;
use std::sync::mpsc::RecvTimeoutError;
use std::time::Duration;

const QUIET_CHECK: Duration = Duration::from_millis(200);

/// Leaves the hub however the handler ends.
struct Subscription<'a> {
    hub: &'a Hub,
    id: u64,
}

impl Drop for Subscription<'_> {
    fn drop(&mut self) {
        self.hub.unsubscribe(self.id);
    }
}

pub(crate) fn serve(service: &Service, stream: &mut TcpStream) -> io::Result<()> {
    if !service.feed.ready() {
        return not_ready(stream, "audio not ready");
    }
    response::stream_head(stream, "audio/ogg")?;
    let (id, pages) = service.hub.subscribe();
    let _subscription = Subscription {
        hub: &service.hub,
        id,
    };
    // Ends when the hub lets go (server stop) once the queued pages are sent.
    loop {
        match pages.recv_timeout(QUIET_CHECK) {
            Ok(page) => stream.write_all(&page)?,
            Err(RecvTimeoutError::Timeout) if !peer_closed(stream) => {}
            Err(_) => return Ok(()),
        }
    }
}
