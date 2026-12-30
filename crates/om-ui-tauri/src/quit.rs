//! Leaving the app: a window close that would cut the set asks first, and SIGTERM, SIGINT and
//! logout take the normal exit path instead of killing the process mid-recording.

use crate::header::HeaderSlot;
use om_engine::DjEngine;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, CloseRequestApi, Manager, Runtime, Window};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

/// Set while the question is on screen, so a second close does not stack another.
#[derive(Default)]
pub(crate) struct QuitPrompt(AtomicBool);

/// What closing now would stop.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct AtRisk {
    playing: bool,
    recording: bool,
    on_air: bool,
}

impl AtRisk {
    fn read<R: Runtime>(app: &AppHandle<R>) -> Self {
        let playing = app
            .try_state::<Arc<DjEngine>>()
            .is_some_and(|engine| engine.snapshot().decks.iter().any(|deck| deck.playing));
        let slot = app.try_state::<HeaderSlot>();
        let host = slot.as_ref().and_then(|slot| slot.host().ok());
        Self {
            playing,
            recording: host.is_some_and(|host| host.record().0.recording),
            on_air: host.is_some_and(|host| {
                let bar = host.broadcast().0;
                bar.live || bar.connecting || bar.reconnecting
            }),
        }
    }

    /// The question to ask; `None` when nothing would be cut off.
    fn question(self) -> Option<String> {
        let reasons = [
            (self.playing, "A deck is playing."),
            (self.recording, "A recording is running."),
            (self.on_air, "The broadcast is on air."),
        ];
        let said: Vec<&str> = reasons.iter().filter(|r| r.0).map(|r| r.1).collect();
        (!said.is_empty()).then(|| format!("{} Quitting stops it.", said.join(" ")))
    }
}

/// Holds back a close of the main window while the set would be cut off, and asks.
pub(crate) fn confirm_close<R: Runtime>(window: &Window<R>, api: &CloseRequestApi) {
    let app = window.app_handle();
    let Some(question) = AtRisk::read(app).question() else {
        return;
    };
    api.prevent_close();
    if app.state::<QuitPrompt>().0.swap(true, Ordering::AcqRel) {
        return;
    }
    let closing = window.clone();
    app.dialog()
        .message(question)
        .title("Quit OpenMixer?")
        .kind(MessageDialogKind::Warning)
        .parent(window)
        .buttons(MessageDialogButtons::OkCancelCustom(
            "Quit".to_owned(),
            "Keep playing".to_owned(),
        ))
        .show(move |quit| {
            closing
                .state::<QuitPrompt>()
                .0
                .store(false, Ordering::Release);
            if !quit {
                return;
            }
            if let Err(error) = closing.destroy() {
                tracing::error!(%error, "closing the window");
            }
        });
}

/// Asks the app to exit on SIGTERM, SIGINT, SIGHUP and their Windows equivalents. No question:
/// whoever sent the signal wants the process gone, and the exit still saves the recording.
pub(crate) fn exit_on_signals<R: Runtime>(app: AppHandle<R>) {
    if let Err(error) = ctrlc::set_handler(move || app.exit(0)) {
        tracing::warn!(%error, "a signal will end the app without its shutdown");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_close_asks_only_when_something_would_be_cut_off() {
        assert_eq!(AtRisk::default().question(), None);
        let risk = AtRisk {
            playing: true,
            on_air: true,
            ..AtRisk::default()
        };
        assert_eq!(
            risk.question().as_deref(),
            Some("A deck is playing. The broadcast is on air. Quitting stops it.")
        );
    }
}
