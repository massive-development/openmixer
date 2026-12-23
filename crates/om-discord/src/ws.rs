//! A blocking JSON WebSocket with a non-blocking read, shared by the gateway and voice sessions.

use crate::DiscordError;
use rustls::{ClientConfig, RootCertStore};
use serde_json::Value;
use std::io::ErrorKind;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;
use tungstenite::client::IntoClientRequest;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::stream::MaybeTlsStream;
use tungstenite::{Connector, Error, Message, WebSocket};

const IO_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_MESSAGE: usize = 16 * 1024 * 1024;

pub(crate) enum Frame {
    Json(Value),
    /// Only the voice gateway sends these (DAVE).
    Binary(Vec<u8>),
}

pub(crate) struct Ws {
    socket: WebSocket<MaybeTlsStream<TcpStream>>,
    // A handle on the same socket, to switch blocking modes.
    tcp: TcpStream,
}

impl Ws {
    pub(crate) fn connect(url: &str) -> Result<Self, DiscordError> {
        let request = url.into_client_request().map_err(network)?;
        let uri = request.uri();
        let host = uri.host().ok_or_else(|| network("URL without a host"))?;
        let default_port = if uri.scheme_str() == Some("ws") {
            80
        } else {
            443
        };
        let tcp = open_tcp(host, uri.port_u16().unwrap_or(default_port))?;
        let handle = tcp.try_clone().map_err(network)?;
        let limits = WebSocketConfig::default().max_message_size(Some(MAX_MESSAGE));
        let (socket, _) =
            tungstenite::client_tls_with_config(request, tcp, Some(limits), Some(tls()?))
                .map_err(network)?;
        Ok(Self {
            socket,
            tcp: handle,
        })
    }

    /// The next message already here, without waiting.
    pub(crate) fn poll(&mut self) -> Result<Option<Frame>, DiscordError> {
        self.tcp.set_nonblocking(true).map_err(network)?;
        let result = self.read_frame();
        self.tcp.set_nonblocking(false).map_err(network)?;
        result
    }

    fn read_frame(&mut self) -> Result<Option<Frame>, DiscordError> {
        loop {
            match self.socket.read() {
                Ok(Message::Text(text)) => {
                    return serde_json::from_str(&text)
                        .map(|value| Some(Frame::Json(value)))
                        .map_err(|e| DiscordError::Protocol(e.to_string()));
                }
                Ok(Message::Close(frame)) => {
                    let (code, reason) = match frame {
                        Some(f) => (Some(u16::from(f.code)), f.reason.to_string()),
                        None => (None, String::new()),
                    };
                    return Err(DiscordError::Closed { code, reason });
                }
                Ok(Message::Binary(data)) => return Ok(Some(Frame::Binary(data.to_vec()))),
                // Pings are answered by tungstenite.
                Ok(_) => {}
                Err(Error::Io(e)) if is_would_block(e.kind()) => return Ok(None),
                Err(e) => return Err(network(e)),
            }
        }
    }

    pub(crate) fn send(&mut self, value: &Value) -> Result<(), DiscordError> {
        self.socket
            .send(Message::text(value.to_string()))
            .map_err(network)
    }

    pub(crate) fn send_binary(&mut self, data: Vec<u8>) -> Result<(), DiscordError> {
        self.socket.send(Message::binary(data)).map_err(network)
    }

    /// Says goodbye; errors do not matter on the way out.
    pub(crate) fn close(&mut self) {
        let _ = self.socket.close(None);
        let _ = self.socket.flush();
    }
}

fn is_would_block(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

fn network(error: impl std::fmt::Display) -> DiscordError {
    DiscordError::Network(error.to_string())
}

fn open_tcp(host: &str, port: u16) -> Result<TcpStream, DiscordError> {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let mut last = network("the host name has no address");
    for address in (host, port).to_socket_addrs().map_err(network)? {
        match TcpStream::connect_timeout(&address, IO_TIMEOUT) {
            Ok(tcp) => {
                tcp.set_read_timeout(Some(IO_TIMEOUT)).map_err(network)?;
                tcp.set_write_timeout(Some(IO_TIMEOUT)).map_err(network)?;
                tcp.set_nodelay(true).map_err(network)?;
                return Ok(tcp);
            }
            Err(e) => last = network(e),
        }
    }
    Err(last)
}

// An explicit provider, so another crate enabling a second one cannot make rustls panic.
fn tls() -> Result<Connector, DiscordError> {
    let roots: RootCertStore = webpki_roots::TLS_SERVER_ROOTS.iter().cloned().collect();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(network)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Connector::Rustls(Arc::new(config)))
}
