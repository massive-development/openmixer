//! Parsing of the server URL into the parts the transport needs.

use crate::BroadcastError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Endpoint {
    pub tls: bool,
    /// Host name or address, without IPv6 brackets.
    pub host: String,
    pub port: u16,
}

const BAD_URL: BroadcastError =
    BroadcastError::InvalidConfig("the server URL must look like http://host:port");

impl Endpoint {
    /// Errors never echo the URL: it may carry a pasted password.
    pub fn parse(url: &str) -> Result<Self, BroadcastError> {
        let (tls, rest) = split_scheme(url)?;
        let authority = rest.strip_suffix('/').unwrap_or(rest);
        if authority.contains('@') {
            return Err(BroadcastError::InvalidConfig(
                "put the user name and password in their own fields, not in the URL",
            ));
        }
        let (host, port) = split_port(authority)?;
        let port = match port {
            Some(p) => parse_port(p)?,
            None if tls => 443,
            None => 80,
        };
        Ok(Self {
            tls,
            host: host.to_owned(),
            port,
        })
    }

    /// The value of the `Host` header.
    pub fn authority(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

fn split_scheme(url: &str) -> Result<(bool, &str), BroadcastError> {
    if let Some(rest) = url.strip_prefix("http://") {
        Ok((false, rest))
    } else if let Some(rest) = url.strip_prefix("https://") {
        Ok((true, rest))
    } else {
        Err(BroadcastError::InvalidConfig(
            "the server URL must start with http:// or https://",
        ))
    }
}

fn split_port(authority: &str) -> Result<(&str, Option<&str>), BroadcastError> {
    if let Some(v6) = authority.strip_prefix('[') {
        let (host, tail) = v6.split_once(']').ok_or(BAD_URL)?;
        let port = match tail {
            "" => None,
            t => Some(t.strip_prefix(':').ok_or(BAD_URL)?),
        };
        let valid = !host.is_empty()
            && host
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b":.".contains(&b));
        return if valid {
            Ok((host, port))
        } else {
            Err(BAD_URL)
        };
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    let valid = !host.is_empty()
        && host.len() <= 253
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b));
    if valid {
        Ok((host, port))
    } else {
        Err(BAD_URL)
    }
}

fn parse_port(s: &str) -> Result<u16, BroadcastError> {
    let digits = !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match s.parse::<u16>() {
        Ok(p) if digits && p > 0 => Ok(p),
        _ => Err(BAD_URL),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_schemes_ports_and_ipv6() {
        let e = Endpoint::parse("http://radio.example:8000/").unwrap();
        assert_eq!(
            (e.tls, e.host.as_str(), e.port),
            (false, "radio.example", 8000)
        );
        assert_eq!(Endpoint::parse("https://radio.example").unwrap().port, 443);
        assert_eq!(Endpoint::parse("http://radio.example").unwrap().port, 80);
        let v6 = Endpoint::parse("http://[::1]:9000").unwrap();
        assert_eq!(v6.authority(), "[::1]:9000");
    }

    #[test]
    fn rejects_bad_urls() {
        for url in [
            "",
            "ftp://host",
            "host:8000",
            "http://",
            "http://:8000",
            "http://host:0",
            "http://host:65536",
            "http://host:+80",
            "http://ho st",
            "http://host\r\nX: y",
            "http://host/path",
            "http://host?q=1",
            "http://user:secret@host",
            "http://[::1",
        ] {
            let err = Endpoint::parse(url).unwrap_err().to_string();
            assert!(!err.contains("secret"), "{url}: {err}");
        }
    }
}
