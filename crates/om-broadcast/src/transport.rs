//! The socket to the server: plain TCP or verified TLS (see `trust`).

use crate::cancel::Cancel;
use crate::endpoint::Endpoint;
use crate::http::ReadLimit;
use crate::{trust, BroadcastError};
use rustls::pki_types::ServerName;
use rustls::{ClientConnection, StreamOwned};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const LINGER: Duration = Duration::from_millis(500);

pub(crate) enum Connection {
    Plain(TcpStream),
    Tls(Box<StreamOwned<ClientConnection, TcpStream>>),
}

impl Connection {
    pub fn open(
        endpoint: &Endpoint,
        certificate: Option<&Path>,
        cancel: &Cancel,
    ) -> Result<Self, BroadcastError> {
        let socket = dial(endpoint, cancel).map_err(BroadcastError::Connect)?;
        cancel.watch(&socket)?;
        if endpoint.tls {
            tls(endpoint, certificate, socket)
        } else {
            Ok(Self::Plain(socket))
        }
    }

    /// Ends the stream politely; errors no longer matter.
    pub fn close(&mut self) {
        let socket = match self {
            Self::Plain(s) => s,
            Self::Tls(s) => {
                s.conn.send_close_notify();
                let _ = s.flush();
                &mut s.sock
            }
        };
        let _ = socket.shutdown(Shutdown::Write);
        drain(socket);
    }
}

/// Unread server bytes at close would reset the connection and lose the tail.
fn drain(socket: &mut TcpStream) {
    if socket.set_read_timeout(Some(LINGER)).is_err() {
        return;
    }
    let deadline = Instant::now() + LINGER;
    let mut sink = [0u8; 512];
    while Instant::now() < deadline && matches!(socket.read(&mut sink), Ok(n) if n > 0) {}
}

fn dial(endpoint: &Endpoint, cancel: &Cancel) -> io::Result<TcpStream> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, "the host name has no address");
    for address in (endpoint.host.as_str(), endpoint.port).to_socket_addrs()? {
        if cancel.requested() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            Ok(socket) => return configure(socket),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn configure(socket: TcpStream) -> io::Result<TcpStream> {
    socket.set_read_timeout(Some(IO_TIMEOUT))?;
    socket.set_write_timeout(Some(IO_TIMEOUT))?;
    socket.set_nodelay(true)?;
    Ok(socket)
}

fn tls(
    endpoint: &Endpoint,
    certificate: Option<&Path>,
    socket: TcpStream,
) -> Result<Connection, BroadcastError> {
    let config = trust::client_config(certificate)?;
    let name = ServerName::try_from(endpoint.host.clone())
        .map_err(|_| BroadcastError::InvalidConfig("the host name is not valid for TLS"))?;
    let client = ClientConnection::new(Arc::new(config), name)
        .map_err(|e| BroadcastError::Tls(e.to_string()))?;
    Ok(Connection::Tls(Box::new(StreamOwned::new(client, socket))))
}

impl ReadLimit for Connection {
    fn limit_reads(&mut self, limit: Option<Duration>) -> io::Result<()> {
        let socket = match self {
            Self::Plain(s) => s,
            Self::Tls(s) => &s.sock,
        };
        socket.set_read_timeout(Some(limit.unwrap_or(IO_TIMEOUT)))
    }
}

impl Read for Connection {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.read(buf),
            Self::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Connection {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Plain(s) => s.write(buf),
            Self::Tls(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Plain(s) => s.flush(),
            Self::Tls(s) => s.flush(),
        }
    }
}
