//! The source handshake: one `PUT` request, then the server's verdict.

use crate::endpoint::Endpoint;
use crate::{BroadcastConfig, BroadcastError};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use std::io::{self, Read, Write};
use std::time::{Duration, Instant};

const MAX_HEAD: usize = 8 * 1024;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_STATUS_LINE: usize = 120;

/// Sends the request and returns once the server accepts the body.
pub(crate) fn handshake<S: Read + Write>(
    stream: &mut S,
    config: &BroadcastConfig,
    endpoint: &Endpoint,
) -> Result<(), BroadcastError> {
    stream.write_all(request(config, endpoint).as_bytes())?;
    stream.flush()?;
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    loop {
        let line = read_status_line(stream, deadline)?;
        match status_code(&line) {
            Some(100) => continue,
            Some(200..=299) => return Ok(()),
            _ => return Err(BroadcastError::Rejected(printable(&line, config))),
        }
    }
}

fn request(config: &BroadcastConfig, endpoint: &Endpoint) -> String {
    let mut head = format!(
        "PUT {} HTTP/1.1\r\nHost: {}\r\n",
        config.mount,
        endpoint.authority()
    );
    if let Some(pair) = config.credentials() {
        push_header(
            &mut head,
            "Authorization",
            &format!("Basic {}", STANDARD.encode(pair)),
        );
    }
    push_header(&mut head, "Content-Type", "audio/ogg");
    push_header(&mut head, "Ice-Name", &config.name);
    push_header(&mut head, "Ice-Description", &config.description);
    push_header(&mut head, "Ice-Genre", &config.genre);
    push_header(&mut head, "Ice-Public", "0");
    push_header(&mut head, "User-Agent", "OpenMixer");
    head.push_str("\r\n");
    head
}

fn push_header(head: &mut String, name: &str, value: &str) {
    if !value.is_empty() {
        head.extend([name, ": ", value, "\r\n"]);
    }
}

/// Reads one response head byte by byte, so nothing after it is consumed.
fn read_status_line<S: Read>(stream: &mut S, deadline: Instant) -> io::Result<String> {
    let mut head = Vec::new();
    let mut byte = [0u8];
    while !(head.ends_with(b"\r\n\r\n") || head.ends_with(b"\n\n")) {
        if head.len() >= MAX_HEAD || Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "no valid server response",
            ));
        }
        if stream.read(&mut byte)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the server closed the connection",
            ));
        }
        head.push(byte[0]);
    }
    let line = head.split(|&b| b == b'\n').next().unwrap_or_default();
    Ok(String::from_utf8_lossy(line).trim_end().to_owned())
}

fn status_code(line: &str) -> Option<u16> {
    let mut parts = line.split_whitespace();
    parts.next().filter(|v| v.starts_with("HTTP/"))?;
    parts.next()?.parse().ok()
}

/// The server's text is untrusted: bound it and keep any echoed secret out.
fn printable(line: &str, config: &BroadcastConfig) -> String {
    let mut text: String = line.chars().filter(|c| !c.is_control()).collect();
    let encoded = config.credentials().map(|pair| STANDARD.encode(pair));
    for secret in [config.password.clone(), encoded].into_iter().flatten() {
        if !secret.is_empty() {
            text = text.replace(&secret, "<redacted>");
        }
    }
    text.chars().take(MAX_STATUS_LINE).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    struct Scripted(Cursor<Vec<u8>>, Vec<u8>);

    impl Read for Scripted {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }

    impl Write for Scripted {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.1.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn run(response: &str, password: &str) -> Result<(), BroadcastError> {
        let mut config = BroadcastConfig::new("http://host:1", "/m");
        config.password = Some(password.into());
        let endpoint = config.endpoint().unwrap();
        let mut stream = Scripted(Cursor::new(response.as_bytes().to_vec()), Vec::new());
        handshake(&mut stream, &config, &endpoint)
    }

    #[test]
    fn accepts_2xx_with_or_without_continue() {
        run("HTTP/1.0 200 OK\r\n\r\n", "pw").unwrap();
        run(
            "HTTP/1.0 100 Continue\r\n\r\nHTTP/1.0 200 OK\r\nA: b\r\n\r\n",
            "pw",
        )
        .unwrap();
    }

    #[test]
    fn rejects_other_answers_and_redacts_echoed_secrets() {
        let err = run("HTTP/1.0 403 no hunter2 here\r\n\r\n", "hunter2").unwrap_err();
        assert!(matches!(err, BroadcastError::Rejected(_)));
        assert!(err.to_string().contains("403"));
        assert!(!err.to_string().contains("hunter2"));
        assert!(run("garbage\r\n\r\n", "pw").is_err());
        assert!(run("HTTP/1.0 100 Continue\r\n\r\n", "pw").is_err());
        assert!(run(&"x".repeat(MAX_HEAD + 1), "pw").is_err());
    }
}
