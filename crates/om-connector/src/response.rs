//! HTTP response heads and JSON bodies. Every connection serves one response and closes.

use crate::SCHEMA_VERSION;
use serde_json::{json, Value};
use std::io::{self, Write};

pub(crate) fn json_body(out: &mut impl Write, status: &str, body: &Value) -> io::Result<()> {
    let body = body.to_string();
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    out.write_all(response.as_bytes())
}

pub(crate) fn error(out: &mut impl Write, status: &str, message: &str) -> io::Result<()> {
    json_body(
        out,
        status,
        &json!({ "v": SCHEMA_VERSION, "error": message }),
    )
}

/// A whole binary answer.
pub(crate) fn body(
    out: &mut impl Write,
    status: &str,
    content_type: &str,
    bytes: &[u8],
) -> io::Result<()> {
    write!(
        out,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        bytes.len()
    )?;
    out.write_all(bytes)
}

/// Head of a body that lasts until the connection closes.
pub(crate) fn stream_head(out: &mut impl Write, content_type: &str) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nCache-Control: no-store\r\n\
         Connection: close\r\n\r\n"
    );
    out.write_all(head.as_bytes())
}
