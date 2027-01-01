//! What to broadcast and where; validated before any thread or socket is created.

use crate::endpoint::Endpoint;
use crate::BroadcastError;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const MIN_BITRATE_KBPS: u32 = 32;
pub const MAX_BITRATE_KBPS: u32 = 256;
pub const DEFAULT_BITRATE_KBPS: u32 = 128;
const MAX_FIELD: usize = 256;
const MAX_PATH: usize = 4096;

/// How a connection that dropped while on air is set up again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reconnect {
    /// Tries in a row before giving up; 0 never reconnects.
    pub attempts: u32,
    /// Wait before the first try; it doubles after each failure.
    pub first: Duration,
    pub max: Duration,
    /// A connection that lasted this long starts the count again.
    pub stable: Duration,
}

impl Default for Reconnect {
    /// Ten tries over about three minutes.
    fn default() -> Self {
        Self {
            attempts: 10,
            first: Duration::from_secs(1),
            max: Duration::from_secs(30),
            stable: Duration::from_secs(30),
        }
    }
}

impl Reconnect {
    /// The wait before try `attempt`, counted from 1.
    pub fn delay(&self, attempt: u32) -> Duration {
        let factor = 1u32 << attempt.saturating_sub(1).min(20);
        self.first.saturating_mul(factor).min(self.max)
    }
}

/// Broadcast settings. `Debug` redacts the password.
#[derive(Clone)]
pub struct BroadcastConfig {
    /// `http://host[:port]` or `https://host[:port]`.
    pub server: String,
    /// Mount point, starting with `/`.
    pub mount: String,
    /// Defaults to `source` when only a password is set.
    pub username: Option<String>,
    pub password: Option<String>,
    pub name: String,
    pub description: String,
    pub genre: String,
    /// Clamped to [`MIN_BITRATE_KBPS`]..=[`MAX_BITRATE_KBPS`].
    pub bitrate_kbps: u32,
    pub reconnect: Reconnect,
    /// A PEM certificate (a self-signed server's own, or its authority's) to trust for
    /// `https://` besides the public authorities.
    pub certificate_file: Option<PathBuf>,
}

impl BroadcastConfig {
    pub fn new(server: impl Into<String>, mount: impl Into<String>) -> Self {
        Self {
            server: server.into(),
            mount: mount.into(),
            username: None,
            password: None,
            name: "OpenMixer".into(),
            description: String::new(),
            genre: String::new(),
            bitrate_kbps: DEFAULT_BITRATE_KBPS,
            reconnect: Reconnect::default(),
            certificate_file: None,
        }
    }

    /// The bitrate that will actually be used.
    pub fn effective_bitrate_kbps(&self) -> u32 {
        self.bitrate_kbps.clamp(MIN_BITRATE_KBPS, MAX_BITRATE_KBPS)
    }

    /// Checks every field, so a front end can report mistakes before starting.
    pub fn validate(&self) -> Result<(), BroadcastError> {
        self.endpoint().map(|_| ())
    }

    pub(crate) fn endpoint(&self) -> Result<Endpoint, BroadcastError> {
        check_mount(&self.mount)?;
        check_field(&self.name)?;
        check_field(&self.description)?;
        check_field(&self.genre)?;
        self.check_credentials()?;
        self.certificate_file
            .as_deref()
            .map_or(Ok(()), check_certificate_path)?;
        Endpoint::parse(&self.server)
    }

    fn check_credentials(&self) -> Result<(), BroadcastError> {
        if let Some(user) = &self.username {
            check_field(user)?;
            if user.contains(':') {
                return Err(BroadcastError::InvalidConfig(
                    "the user name cannot contain ':'",
                ));
            }
        }
        self.password.as_deref().map_or(Ok(()), check_field)
    }

    /// The `user:password` pair for Basic auth, when either is set.
    pub(crate) fn credentials(&self) -> Option<String> {
        if self.username.is_none() && self.password.is_none() {
            return None;
        }
        let user = self.username.as_deref().unwrap_or("source");
        let password = self.password.as_deref().unwrap_or("");
        Some(format!("{user}:{password}"))
    }
}

/// Control characters would let a field inject headers.
fn check_field(value: &str) -> Result<(), BroadcastError> {
    if value.len() > MAX_FIELD {
        return Err(BroadcastError::InvalidConfig("a text field is too long"));
    }
    if value.chars().any(char::is_control) {
        return Err(BroadcastError::InvalidConfig(
            "text fields cannot contain line breaks or control characters",
        ));
    }
    Ok(())
}

fn check_certificate_path(path: &Path) -> Result<(), BroadcastError> {
    let length = path.as_os_str().len();
    if path.is_absolute() && length <= MAX_PATH {
        Ok(())
    } else {
        Err(BroadcastError::InvalidConfig(
            "the certificate file needs its full path",
        ))
    }
}

fn check_mount(mount: &str) -> Result<(), BroadcastError> {
    let printable = mount
        .bytes()
        .all(|b| b.is_ascii_graphic() && !b"?#".contains(&b));
    if mount.len() > 1 && mount.len() <= MAX_FIELD && mount.starts_with('/') && printable {
        Ok(())
    } else {
        Err(BroadcastError::InvalidConfig(
            "the mount must start with '/' and have no spaces, '?' or '#'",
        ))
    }
}

impl fmt::Debug for BroadcastConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redact = "<redacted>";
        // A URL with userinfo is invalid, but it may still be printed before validation.
        let server = if self.server.contains('@') {
            redact
        } else {
            &self.server
        };
        f.debug_struct("BroadcastConfig")
            .field("server", &server)
            .field("mount", &self.mount)
            .field("username", &self.username)
            .field("password", &self.password.as_ref().map(|_| redact))
            .field("name", &self.name)
            .field("description", &self.description)
            .field("genre", &self.genre)
            .field("bitrate_kbps", &self.bitrate_kbps)
            .field("certificate_file", &self.certificate_file)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> BroadcastConfig {
        BroadcastConfig::new("http://127.0.0.1:8000", "/live")
    }

    #[test]
    fn defaults_are_valid_and_bitrate_is_clamped() {
        let mut c = config();
        c.validate().unwrap();
        assert_eq!(c.effective_bitrate_kbps(), 128);
        c.bitrate_kbps = 0;
        assert_eq!(c.effective_bitrate_kbps(), MIN_BITRATE_KBPS);
        c.bitrate_kbps = 9999;
        assert_eq!(c.effective_bitrate_kbps(), MAX_BITRATE_KBPS);
    }

    #[test]
    fn rejects_header_injection_and_bad_mounts() {
        let injected = "x\r\nIce-Public: 1";
        let edits: [fn(&mut BroadcastConfig, &str); 6] = [
            |c, v| c.name = v.into(),
            |c, v| c.description = v.into(),
            |c, v| c.genre = v.into(),
            |c, v| c.username = Some(v.into()),
            |c, v| c.password = Some(v.into()),
            |c, v| c.mount = format!("/{v}"),
        ];
        for edit in edits {
            let mut c = config();
            edit(&mut c, injected);
            assert!(c.validate().is_err());
        }
        for mount in ["", "/", "live", "/a b", "/a?x", "/a#x", "/caf\u{e9}"] {
            let mut c = config();
            c.mount = mount.into();
            assert!(c.validate().is_err(), "{mount:?}");
        }
        let mut c = config();
        c.username = Some("a:b".into());
        assert!(c.validate().is_err());
    }

    #[test]
    fn the_certificate_file_needs_a_full_path() {
        let mut c = config();
        c.certificate_file = Some("server.pem".into());
        assert!(c.validate().is_err());
        c.certificate_file = Some(std::env::temp_dir().join("server.pem"));
        c.validate().unwrap();
    }

    #[test]
    fn password_never_appears_in_debug_or_errors() {
        let mut c = config();
        c.password = Some("hunter2\n".into());
        assert!(!format!("{c:?}").contains("hunter2"));
        assert!(!c.validate().unwrap_err().to_string().contains("hunter2"));
        c.server = "http://me:hunter2@host".into();
        assert!(!format!("{c:?}").contains("hunter2"));
    }

    #[test]
    fn credentials_default_the_user_to_source() {
        let mut c = config();
        assert_eq!(c.credentials(), None);
        c.password = Some("pw".into());
        assert_eq!(c.credentials().as_deref(), Some("source:pw"));
    }

    #[test]
    fn backoff_doubles_up_to_the_cap() {
        let r = Reconnect::default();
        let waits: Vec<u64> = (1..=8).map(|n| r.delay(n).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(r.delay(u32::MAX), r.max);
    }
}
