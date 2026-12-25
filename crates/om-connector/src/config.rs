//! User settings of the connector.

use crate::{ConnectorError, SetTiming};
use om_broadcast::{DEFAULT_BITRATE_KBPS, MAX_BITRATE_KBPS, MIN_BITRATE_KBPS};
use std::fmt;
use std::net::IpAddr;

/// Loopback, so nothing off this machine can connect unless the user asks for it.
pub const DEFAULT_HOST: &str = "127.0.0.1";
pub const DEFAULT_PORT: u16 = 8788;
pub const DEFAULT_MAX_CLIENTS: usize = 4;
const MIN_TOKEN_LEN: usize = 16;

#[derive(Clone, PartialEq, Eq)]
pub struct ConnectorConfig {
    pub host: String,
    pub port: u16,
    /// See [`crate::generate_token`].
    pub token: String,
    /// Concurrent connections, streams included.
    pub max_clients: usize,
    pub bitrate_kbps: u32,
    /// What counts as the start and end of a set.
    pub set_timing: SetTiming,
}

impl ConnectorConfig {
    /// Default settings with this token.
    pub fn new(token: impl Into<String>) -> Self {
        Self {
            host: DEFAULT_HOST.into(),
            port: DEFAULT_PORT,
            token: token.into(),
            max_clients: DEFAULT_MAX_CLIENTS,
            bitrate_kbps: DEFAULT_BITRATE_KBPS,
            set_timing: SetTiming::default(),
        }
    }

    pub fn validate(&self) -> Result<(), ConnectorError> {
        if self.port == 0 {
            return invalid("the port must not be 0");
        }
        self.validate_service()
    }

    /// Everything but the address, for a listener the caller already bound.
    pub(crate) fn validate_service(&self) -> Result<(), ConnectorError> {
        if !valid_host(&self.host) {
            return invalid("the host must be an IP address or a host name");
        }
        if !valid_token(&self.token) {
            return invalid("the token needs at least 16 URL-safe characters");
        }
        if self.max_clients == 0 {
            return invalid("max clients must be at least 1");
        }
        if !(MIN_BITRATE_KBPS..=MAX_BITRATE_KBPS).contains(&self.bitrate_kbps) {
            return invalid("the bit rate is out of range");
        }
        Ok(())
    }
}

fn invalid(why: &'static str) -> Result<(), ConnectorError> {
    Err(ConnectorError::InvalidConfig(why))
}

fn valid_host(host: &str) -> bool {
    let name = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '.';
    host.parse::<IpAddr>().is_ok() || (!host.is_empty() && host.chars().all(name))
}

/// URL-safe so `?token=` never needs percent decoding.
fn valid_token(token: &str) -> bool {
    let safe = |c: char| c.is_ascii_alphanumeric() || "-_.~".contains(c);
    token.len() >= MIN_TOKEN_LEN && token.chars().all(safe)
}

// Hand-written so the token cannot reach a log.
impl fmt::Debug for ConnectorConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectorConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("token", &"<redacted>")
            .field("max_clients", &self.max_clients)
            .field("bitrate_kbps", &self.bitrate_kbps)
            .field("set_timing", &self.set_timing)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "abcdefghijklmnop";

    #[test]
    fn defaults_are_loopback_and_valid() {
        let config = ConnectorConfig::new(TOKEN);
        assert_eq!((config.host.as_str(), config.port), ("127.0.0.1", 8788));
        assert_eq!(config.max_clients, 4);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn bad_settings_are_rejected() {
        let bad: [fn(&mut ConnectorConfig); 6] = [
            |c| c.port = 0,
            |c| c.host = "not a host".into(),
            |c| c.token = "short".into(),
            |c| c.token = "has a space, and is long".into(),
            |c| c.max_clients = 0,
            |c| c.bitrate_kbps = 1,
        ];
        for spoil in bad {
            let mut config = ConnectorConfig::new(TOKEN);
            spoil(&mut config);
            assert!(config.validate().is_err(), "{config:?}");
        }
    }

    #[test]
    fn debug_hides_the_token() {
        let text = format!("{:?}", ConnectorConfig::new(TOKEN));
        assert!(!text.contains(TOKEN), "{text}");
    }
}
