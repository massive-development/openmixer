//! Where secrets are kept: the OS keychain (Secret Service, macOS Keychain, Windows Credential
//! Manager), or memory for demo runs and tests. No value is ever logged or put in an error.
//!
//! Keychain calls can block (D-Bus, a locked keyring), so callers run them off the UI threads.

use om_core::sync::LockExt;
use std::collections::HashMap;
use std::sync::Mutex;

pub trait SecretStore: Send + Sync {
    /// `Ok(None)` when nothing is stored under `key`.
    fn load(&self, key: &str) -> Result<Option<String>, String>;
    fn save(&self, key: &str, value: &str) -> Result<(), String>;
    /// Deleting what is not there succeeds.
    fn delete(&self, key: &str) -> Result<(), String>;
}

/// The OS keychain; `key` is the account under the `openmixer` service.
pub struct KeyringStore {
    service: &'static str,
}

impl Default for KeyringStore {
    fn default() -> Self {
        Self {
            service: "openmixer",
        }
    }
}

impl KeyringStore {
    fn entry(&self, key: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(self.service, key).map_err(describe)
    }
}

/// A plain reason for the page; the raw keyring error names its internals, not what to do.
fn describe(error: keyring::Error) -> String {
    match error {
        keyring::Error::NoDefaultStore => {
            "system keychain unavailable (no Secret Service keyring answers)".to_owned()
        }
        keyring::Error::NoStorageAccess(error) | keyring::Error::PlatformFailure(error) => {
            format!("system keychain unavailable ({error})")
        }
        other => format!("system keychain error ({other})"),
    }
}

impl SecretStore for KeyringStore {
    fn load(&self, key: &str) -> Result<Option<String>, String> {
        match self.entry(key)?.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(describe(error)),
        }
    }

    fn save(&self, key: &str, value: &str) -> Result<(), String> {
        self.entry(key)?.set_password(value).map_err(describe)
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(describe(error)),
        }
    }
}

/// Keeps secrets for this run only.
#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<String, String>>);

impl SecretStore for MemoryStore {
    fn load(&self, key: &str) -> Result<Option<String>, String> {
        Ok(self.0.lock_unpoisoned().get(key).cloned())
    }

    fn save(&self, key: &str, value: &str) -> Result<(), String> {
        let mut values = self.0.lock_unpoisoned();
        values.insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), String> {
        self.0.lock_unpoisoned().remove(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_saves_loads_and_deletes() {
        let store = MemoryStore::default();
        assert_eq!(store.load("k"), Ok(None));
        store.save("k", "v").unwrap();
        assert_eq!(store.load("k"), Ok(Some("v".to_owned())));
        store.delete("k").unwrap();
        store.delete("k").unwrap();
        assert_eq!(store.load("k"), Ok(None));
    }

    #[test]
    fn keychain_errors_read_plainly() {
        let message = describe(keyring::Error::NoDefaultStore);
        assert!(message.contains("keychain"), "{message}");
        assert!(!message.contains("No default store"), "{message}");
    }
}
