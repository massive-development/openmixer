//! The Broadcast section: server, mount, sign-in, stream details and bitrate. Each accepted edit is
//! stored in the `broadcast` preferences section and pushed to the app through
//! [`BroadcastHost::apply`], so the next broadcast uses it. Going on and off air are not settings:
//! they are the `broadcast.*` ids. Checks are pure parsing, so the page never waits on the network.

use super::{set_if_changed, SettingsError, SettingsResult};
use crate::preferences::{
    check_broadcast_field, BroadcastPrefs, Preferences, DEFAULT_BROADCAST_MOUNT,
    DEFAULT_BROADCAST_NAME,
};
use om_broadcast::{BroadcastConfig, MAX_BITRATE_KBPS, MIN_BITRATE_KBPS};

/// The bitrates the page offers, in kbit/s; any value in the supported range is accepted.
pub const BITRATE_CHOICES: [u32; 6] = [64, 96, 128, 160, 192, 256];

/// What the Broadcast section needs from the app.
pub trait BroadcastHost {
    /// Pushes the stored settings; called after every change.
    fn apply(&mut self, prefs: &BroadcastPrefs);
}

pub struct BroadcastSettingsPage<'a> {
    prefs: &'a mut Preferences,
    host: &'a mut dyn BroadcastHost,
}

impl<'a> BroadcastSettingsPage<'a> {
    pub fn new(prefs: &'a mut Preferences, host: &'a mut dyn BroadcastHost) -> Self {
        Self { prefs, host }
    }

    pub fn settings(&self) -> &BroadcastPrefs {
        &self.prefs.broadcast
    }

    /// An empty address means "not set up". A URL with a user name in it is refused.
    pub fn set_server(&mut self, server: &str) -> SettingsResult<bool> {
        let server = server.trim();
        if !server.is_empty() {
            check(|c| c.server = server.to_owned())?;
        }
        self.edit(|b| set_if_changed(&mut b.server, server.to_owned()))
    }

    /// An empty mount restores the default.
    pub fn set_mount(&mut self, mount: &str) -> SettingsResult<bool> {
        let mount = or_default(mount, DEFAULT_BROADCAST_MOUNT);
        check(|c| c.mount = mount.to_owned())?;
        self.edit(|b| set_if_changed(&mut b.mount, mount.to_owned()))
    }

    pub fn set_username(&mut self, username: &str) -> SettingsResult<bool> {
        let username = username.trim();
        check(|c| c.username = Some(username.to_owned()))?;
        self.edit(|b| set_if_changed(&mut b.username, username.to_owned()))
    }

    /// Kept exactly as typed; empty clears it.
    pub fn set_password(&mut self, password: &str) -> SettingsResult<bool> {
        check(|c| c.password = Some(password.to_owned()))?;
        self.edit(|b| set_if_changed(&mut b.password, password.to_owned()))
    }

    /// An empty name restores the default.
    pub fn set_name(&mut self, name: &str) -> SettingsResult<bool> {
        let name = or_default(name, DEFAULT_BROADCAST_NAME);
        check(|c| c.name = name.to_owned())?;
        self.edit(|b| set_if_changed(&mut b.name, name.to_owned()))
    }

    pub fn set_description(&mut self, description: &str) -> SettingsResult<bool> {
        let description = description.trim();
        check(|c| c.description = description.to_owned())?;
        self.edit(|b| set_if_changed(&mut b.description, description.to_owned()))
    }

    pub fn set_genre(&mut self, genre: &str) -> SettingsResult<bool> {
        let genre = genre.trim();
        check(|c| c.genre = genre.to_owned())?;
        self.edit(|b| set_if_changed(&mut b.genre, genre.to_owned()))
    }

    /// The full path of a PEM file; empty trusts only the public authorities.
    pub fn set_certificate_file(&mut self, path: &str) -> SettingsResult<bool> {
        let path = path.trim();
        check(|c| c.certificate_file = (!path.is_empty()).then(|| path.into()))?;
        self.edit(|b| set_if_changed(&mut b.certificate_file, path.to_owned()))
    }

    pub fn set_bitrate_kbps(&mut self, kbps: u32) -> SettingsResult<bool> {
        if !(MIN_BITRATE_KBPS..=MAX_BITRATE_KBPS).contains(&kbps) {
            return Err(SettingsError::InvalidValue { field: "bitrate" });
        }
        self.edit(|b| set_if_changed(&mut b.bitrate_kbps, kbps))
    }

    fn edit(&mut self, f: impl FnOnce(&mut BroadcastPrefs) -> bool) -> SettingsResult<bool> {
        let changed = f(&mut self.prefs.broadcast);
        if changed {
            self.host.apply(&self.prefs.broadcast);
        }
        Ok(changed)
    }
}

fn or_default<'t>(text: &'t str, default: &'t str) -> &'t str {
    match text.trim() {
        "" => default,
        trimmed => trimmed,
    }
}

fn check(edit: impl FnOnce(&mut BroadcastConfig)) -> Result<(), SettingsError> {
    check_broadcast_field(edit).map_err(SettingsError::Broadcast)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Host(Vec<BroadcastPrefs>);
    impl BroadcastHost for Host {
        fn apply(&mut self, prefs: &BroadcastPrefs) {
            self.0.push(prefs.clone());
        }
    }

    #[test]
    fn edits_store_and_apply_only_on_change() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = BroadcastSettingsPage::new(&mut prefs, &mut host);
        assert!(page.set_server(" http://radio.example:8000 ").unwrap());
        assert!(!page.set_server("http://radio.example:8000").unwrap());
        assert!(page.set_mount("/live").unwrap());
        assert!(page.set_username("dj").unwrap());
        assert!(page.set_password(" pw ").unwrap());
        assert!(page.set_name("Set").unwrap());
        assert!(page.set_description("d").unwrap());
        assert!(page.set_genre("house").unwrap());
        assert!(page.set_bitrate_kbps(192).unwrap());
        let certificate = std::env::temp_dir().join("server.pem");
        assert!(page
            .set_certificate_file(&certificate.display().to_string())
            .unwrap());
        assert_eq!(host.0.len(), 9);
        assert_eq!(prefs.broadcast.server, "http://radio.example:8000");
        assert_eq!(prefs.broadcast.password, " pw ");
    }

    #[test]
    fn empty_mount_and_name_restore_the_defaults_and_empty_server_is_allowed() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = BroadcastSettingsPage::new(&mut prefs, &mut host);
        page.set_mount("/x").unwrap();
        page.set_name("x").unwrap();
        page.set_server("http://h:1").unwrap();
        assert!(page.set_mount("  ").unwrap());
        assert!(page.set_name("").unwrap());
        assert!(page.set_server("").unwrap());
        assert_eq!(prefs.broadcast, BroadcastPrefs::default());
    }

    #[test]
    fn hostile_values_are_refused_with_a_reason_and_change_nothing() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = BroadcastSettingsPage::new(&mut prefs, &mut host);
        for bad in ["ftp://x", "radio.example", "http://u:p@h:1", "http://h:0x"] {
            let error = page.set_server(bad).unwrap_err();
            assert!(!error.to_string().is_empty(), "{bad}");
            assert!(!error.to_string().contains("u:p"), "{error}");
        }
        assert!(page.set_mount("no-slash").is_err());
        assert!(page.set_username("a:b").is_err());
        assert!(page.set_password("x\r\nIce: 1").is_err());
        assert!(page.set_name("x\ny").is_err());
        assert!(page.set_bitrate_kbps(8).is_err());
        assert!(page.set_certificate_file("relative.pem").is_err());
        assert!(page.set_bitrate_kbps(10_000).is_err());
        assert!(host.0.is_empty());
        assert_eq!(prefs.broadcast, BroadcastPrefs::default());
    }
}
