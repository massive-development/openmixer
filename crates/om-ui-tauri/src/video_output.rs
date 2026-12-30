//! The video output window: a second window showing the mixed picture, fullscreen on a chosen
//! display. It only places and feeds the window; the picture comes from the app's video worker.
//!
//! Threads: the commands and the display watcher run off the window's thread. No lock is held
//! across a window call, because window calls wait for the window's thread, which also takes the
//! lock when the window is destroyed.

mod follow;

pub use follow::{Display, Follower, Placement};

use crate::lock;
#[cfg(target_os = "linux")]
use gtk::prelude::{GtkWindowExt, WidgetExt};
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use serde::Serialize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::window::Color;
#[cfg(target_os = "linux")]
use tauri::WebviewWindow;
use tauri::{AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindowBuilder};

/// The output window's label; its front end shows the picture and nothing else.
pub const OUTPUT_LABEL: &str = "video-output";
/// How often the connected displays are looked at while the window is open.
const WATCH_EVERY: Duration = Duration::from_secs(1);
/// How often the delivered frame rate is logged.
const RATE_EVERY: Duration = Duration::from_secs(5);
/// Bytes before the pixels in a frame packet: width, height (`u32`) and frame number (`u64`), all
/// little endian.
pub const PACKET_HEADER_LEN: usize = 16;

/// What the window system must do for the output.
pub(crate) trait Screen {
    fn displays(&self) -> Vec<Display>;
    fn create(&self) -> Result<(), String>;
    fn place(&self, placement: &Placement) -> Result<(), String>;
    fn destroy(&self);
    /// The window system places windows itself (Wayland): only fullscreen can name a display.
    fn places_windows_itself(&self) -> bool;
}

/// One display the Settings page offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VideoDisplayDto {
    /// What the stored choice holds.
    pub id: String,
    pub label: String,
}

/// Where the output window stands.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoOutputStatus {
    pub open: bool,
    /// The connected displays.
    pub displays: Vec<VideoDisplayDto>,
    /// The label of the display the window was put on; empty while closed.
    pub display: String,
    pub fullscreen: bool,
    /// The chosen display is not connected, so the window waits on the primary display.
    pub waiting: bool,
    /// The desktop decides where a window goes (Wayland), so a windowed output cannot be put
    /// on a display.
    pub fixed_position: bool,
}

#[derive(Default)]
struct Session {
    follower: Follower,
    /// Tells a watcher of an earlier window to stop.
    generation: u64,
}

#[derive(Default)]
struct State {
    session: Option<Session>,
    opened: u64,
    delivered: Option<(Instant, u32)>,
}

/// The output window's state; the app manages one.
#[derive(Default)]
pub struct VideoOutput {
    state: Mutex<State>,
}

impl VideoOutput {
    /// Opens the window and puts it where `wanted` says, or just moves an open one. Returns the
    /// generation to watch when a window was created.
    pub(crate) fn open(
        &self,
        screen: &dyn Screen,
        wanted: &str,
        fullscreen: bool,
    ) -> Result<Option<u64>, String> {
        let created = if lock(&self.state).session.is_some() {
            None
        } else {
            screen.create()?;
            let mut state = lock(&self.state);
            state.opened += 1;
            let generation = state.opened;
            state.session = Some(Session {
                follower: Follower::default(),
                generation,
            });
            Some(generation)
        };
        self.apply(screen, wanted, fullscreen)?;
        Ok(created)
    }

    /// Moves an open window to match new settings; nothing while closed.
    pub(crate) fn apply(
        &self,
        screen: &dyn Screen,
        wanted: &str,
        fullscreen: bool,
    ) -> Result<(), String> {
        let displays = screen.displays();
        let placement = lock(&self.state)
            .session
            .as_mut()
            .and_then(|s| s.follower.choose(wanted, fullscreen, &displays));
        placement.map_or(Ok(()), |p| screen.place(&p))
    }

    /// Looks at the displays once; `false` when the window of `generation` is gone.
    pub(crate) fn poll(&self, screen: &dyn Screen, generation: u64) -> bool {
        let displays = screen.displays();
        let placement = {
            let mut state = lock(&self.state);
            let Some(session) = state
                .session
                .as_mut()
                .filter(|s| s.generation == generation)
            else {
                return false;
            };
            session.follower.displays_changed(&displays)
        };
        if let Some(placement) = placement {
            tracing::info!(
                display = placement.display.id,
                fullscreen = placement.fullscreen,
                "displays changed; moving the video output"
            );
            if let Err(error) = screen.place(&placement) {
                tracing::warn!(%error, "video output");
            }
        }
        true
    }

    pub(crate) fn close(&self, screen: &dyn Screen) {
        screen.destroy();
        self.closed();
    }

    /// The window is gone, however it went.
    pub(crate) fn closed(&self) {
        let mut state = lock(&self.state);
        state.session = None;
        state.delivered = None;
    }

    /// The output window is up.
    pub(crate) fn is_open(&self) -> bool {
        lock(&self.state).session.is_some()
    }

    pub(crate) fn status(&self, screen: &dyn Screen) -> VideoOutputStatus {
        let displays = screen.displays();
        let state = lock(&self.state);
        let follower = state.session.as_ref().map(|s| &s.follower);
        let placed = follower.and_then(Follower::placed);
        VideoOutputStatus {
            open: follower.is_some(),
            display: placed.map_or_else(String::new, |p| label(&p.display)),
            fullscreen: placed.is_some_and(|p| p.fullscreen),
            waiting: follower.is_some_and(Follower::waiting),
            fixed_position: screen.places_windows_itself(),
            displays: displays
                .iter()
                .map(|d| VideoDisplayDto {
                    id: d.id.clone(),
                    label: label(d),
                })
                .collect(),
        }
    }

    /// Counts a new picture handed to the window, and logs the rate now and then.
    pub(crate) fn delivered(&self) {
        let mut state = lock(&self.state);
        let (since, frames) = state.delivered.get_or_insert((Instant::now(), 0));
        *frames += 1;
        let elapsed = since.elapsed();
        if elapsed >= RATE_EVERY {
            let fps = f64::from(*frames) / elapsed.as_secs_f64();
            tracing::debug!(fps, "video output frames delivered");
            state.delivered = Some((Instant::now(), 0));
        }
    }
}

fn label(display: &Display) -> String {
    let primary = if display.primary { ", primary" } else { "" };
    format!(
        "{} ({}×{}{primary})",
        display.name, display.width, display.height
    )
}

/// A frame packet for the output window: the header and the pixels, RGBA (4 bytes a pixel) or
/// I420 (1.5 bytes), told apart by length. Empty when the window
/// already has frame `after`; a zero header (no picture) while there is no frame.
pub fn video_packet(frame: Option<(u32, u32, u64, &[u8])>, after: u64) -> Vec<u8> {
    let Some((width, height, number, pixels)) = frame else {
        return if after == 0 {
            Vec::new()
        } else {
            vec![0; PACKET_HEADER_LEN]
        };
    };
    if number == after {
        return Vec::new();
    }
    let mut packet = Vec::with_capacity(PACKET_HEADER_LEN + pixels.len());
    packet.extend_from_slice(&width.to_le_bytes());
    packet.extend_from_slice(&height.to_le_bytes());
    packet.extend_from_slice(&number.to_le_bytes());
    packet.extend_from_slice(pixels);
    packet
}

/// The real window system, through Tauri.
pub(crate) struct TauriScreen(pub AppHandle);

impl Screen for TauriScreen {
    fn displays(&self) -> Vec<Display> {
        let primary = self.0.primary_monitor().ok().flatten();
        let monitors = self.0.available_monitors().unwrap_or_else(|error| {
            tracing::debug!(%error, "displays");
            Vec::new()
        });
        monitors
            .iter()
            .enumerate()
            .map(|(i, monitor)| {
                let name = monitor
                    .name()
                    .cloned()
                    .unwrap_or_else(|| format!("Display {}", i + 1));
                let (at, size) = (monitor.position(), monitor.size());
                let is_primary = primary.as_ref().is_some_and(|p| p.position() == at);
                Display::new(&name, at.x, at.y, size.width, size.height, is_primary)
            })
            .collect()
    }

    fn create(&self) -> Result<(), String> {
        WebviewWindowBuilder::new(&self.0, OUTPUT_LABEL, WebviewUrl::App("index.html".into()))
            .title("OpenMixer video output")
            .inner_size(640.0, 360.0)
            // The DJ's keys keep going to the main window.
            .focused(false)
            // Black before the page draws: a projector must not flash white.
            .background_color(Color(0, 0, 0, 255))
            .build()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn place(&self, placement: &Placement) -> Result<(), String> {
        let Some(window) = self.0.get_webview_window(OUTPUT_LABEL) else {
            return Ok(());
        };
        let at = &placement.display;
        let text = |e: tauri::Error| e.to_string();
        // Wayland ignores a window's position, so GTK is told which monitor to fill.
        #[cfg(target_os = "linux")]
        if placement.fullscreen {
            if let Some(monitor) = self.displays().iter().position(|d| d.id == at.id) {
                return fill_monitor(&window, at, monitor).map_err(text);
            }
        }
        // A fullscreen window cannot be moved between displays.
        window.set_fullscreen(false).map_err(text)?;
        let (width, height) = if placement.fullscreen {
            (at.width, at.height)
        } else {
            (at.width / 2, at.height / 2)
        };
        window
            .set_position(PhysicalPosition::new(at.x, at.y))
            .map_err(text)?;
        window
            .set_size(PhysicalSize::new(width, height))
            .map_err(text)?;
        if placement.fullscreen {
            window.set_fullscreen(true).map_err(text)?;
        }
        Ok(())
    }

    fn places_windows_itself(&self) -> bool {
        self.0
            .display_handle()
            .is_ok_and(|h| matches!(h.as_raw(), RawDisplayHandle::Wayland(_)))
    }

    fn destroy(&self) {
        if let Some(window) = self.0.get_webview_window(OUTPUT_LABEL) {
            if let Err(error) = window.destroy() {
                tracing::warn!(%error, "closing the video output");
            }
        }
    }
}

/// Puts `window` fullscreen on GDK monitor number `monitor` (the order Tauri lists them in).
/// Every step is one GTK call on the window's thread: mixed with Tauri's queued requests, a late
/// one could undo the fullscreen.
#[cfg(target_os = "linux")]
fn fill_monitor(window: &WebviewWindow, at: &Display, monitor: usize) -> tauri::Result<()> {
    let target = window.clone();
    let (x, y) = (at.x, at.y);
    let whole = |n: u32| i32::try_from(n).unwrap_or(i32::MAX);
    let (width, height) = (whole(at.width), whole(at.height));
    window.run_on_main_thread(move || {
        let Ok(gtk) = target.gtk_window() else {
            tracing::warn!("video output: no GTK window to make fullscreen");
            return;
        };
        let (Some(screen), Ok(monitor)) = (WidgetExt::screen(&gtk), i32::try_from(monitor)) else {
            return;
        };
        // GTK counts in logical pixels, the displays in physical ones.
        let scale = gtk.scale_factor().max(1);
        // A fullscreen window cannot be moved between displays. The move and size cover the
        // display where no window manager honours fullscreen (both ignored on Wayland).
        gtk.unfullscreen();
        gtk.move_(x / scale, y / scale);
        gtk.resize(width / scale, height / scale);
        gtk.fullscreen_on_monitor(&screen, monitor);
    })
}

/// Opens the window (or moves the open one) and starts watching the displays for it.
pub(crate) fn open(app: &AppHandle, wanted: &str, fullscreen: bool) -> Result<(), String> {
    let output = Arc::clone(&app.state::<Arc<VideoOutput>>());
    let screen = TauriScreen(app.clone());
    let Some(generation) = output.open(&screen, wanted, fullscreen)? else {
        return Ok(());
    };
    std::thread::Builder::new()
        .name("video-output-watch".into())
        .spawn(move || {
            while output.poll(&screen, generation) {
                std::thread::sleep(WATCH_EVERY);
            }
        })
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests;
