//! What happens as the main window goes. Its Settings overlay holds the Disarm button, so the laser
//! stops first; the plugin windows close with it, or they would keep the app alive with nothing to
//! disarm from.

use tauri::{AppHandle, Manager, RunEvent, Runtime, WindowEvent};

/// The window the front end runs in (`tauri.conf.json`).
const MAIN_LABEL: &str = "main";
/// What every plugin window's label starts with (`plugin_window`).
pub(crate) const PLUGIN_PREFIX: &str = "plugin-";

/// Runs `stop` and closes the plugin windows when the main window or the app is going. `stop` may
/// run several times.
pub(crate) fn on_run_event<R: Runtime>(app: &AppHandle<R>, event: &RunEvent, stop: impl Fn()) {
    match event {
        RunEvent::WindowEvent { label, event, .. } if label == MAIN_LABEL && ends(event) => {
            stop();
            close_plugin_windows(app);
        }
        // An exit asked for while windows are still open.
        RunEvent::ExitRequested { .. } => {
            stop();
            close_plugin_windows(app);
        }
        RunEvent::Exit => stop(),
        _ => {}
    }
}

fn ends(event: &WindowEvent) -> bool {
    matches!(
        event,
        WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed
    )
}

/// Closed, not destroyed: the close request lets the plugin take its window out first.
fn close_plugin_windows<R: Runtime>(app: &AppHandle<R>) {
    for (label, window) in app.webview_windows() {
        if label.starts_with(PLUGIN_PREFIX) {
            if let Err(error) = window.close() {
                tracing::warn!(%error, "closing a plugin window");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tauri::test::{mock_builder, mock_context, noop_assets, MockRuntime};
    use tauri::{App, WebviewWindow, WebviewWindowBuilder};

    /// Longer than the mock loop needs for the two or three events of a close.
    const PATIENCE: Duration = Duration::from_secs(10);

    fn window(app: &App<MockRuntime>, label: &str) -> WebviewWindow<MockRuntime> {
        WebviewWindowBuilder::new(app, label, Default::default())
            .build()
            .unwrap()
    }

    fn mock_app() -> App<MockRuntime> {
        mock_builder().build(mock_context(noop_assets())).unwrap()
    }

    /// Runs `app` with the real handler while `drive` acts from another thread. Returns how often
    /// the outputs were stopped, and whether the loop had to be ended by force.
    fn run(
        app: App<MockRuntime>,
        drive: impl FnOnce(&AtomicUsize) + Send + 'static,
    ) -> (usize, bool) {
        let stops = Arc::new(AtomicUsize::new(0));
        let hung = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let windows: Vec<_> = app.webview_windows().into_values().collect();
        let (seen, over, forced) = (Arc::clone(&stops), Arc::clone(&done), Arc::clone(&hung));
        let driver = std::thread::spawn(move || {
            // The mock drops messages sent before its loop runs.
            std::thread::sleep(Duration::from_millis(200));
            drive(&seen);
            let asked = Instant::now();
            while !over.load(Ordering::Acquire) {
                if asked.elapsed() > PATIENCE {
                    forced.store(true, Ordering::Release);
                    windows.iter().for_each(|w| drop(w.destroy()));
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let count = Arc::clone(&stops);
        app.run_return(move |app, event| {
            on_run_event(app, &event, || {
                count.fetch_add(1, Ordering::Release);
            });
        });
        done.store(true, Ordering::Release);
        driver.join().unwrap();
        (stops.load(Ordering::Acquire), hung.load(Ordering::Acquire))
    }

    #[test]
    fn closing_the_main_window_stops_the_outputs_and_ends_the_app_past_a_plugin_window() {
        let app = mock_app();
        let main = window(&app, MAIN_LABEL);
        window(&app, "plugin-echo");
        let (stops, hung) = run(app, move |_| main.close().unwrap());
        assert!(stops > 0);
        assert!(!hung, "the plugin window kept the app running");
    }

    #[test]
    fn closing_a_plugin_window_leaves_the_outputs_alone() {
        let app = mock_app();
        let main = window(&app, MAIN_LABEL);
        let plugin = window(&app, "plugin-echo");
        let (_, hung) = run(app, move |stops| {
            plugin.close().unwrap();
            // The mock loop takes one message a second.
            std::thread::sleep(Duration::from_millis(2500));
            assert_eq!(stops.load(Ordering::Acquire), 0);
            main.close().unwrap();
        });
        assert!(!hung);
    }
}
