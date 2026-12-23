//! Reads one request head, bounded in size and time.

use std::io::Read;
use std::net::TcpStream;
use std::time::{Duration, Instant};

const MAX_HEAD: usize = 8 * 1024;
const HEAD_DEADLINE: Duration = Duration::from_secs(3);

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Request {
    pub method: String,
    pub path: String,
    /// From `Authorization: Bearer` or `?token=`.
    pub token: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BadRequest {
    TooLarge,
    Malformed,
    /// The client left or was too slow; there is nobody to answer.
    Gone,
}

pub(crate) fn read(stream: &mut TcpStream) -> Result<Request, BadRequest> {
    let head = read_head(stream)?;
    parse(&String::from_utf8_lossy(&head))
}

fn read_head(stream: &mut TcpStream) -> Result<Vec<u8>, BadRequest> {
    let started = Instant::now();
    let mut head = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let n = match stream.read(&mut chunk) {
            Ok(n) if n > 0 && started.elapsed() < HEAD_DEADLINE => n,
            _ => return Err(BadRequest::Gone),
        };
        head.extend_from_slice(&chunk[..n]);
        if head.windows(4).any(|w| w == b"\r\n\r\n") {
            return Ok(head);
        }
        if head.len() > MAX_HEAD {
            return Err(BadRequest::TooLarge);
        }
    }
}

fn parse(head: &str) -> Result<Request, BadRequest> {
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(target), Some(version)) = (first.next(), first.next(), first.next())
    else {
        return Err(BadRequest::Malformed);
    };
    if !version.starts_with("HTTP/1.") || !target.starts_with('/') {
        return Err(BadRequest::Malformed);
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let header = lines.take_while(|l| !l.is_empty()).find_map(bearer);
    Ok(Request {
        method: method.to_owned(),
        path: path.to_owned(),
        token: header.or_else(|| query_token(query)),
    })
}

fn bearer(line: &str) -> Option<String> {
    let (name, value) = line.split_once(':')?;
    let (scheme, token) = value.trim().split_once(' ')?;
    let wanted =
        name.eq_ignore_ascii_case("authorization") && scheme.eq_ignore_ascii_case("bearer");
    wanted.then(|| token.trim().to_owned())
}

fn query_token(query: &str) -> Option<String> {
    query
        .split('&')
        .find_map(|pair| pair.strip_prefix("token="))
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_comes_from_the_header_or_the_query() {
        let by_header = parse("GET /state HTTP/1.1\r\nauthorization: bearer abc\r\n\r\n").unwrap();
        let by_query = parse("GET /state?x=1&token=abc HTTP/1.1\r\n\r\n").unwrap();
        for request in [by_header, by_query] {
            assert_eq!(request.path, "/state");
            assert_eq!(request.token.as_deref(), Some("abc"));
        }
    }

    #[test]
    fn nonsense_is_malformed() {
        for head in ["", "GET\r\n\r\n", "GET x HTTP/1.1", "GET / SPDY/3"] {
            assert_eq!(parse(head), Err(BadRequest::Malformed), "{head:?}");
        }
    }
}
