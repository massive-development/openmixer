//! The header's On air button as a view-model: what it says and shows while the live broadcast is
//! off, connecting, on air or failed. Pure: no drawing and no service calls. The window draws it
//! and sends `broadcast.toggle` on a click.

use crate::record_bar::{dropped_text, elapsed_text, size_text};
use om_core::BroadcastSnapshot;

/// What the button shows.
#[derive(Debug, Clone, PartialEq)]
pub struct BroadcastBar {
    pub live: bool,
    pub connecting: bool,
    /// The connection dropped and is being set up again.
    pub reconnecting: bool,
    /// The sender stopped itself.
    pub failed: bool,
    /// `Go live`, `Connecting`, `Reconnecting`, `Live 01:15` or `Failed`.
    pub label: String,
    /// `12.3 MB` sent to the server.
    pub sent: String,
    /// `128 kbit/s`; empty before the first broadcast.
    pub bitrate: String,
    /// `no audio, sending silence` or `12 frames dropped`; empty when all is well.
    pub warning: String,
    /// Why the last start or broadcast failed; empty when nothing did.
    pub error: String,
}

impl BroadcastBar {
    pub fn new(snapshot: &BroadcastSnapshot, error: &str) -> Self {
        let label = if snapshot.failed {
            "Failed".to_owned()
        } else if snapshot.live {
            format!("Live {}", elapsed_text(snapshot.elapsed_s))
        } else if snapshot.reconnecting {
            "Reconnecting".to_owned()
        } else if snapshot.connecting {
            "Connecting".to_owned()
        } else {
            "Go live".to_owned()
        };
        Self {
            live: snapshot.live,
            connecting: snapshot.connecting,
            reconnecting: snapshot.reconnecting,
            failed: snapshot.failed,
            label,
            sent: size_text(snapshot.bytes),
            bitrate: match snapshot.bitrate_kbps {
                0 => String::new(),
                kbps => format!("{kbps} kbit/s"),
            },
            warning: warning(snapshot),
            error: error.to_owned(),
        }
    }
}

fn warning(snapshot: &BroadcastSnapshot) -> String {
    let silent = snapshot
        .no_audio
        .then(|| "no audio, sending silence".to_owned());
    let parts: Vec<String> = silent
        .into_iter()
        .chain(Some(dropped_text(snapshot.dropped_frames)).filter(|t| !t.is_empty()))
        .collect();
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_follow_the_state() {
        let off = BroadcastBar::new(&BroadcastSnapshot::default(), "");
        assert_eq!((off.label.as_str(), off.bitrate.as_str()), ("Go live", ""));
        let connecting = BroadcastSnapshot {
            connecting: true,
            ..Default::default()
        };
        assert_eq!(BroadcastBar::new(&connecting, "").label, "Connecting");
        let dropped = BroadcastSnapshot {
            connecting: true,
            reconnecting: true,
            ..Default::default()
        };
        assert_eq!(BroadcastBar::new(&dropped, "").label, "Reconnecting");
        let live = BroadcastSnapshot {
            live: true,
            elapsed_s: 75.4,
            bytes: 1_250_000,
            dropped_frames: 2,
            bitrate_kbps: 128,
            ..Default::default()
        };
        let bar = BroadcastBar::new(&live, "");
        assert_eq!(bar.label, "Live 01:15");
        assert_eq!(
            (bar.sent.as_str(), bar.bitrate.as_str()),
            ("1.2 MB", "128 kbit/s")
        );
        assert_eq!(bar.warning, "2 frames dropped");
        let silent = BroadcastSnapshot {
            no_audio: true,
            ..live
        };
        assert_eq!(
            BroadcastBar::new(&silent, "").warning,
            "no audio, sending silence, 2 frames dropped"
        );
        let failed = BroadcastSnapshot {
            failed: true,
            ..Default::default()
        };
        let bar = BroadcastBar::new(&failed, "the server rejected the stream");
        assert_eq!(bar.label, "Failed");
        assert_eq!(bar.error, "the server rejected the stream");
    }
}
