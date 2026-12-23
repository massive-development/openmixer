//! The Connector section: whether the local connector runs, where it listens, how many clients it
//! takes and its access token. Each accepted edit is stored in the `connector` preferences section
//! and pushed to the app through [`ConnectorHost`].

use super::{set_if_changed, SettingsError, SettingsResult};
use crate::preferences::{
    check_connector_field, ConnectorPrefs, Preferences, MAX_CONNECTOR_CLIENTS,
};
use om_connector::generate_token;

/// What the Connector section needs from the app.
pub trait ConnectorHost {
    /// Pushes the stored settings; a running server restarts when they differ.
    fn apply(&mut self, prefs: &ConnectorPrefs);
    /// Starts or stops the server now. The stored value may already say so while a controller has
    /// switched the running server the other way.
    fn set_enabled(&mut self, on: bool);
}

pub struct ConnectorSettingsPage<'a> {
    prefs: &'a mut Preferences,
    host: &'a mut dyn ConnectorHost,
}

impl<'a> ConnectorSettingsPage<'a> {
    pub fn new(prefs: &'a mut Preferences, host: &'a mut dyn ConnectorHost) -> Self {
        Self { prefs, host }
    }

    pub fn settings(&self) -> &ConnectorPrefs {
        &self.prefs.connector
    }

    /// True when the stored value changed; the server follows either way.
    pub fn set_enabled(&mut self, on: bool) -> SettingsResult<bool> {
        let changed = self.edit(|c| set_if_changed(&mut c.enabled, on))?;
        self.host.set_enabled(on);
        Ok(changed)
    }

    /// An IP address or a host name.
    pub fn set_host(&mut self, host: &str) -> SettingsResult<bool> {
        let host = host.trim();
        check_connector_field(|c| c.host = host.to_owned()).map_err(SettingsError::Connector)?;
        self.edit(|c| set_if_changed(&mut c.host, host.to_owned()))
    }

    pub fn set_port(&mut self, port: u32) -> SettingsResult<bool> {
        let port = u16::try_from(port)
            .ok()
            .filter(|p| *p > 0)
            .ok_or(SettingsError::InvalidValue { field: "port" })?;
        self.edit(|c| set_if_changed(&mut c.port, port))
    }

    pub fn set_max_clients(&mut self, clients: u32) -> SettingsResult<bool> {
        if !(1..=MAX_CONNECTOR_CLIENTS).contains(&clients) {
            return Err(SettingsError::InvalidValue {
                field: "client limit",
            });
        }
        self.edit(|c| set_if_changed(&mut c.max_clients, clients))
    }

    /// A new token; programs using the old one are shut out.
    pub fn rotate_token(&mut self) -> SettingsResult<bool> {
        let token = generate_token().map_err(|e| SettingsError::Connector(e.to_string()))?;
        self.edit(|c| set_if_changed(&mut c.token, token))
    }

    fn edit(&mut self, f: impl FnOnce(&mut ConnectorPrefs) -> bool) -> SettingsResult<bool> {
        let changed = f(&mut self.prefs.connector);
        if changed {
            self.host.apply(&self.prefs.connector);
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Host {
        applied: Vec<ConnectorPrefs>,
        switched: Vec<bool>,
    }

    impl ConnectorHost for Host {
        fn apply(&mut self, prefs: &ConnectorPrefs) {
            self.applied.push(prefs.clone());
        }

        fn set_enabled(&mut self, on: bool) {
            self.switched.push(on);
        }
    }

    #[test]
    fn edits_store_and_apply_only_on_change() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = ConnectorSettingsPage::new(&mut prefs, &mut host);
        assert!(page.set_host(" 0.0.0.0 ").unwrap());
        assert!(!page.set_host("0.0.0.0").unwrap());
        assert!(page.set_port(65_535).unwrap());
        assert!(page.set_max_clients(MAX_CONNECTOR_CLIENTS).unwrap());
        assert!(page.set_enabled(true).unwrap());
        // Asked again, the server is still told: a controller may have switched it off.
        assert!(!page.set_enabled(true).unwrap());
        assert_eq!(host.applied.len(), 4);
        assert_eq!(host.switched, [true, true]);
        assert_eq!(prefs.connector.host, "0.0.0.0");
        assert_eq!(prefs.connector.port, 65_535);
        assert!(prefs.connector.enabled);
    }

    #[test]
    fn values_the_server_would_refuse_change_nothing() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = ConnectorSettingsPage::new(&mut prefs, &mut host);
        for bad in ["", "  ", "not a host", "http://x", "a/b"] {
            let error = page.set_host(bad).unwrap_err();
            assert!(!error.to_string().is_empty(), "{bad}");
        }
        for bad in [0, 65_536, u32::MAX] {
            assert!(page.set_port(bad).is_err(), "{bad}");
        }
        for bad in [0, MAX_CONNECTOR_CLIENTS + 1] {
            assert!(page.set_max_clients(bad).is_err(), "{bad}");
        }
        assert_eq!(prefs.connector, ConnectorPrefs::default());
        assert!(host.applied.is_empty() && host.switched.is_empty());
    }

    #[test]
    fn rotating_makes_a_new_valid_token_each_time() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = ConnectorSettingsPage::new(&mut prefs, &mut host);
        assert!(page.rotate_token().unwrap());
        let first = page.settings().token.clone();
        assert!(page.rotate_token().unwrap());
        assert_ne!(page.settings().token, first);
        assert!(check_connector_field(|c| c.token = first).is_ok());
        assert_eq!(host.applied.len(), 2);
    }
}
