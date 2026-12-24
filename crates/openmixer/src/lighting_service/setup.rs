//! The one write to the device's config, and where its outcome goes. Only the newest request may
//! report, so a slow answer for an earlier one, or for a host since changed, is dropped.

use super::{device, LightingSetupState, Shared};
use om_core::sync::LockExt;
use om_lighting::WledClient;
use std::sync::atomic::Ordering::Relaxed;

#[derive(Default)]
pub(super) struct Setup {
    ticket: u64,
    pub state: LightingSetupState,
    /// Why the newest request failed; it outlives the frame loop's own errors.
    pub error: Option<String>,
}

/// A checked request, ready to be sent.
pub(super) struct Request {
    host: String,
    sync_port: u16,
    pub ticket: u64,
}

impl Setup {
    fn set(&mut self, state: LightingSetupState, error: Option<String>) {
        (self.state, self.error) = (state, error);
    }

    // False for a superseded request, which has nothing to report.
    fn finish(&mut self, ticket: u64, outcome: Result<(), &String>) -> bool {
        if ticket != self.ticket {
            return false;
        }
        match outcome {
            Ok(()) => self.set(LightingSetupState::Succeeded, None),
            Err(error) => self.set(LightingSetupState::Failed, Some(error.clone())),
        }
        true
    }
}

impl Shared {
    /// Checks the stored host and supersedes earlier requests. Touches no network.
    pub(super) fn new_setup(&self) -> Result<Request, String> {
        let (host, sync_port) = {
            let prefs = self.prefs.lock_unpoisoned();
            (prefs.host.trim().to_owned(), prefs.sync_port)
        };
        device::check_host(&host)?;
        let ticket = {
            let mut setup = self.setup.lock_unpoisoned();
            setup.ticket += 1;
            setup.set(LightingSetupState::Running, None);
            setup.ticket
        };
        self.status.lock_unpoisoned().last_error = None;
        Ok(Request {
            host,
            sync_port,
            ticket,
        })
    }

    /// Drops the last setup outcome and any result still on its way.
    pub(super) fn forget_setup(&self) {
        let mut setup = self.setup.lock_unpoisoned();
        setup.ticket += 1;
        setup.set(LightingSetupState::Idle, None);
    }

    /// The device listens after all (say, it was set up by hand), so an old failure is stale.
    pub(super) fn forget_setup_failure(&self) {
        let mut setup = self.setup.lock_unpoisoned();
        if setup.state == LightingSetupState::Failed {
            setup.set(LightingSetupState::Idle, None);
        }
    }

    pub(super) fn finish_setup(&self, ticket: u64, outcome: Result<(), &String>) {
        self.setup.lock_unpoisoned().finish(ticket, outcome);
    }

    /// Writes the device's config, reads it back and records the outcome. Blocks for the HTTP
    /// requests.
    pub(super) fn run_setup(&self, request: &Request) -> Result<(), String> {
        let client = WledClient::new();
        let written = client
            .setup_audio_sync(&request.host, request.sync_port)
            .map_err(|error| error.to_string());
        let probe = written.map(|()| {
            self.refresh.fetch_add(1, Relaxed);
            client
                .probe(&request.host, request.sync_port)
                .map_err(|error| error.to_string())
        });
        let outcome = match &probe {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => Err(format!(
                "audio sync was saved, but the device could not be read back: {error}"
            )),
            Err(error) => Err(error.clone()),
        };
        // Held while the status is filled in, so that a reader sees both or neither.
        let mut setup = self.setup.lock_unpoisoned();
        if setup.finish(request.ticket, outcome.as_ref().map(drop)) {
            if let Ok(probe) = &probe {
                device::apply_probe(&mut self.status.lock_unpoisoned(), probe);
            }
        }
        outcome
    }
}
