//! Searching for devices, only when asked: one short mDNS browse on its own thread.

use super::{LightingService, Shared};
use om_core::sync::LockExt;
use om_lighting::{discover, DiscoveredDevice, DISCOVERY_WINDOW};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiscoveryState {
    /// Never asked.
    #[default]
    Idle,
    Searching,
    Done,
    /// The search could not run; `error` says why.
    Failed,
}

/// The last search.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LightingDiscovery {
    pub state: DiscoveryState,
    pub devices: Vec<DiscoveredDevice>,
    pub error: Option<String>,
}

pub(super) type Finder = Arc<dyn Fn() -> Result<Vec<DiscoveredDevice>, String> + Send + Sync>;

pub(super) fn mdns_finder() -> Finder {
    Arc::new(|| discover(DISCOVERY_WINDOW).map_err(|error| error.to_string()))
}

impl LightingService {
    /// Starts a search without waiting for it; [`Self::status`] tells. Does nothing while one runs.
    /// Allowed while lighting is off: it is the user asking.
    pub fn start_discovery(&self) {
        {
            let mut found = self.shared.discovery.lock_unpoisoned();
            if found.state == DiscoveryState::Searching {
                return;
            }
            *found = LightingDiscovery {
                state: DiscoveryState::Searching,
                ..LightingDiscovery::default()
            };
        }
        let shared = Arc::clone(&self.shared);
        let spawned = std::thread::Builder::new()
            .name("om-lighting-discovery".into())
            .spawn(move || shared.search());
        if let Err(error) = spawned {
            self.shared.finish_search(Err(error.to_string()));
        }
    }
}

impl Shared {
    fn search(&self) {
        let finder = Arc::clone(&self.finder.lock_unpoisoned());
        self.finish_search(finder());
    }

    fn finish_search(&self, outcome: Result<Vec<DiscoveredDevice>, String>) {
        let mut found = self.discovery.lock_unpoisoned();
        *found = match outcome {
            Ok(devices) => LightingDiscovery {
                state: DiscoveryState::Done,
                devices,
                error: None,
            },
            Err(error) => {
                tracing::warn!(%error, "lighting device search");
                LightingDiscovery {
                    state: DiscoveryState::Failed,
                    devices: Vec::new(),
                    error: Some(error),
                }
            }
        };
    }
}
