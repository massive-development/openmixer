//! The socket to the server: plain TCP or TLS verified against the webpki roots.

use crate::cancel::Cancel;
use crate::endpoint::Endpoint;
use crate::BroadcastError;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, RootCertStore, StreamOwned};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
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
    pub fn open(endpoint: &Endpoint, cancel: &Cancel) -> Result<Self, BroadcastError> {
        let socket = dial(endpoint, cancel).map_err(BroadcastError::Connect)?;
        cancel.watch(&socket)?;
        if endpoint.tls {
            tls(endpoint, socket)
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

fn tls(endpoint: &Endpoint, socket: TcpStream) -> Result<Connection, BroadcastError> {
    let tls_error = |e: rustls::Error| BroadcastError::Tls(e.to_string());
    let roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(tls_error)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = ServerName::try_from(endpoint.host.clone())
        .map_err(|_| BroadcastError::InvalidConfig("the host name is not valid for TLS"))?;
    let client = ClientConnection::new(Arc::new(config), name).map_err(tls_error)?;
    Ok(Connection::Tls(Box::new(StreamOwned::new(client, socket))))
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
