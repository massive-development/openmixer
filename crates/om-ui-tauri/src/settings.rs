//! The settings page's seam: what the window asks of the app and what it shows. The binary owns
//! the preferences, the output device and the subsystems, so it implements [`SettingsHost`]; this
//! crate only carries the page's data to the front end and one change back.

mod laser;
mod timecode;
pub use laser::{LaserChange, LaserPage, LaserPhaseDto, LaserStatusDto};
pub use timecode::{TimecodeChange, TimecodeDeck, TimecodePage, TimecodePort, TimecodeStatusDto};
mod link;
mod outputs;

use crate::devices::DevicesHost;
pub use link::{LinkChange, LinkPage, LinkStatusDto};
use om_lighting::{LightingMode, LightingPattern};
use om_ui::preferences::AutomixPrefs;
pub use outputs::{DmxChange, DmxLimits, DmxPage, OscChange, OscLimits, OscPage, OutputStatus};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::sync::{mpsc, Arc};
use tauri::AppHandle;

/// Frames and the output window's settings. The [`SettingsHost`] lives on the window's thread
/// only, so anything an `async` command reads comes through here.
pub trait VideoFeed: Send + Sync {
    /// The latest mixed frame for the preview; none while video is off or before the first one.
    /// Scaling and encoding take milliseconds.
    fn preview(&self) -> Option<VideoFrameDto>;

    /// The newest full frame for the output window as a [`crate::video_packet`], empty when the
    /// window already shows frame `after`. With `planar` the window can draw I420, so a large
    /// frame may be sent that way.
    fn output_packet(&self, after: u64, planar: bool) -> Vec<u8>;

    /// The chosen output display (empty is automatic) and whether to cover it.
    fn output_choice(&self) -> (String, bool);
}

/// The feed of the installed host, as app state; none in a run with no settings.
pub(crate) struct VideoFeedSlot(pub Option<Arc<dyn VideoFeed>>);

impl VideoFeedSlot {
    pub(crate) fn get(&self) -> Result<&dyn VideoFeed, String> {
        self.0
            .as_deref()
            .ok_or_else(|| "video is not available here".to_owned())
    }
}

thread_local! {
    static HOST: RefCell<Option<Box<dyn SettingsHost>>> = const { RefCell::new(None) };
}

/// Keeps `host` for this thread's commands. Call on the main thread before the window runs.
pub(crate) fn install(host: Option<Box<dyn SettingsHost>>) {
    HOST.with(|slot| *slot.borrow_mut() = host);
}

/// Drops the host (and what it owns) on this thread once the window has closed.
pub(crate) fn uninstall() {
    install(None);
}

/// Runs `f` on the installed host; an error where there is none (another thread, or a run with
/// no settings).
pub(crate) fn with_host<R>(f: impl FnOnce(&dyn SettingsHost) -> R) -> Result<R, String> {
    HOST.with(|slot| match slot.borrow().as_deref() {
        Some(host) => Ok(f(host)),
        None => Err("settings are not available here".to_owned()),
    })
}

/// [`with_host`] for a command that runs off the main thread, which alone owns the host.
pub(crate) fn with_host_from<R: Send + 'static>(
    app: &AppHandle,
    f: impl FnOnce(&dyn SettingsHost) -> R + Send + 'static,
) -> Result<R, String> {
    let (reply, answer) = mpsc::channel();
    app.run_on_main_thread(move || {
        let _ = reply.send(with_host(f));
    })
    .map_err(|e| e.to_string())?;
    answer
        .recv()
        .map_err(|_| "the window is closing".to_owned())?
}

/// The audio page as the front end draws it: the choices the device offers and the current pick.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioPage {
    /// Audio host kinds (ALSA, JACK, WASAPI, ...); empty on the silent mock.
    pub device_types: Vec<String>,
    pub device_type: String,
    pub devices: Vec<AudioDeviceEntry>,
    /// The `id` of the open device; empty when none is open.
    pub device: String,
    pub sample_rates: Vec<u32>,
    pub sample_rate: u32,
    pub buffer_sizes: Vec<u32>,
    pub buffer_size: u32,
    /// Output pair labels of the open device ("Outputs 1-2", ...).
    pub pairs: Vec<String>,
    pub master_pair: usize,
    /// The headphone cue pair; null for none.
    pub cue_pair: Option<usize>,
    /// The latency and load readout, or why no device runs.
    pub stats: String,
    /// The silent mock is running: no change reaches a sound card.
    pub mock: bool,
}

/// One output to choose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AudioDeviceEntry {
    pub id: String,
    pub label: String,
}

/// One edit of the audio page.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "camelCase")]
pub enum AudioChange {
    DeviceType(String),
    Device(String),
    SampleRate(u32),
    BufferSize(u32),
    MasterPair(usize),
    CuePair(Option<usize>),
}

/// One theme the picker offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThemeChoice {
    pub id: String,
    pub name: String,
}

/// The appearance page: the themes and the density choice (`automatic`, `roomy` or `compact`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AppearancePage {
    pub themes: Vec<ThemeChoice>,
    pub theme: String,
    pub density: String,
}

/// One edit of the appearance page.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "camelCase")]
pub enum AppearanceChange {
    Theme(String),
    Density(String),
}

/// The stems preferences the settings host keeps (the model, licence and cache belong to the
/// stem host on the control thread; see `stems_settings`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StemsPrefsPage {
    /// The cache cap in GB.
    pub max_cache_gb: i32,
    /// The largest cap the page takes.
    pub max_cache_limit: i32,
    /// Prepare stems for tracks analysed after the library opened.
    pub auto_prepare: bool,
    /// Load a track's cached stems with it, when the deck is stopped (from the next start).
    pub auto_load: bool,
    /// Split stems while playing (live stems, ADR 0010); on by default.
    pub live: bool,
    /// The live stems compute device: one of `om_ui::preferences::STEM_DEVICES`.
    pub device: String,
    /// The live stems quality: `auto` or a tier id.
    pub live_tier: String,
}

/// One edit of the stems preferences.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "camelCase")]
pub enum StemsPrefsChange {
    MaxCacheGb(i32),
    AutoPrepare(bool),
    AutoLoad(bool),
    Live(bool),
    Device(String),
    LiveTier(String),
}

/// What an appearance edit leaves the window to apply: the page, the theme's CSS and each deck's
/// lane ink.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppearanceResult {
    pub page: AppearancePage,
    pub css: String,
    pub strip_inks: Vec<crate::StripInkDto>,
}

/// One transition length the Automix page offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LengthChoice {
    pub beats: i32,
    pub label: String,
}

/// Where the automix queue picks from: `library`, `playlist` (with `playlist`) or `search`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueueSource {
    pub kind: String,
    #[serde(default)]
    pub playlist: i64,
}

/// The Automix page: the stored settings and the words for their choices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomixPage {
    /// Automix runs now; not stored, every launch starts with it off.
    pub enabled: bool,
    /// `automix.style` code and the labels in code order.
    pub style: i32,
    pub styles: Vec<String>,
    pub length_beats: i32,
    pub lengths: Vec<LengthChoice>,
    pub queue: QueueSource,
    pub smart: bool,
    /// Largest tempo gap a beat-matched style accepts, in percent.
    pub min_bpm_gap_percent: i32,
    pub max_bpm_gap_percent: i32,
    pub autostart_at_end: bool,
}

/// One edit of the Automix page.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "camelCase")]
pub enum AutomixChange {
    Enabled(bool),
    Style(i32),
    LengthBeats(i32),
    Queue(QueueSource),
    Smart(bool),
    MinBpmGapPercent(i32),
    AutostartAtEnd(bool),
}

/// One recording format the page offers: the stored code and its label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FormatChoice {
    pub id: String,
    pub label: String,
}

/// The Recording page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordPage {
    /// The stored folder; empty means the default.
    pub folder: String,
    /// Where an empty folder records to.
    pub default_folder: String,
    pub format: String,
    pub formats: Vec<FormatChoice>,
    pub stop_on_low_disk: bool,
}

/// One edit of the Recording page.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "camelCase")]
pub enum RecordChange {
    Folder(String),
    Format(String),
    StopOnLowDisk(bool),
}

/// The Broadcast page. The stored password is write-only: it never goes back to the front end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BroadcastPage {
    pub server: String,
    pub mount: String,
    pub username: String,
    pub has_password: bool,
    pub name: String,
    pub description: String,
    pub genre: String,
    pub bitrate_kbps: u32,
    pub certificate_file: String,
    pub bitrates: Vec<u32>,
    /// Why a broadcast cannot start with these settings; empty when it can try.
    pub problem: String,
}

/// One edit of the Broadcast page. `Debug` redacts the password.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "camelCase")]
pub enum BroadcastChange {
    Server(String),
    Mount(String),
    Username(String),
    /// Empty clears the stored password.
    Password(String),
    Name(String),
    Description(String),
    Genre(String),
    CertificateFile(String),
    BitrateKbps(u32),
}

impl std::fmt::Debug for BroadcastChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (field, value) = match self {
            Self::Server(_) => ("Server", "<url>"),
            Self::Password(_) => ("Password", "<redacted>"),
            Self::Mount(v) => ("Mount", v.as_str()),
            Self::Username(v) => ("Username", v.as_str()),
            Self::Name(v) => ("Name", v.as_str()),
            Self::Description(v) => ("Description", v.as_str()),
            Self::Genre(v) => ("Genre", v.as_str()),
            Self::CertificateFile(v) => ("CertificateFile", v.as_str()),
            Self::BitrateKbps(v) => return write!(f, "BitrateKbps({v})"),
        };
        write!(f, "{field}({value:?})")
    }
}

/// The DVS page's settings. `enabled` and `mode` are the ones in force, so a change made by a
/// controller shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DvsPage {
    pub enabled: bool,
    /// `absolute`, `relative`, `internal` or `thru`.
    pub mode: String,
    /// Deck index, 0 to 3.
    pub deck: u8,
    /// Decks the engine has.
    pub decks: u8,
    /// Empty is the system default input.
    pub input_device: String,
    /// Which pair of its inputs: 0 is 1 and 2.
    pub input_pair: u8,
    /// Pairs the setting offers.
    pub input_pairs: u8,
    pub vinyl_length_seconds: u32,
    pub vinyl_min_seconds: u32,
    pub vinyl_max_seconds: u32,
    /// Sample rates the timecode export offers.
    pub export_sample_rates: Vec<u32>,
    pub latency_offset_ms: i32,
    pub latency_min_ms: i32,
    pub latency_max_ms: i32,
}

/// One edit of the DVS page.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "camelCase")]
pub enum DvsChange {
    Enabled(bool),
    Mode(String),
    Deck(u8),
    InputDevice(String),
    InputPair(u8),
    VinylLengthSeconds(u32),
    LatencyOffsetMs(i32),
}

/// One calibration finding with its fix-it sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DvsIssue {
    pub code: String,
    pub hint: String,
}

/// What DVS is doing now.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DvsStatus {
    pub enabled: bool,
    pub mode: String,
    /// The mode as the `dvs.mode` control's value.
    pub mode_value: u8,
    pub deck: u8,
    /// `noSignal`, `stopped`, `unreadable`, `acquiring` or `locked`.
    pub state: String,
    pub locked: bool,
    pub speed: f64,
    pub position_seconds: f64,
    pub remaining_seconds: f64,
    /// The open input device; empty while none is open.
    pub input_device: String,
    /// Why there is no input; empty when fine.
    pub error: String,
    pub issues: Vec<DvsIssue>,
}

/// The Video page's settings. `enabled` is the one in force, so a change made by a controller
/// shows. The bounds come with the page so the front end types none of them.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoPage {
    pub enabled: bool,
    /// Decks A to D.
    pub decks: Vec<VideoDeckPage>,
    pub loop_clips: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// The output window's display id; empty is automatic.
    pub output_display: String,
    pub output_fullscreen: bool,
    pub max_offset_seconds: f64,
    pub min_width: u32,
    pub max_width: u32,
    pub min_height: u32,
    pub max_height: u32,
    pub min_fps: u32,
    pub max_fps: u32,
}

/// One video deck's clip.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoDeckPage {
    /// Empty is no clip.
    pub path: String,
    pub offset_seconds: f64,
}

/// One edit of the Video page; `deck` counts from 0 (deck A). `Reload` reopens the clips and
/// stores nothing.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "camelCase")]
pub enum VideoChange {
    Enabled(bool),
    DeckPath { deck: usize, path: String },
    DeckOffsetSeconds { deck: usize, seconds: f64 },
    LoopClips(bool),
    Width(u32),
    Height(u32),
    Fps(u32),
    OutputDisplay(String),
    OutputFullscreen(bool),
    Reload,
}

/// What one video deck is doing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoDeckStatus {
    pub path: String,
    pub ready: bool,
    /// `empty`, `idle`, `waiting`, `showing`, `ended` or `failed`.
    pub state: String,
    /// Why the clip failed; empty when fine.
    pub error: String,
}

/// What video is doing now.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoStatus {
    pub enabled: bool,
    pub running: bool,
    pub frames_rendered: u64,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Decks A to D.
    pub decks: Vec<VideoDeckStatus>,
    /// Extra help, such as that ffmpeg is missing; empty when there is none.
    pub hint: String,
}

/// The latest mixed frame, for the preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoFrameDto {
    pub width: u32,
    pub height: u32,
    /// Rises with every rendered frame.
    pub frame: u64,
    /// The frame as a PNG, base64 without a `data:` prefix.
    pub png_base64: String,
}

/// The stored scan preferences of the Library page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryPrefsPage {
    pub scan_on_start: bool,
    pub scan_interval_minutes: i32,
    pub max_interval_minutes: i32,
    pub auto_gain: bool,
}

/// One edit of the scan preferences.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "camelCase")]
pub enum LibraryPrefsChange {
    ScanOnStart(bool),
    ScanIntervalMinutes(i32),
    AutoGain(bool),
}

/// One sync mode the Sync page offers: the stored id, its label and what it does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyncModeChoice {
    pub id: String,
    pub label: String,
    pub note: String,
}

/// One event sync can stay on across, and whether it does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeepChoice {
    pub id: String,
    pub label: String,
    pub on: bool,
}

/// The Sync page: the settings in use, which a MIDI map can change too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyncPage {
    pub mode: String,
    pub modes: Vec<SyncModeChoice>,
    pub keep: Vec<KeepChoice>,
}

/// One edit of the Sync page.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "camelCase")]
pub enum SyncChange {
    Mode(String),
    Keep { id: String, on: bool },
}

/// The Connector page. The token is sent so it can be copied into a bot; `Debug` redacts it.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorPage {
    /// The server is switched on (it may still be starting, or have failed to).
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub max_clients: u32,
    pub max_clients_limit: u32,
    /// Empty until the connector first starts.
    pub token: String,
    pub status: ConnectorStatus,
}

impl std::fmt::Debug for ConnectorPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectorPage")
            .field("enabled", &self.enabled)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("max_clients", &self.max_clients)
            .field("token", &"<redacted>")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

/// What the connector is doing, for the page's polling.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorStatus {
    pub enabled: bool,
    pub running: bool,
    /// A start or stop is in progress.
    pub busy: bool,
    /// The listening address; empty when nothing listens.
    pub addr: String,
    /// Listening beyond this machine.
    pub exposed: bool,
    /// Open connections, streams included.
    pub clients: u64,
    pub audio_clients: u64,
    pub video_clients: u64,
    pub audio_drops: u64,
    pub video_drops: u64,
    /// Pages lost by each connected audio client.
    pub client_drops: Vec<u64>,
    pub ring_drops: u64,
    pub uptime_ms: u64,
    /// Why the last start failed; empty when it did not.
    pub last_error: String,
}

/// One edit of the Connector page.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "camelCase")]
pub enum ConnectorChange {
    Enable(bool),
    Host(String),
    Port(u32),
    MaxClients(u32),
    RotateToken,
}

/// The Discord bot page. It never carries the token, only whether one is stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordPage {
    /// The bot is switched on (it may still be starting, or have failed to).
    pub enabled: bool,
    /// The music-rights notice is accepted.
    pub consent: bool,
    pub voice_channel_id: String,
    /// Empty for no "now playing" messages.
    pub announce_channel_id: String,
    pub token_present: bool,
    /// The page that adds the bot to a server; none until a token is stored.
    pub invite_url: Option<String>,
    pub status: DiscordStatus,
}

/// What the Discord bot is doing, for the page's polling.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordStatus {
    pub enabled: bool,
    /// The bot's threads are up.
    pub running: bool,
    /// A start, stop or keychain call is in progress.
    pub busy: bool,
    /// `off`, `starting`, `connecting`, `joining`, `streaming`, `paused`, `waiting`,
    /// `reconnecting`, `error` or `stopped`.
    pub phase: String,
    /// Text for the current phase.
    pub message: String,
    /// Why it last failed; empty when nothing did.
    pub last_error: String,
}

/// One edit of the Discord page. `Debug` redacts the token.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "field", content = "value", rename_all = "camelCase")]
pub enum DiscordChange {
    Enable(bool),
    Consent(bool),
    VoiceChannel(String),
    AnnounceChannel(String),
    SaveToken(String),
    ClearToken,
}

impl std::fmt::Debug for DiscordChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Enable(on) => write!(f, "Enable({on})"),
            Self::Consent(on) => write!(f, "Consent({on})"),
            Self::VoiceChannel(id) => write!(f, "VoiceChannel({id:?})"),
            Self::AnnounceChannel(id) => write!(f, "AnnounceChannel({id:?})"),
            Self::SaveToken(_) => f.write_str("SaveToken(<redacted>)"),
            Self::ClearToken => f.write_str("ClearToken"),
        }
    }
}

/// The Lighting page. No secrets: the device is reached without one.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LightingPage {
    pub enabled: bool,
    pub host: String,
    pub ddp_port: u16,
    pub sync_port: u16,
    pub mode: LightingMode,
    pub pattern: LightingPattern,
    /// 0 takes the count from the device.
    pub led_count: u16,
    pub brightness: u8,
    pub fps: u8,
    pub gamma: f32,
    /// Percent.
    pub sensitivity: u8,
    pub max_flashes: u8,
    pub auto_gain: bool,
    pub sync_multicast: bool,
    pub mirror: bool,
    pub reverse: bool,
    pub manual_spectrum: bool,
    pub band_levels: Vec<u8>,
    /// `#rrggbb`, one per band.
    pub band_colors: Vec<String>,
    pub band_labels: Vec<String>,
    pub limits: LightingLimits,
    pub status: LightingStatus,
}

/// The ranges the page's controls offer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LightingLimits {
    pub max_leds: u16,
    pub min_fps: u8,
    pub max_fps: u8,
    pub min_gamma: f32,
    pub max_gamma: f32,
    pub min_sensitivity: u8,
    pub max_sensitivity: u8,
    pub min_flashes: u8,
    pub max_flashes: u8,
    pub band_count: usize,
}

/// Where the lighting output is in its life.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LightingPhase {
    #[default]
    Stopped,
    Starting,
    Streaming,
    Failed,
}

/// What is being sent; `auto` has resolved to one of these.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LightingEffectiveMode {
    #[default]
    Off,
    WledEffects,
    Pixels,
}

/// How far the last audio sync setup got.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LightingSetup {
    #[default]
    Idle,
    Running,
    Succeeded,
    Failed,
}

/// The last search for devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LightingSearch {
    #[default]
    Idle,
    Searching,
    Done,
    Failed,
}

/// A device that answered the search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LightingFound {
    pub name: String,
    /// What the host setting takes.
    pub host: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LightingDiscovery {
    pub state: LightingSearch,
    pub devices: Vec<LightingFound>,
    pub error: Option<String>,
}

/// What lighting is doing, for the page's polling.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LightingStatus {
    pub phase: LightingPhase,
    pub effective_mode: LightingEffectiveMode,
    pub device_name: String,
    pub firmware: String,
    /// 0 while unknown.
    pub device_leds: u16,
    pub reachable: bool,
    pub audio_sync_ready: bool,
    /// The device is showing a realtime source.
    pub live: bool,
    pub live_mode: String,
    pub live_source: String,
    pub frames_sent: u64,
    pub last_error: Option<String>,
    pub setup: LightingSetup,
    pub band_levels: Vec<u8>,
    pub level: u8,
    pub discovery: LightingDiscovery,
}

/// One edit of the Lighting page.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "field", rename_all = "camelCase", deny_unknown_fields)]
pub enum LightingChange {
    Enable { value: bool },
    Host { value: String },
    DdpPort { value: u32 },
    SyncPort { value: u32 },
    Mode { value: LightingMode },
    Pattern { value: LightingPattern },
    LedCount { value: u32 },
    Brightness { value: u32 },
    Fps { value: u32 },
    Gamma { value: f32 },
    Sensitivity { value: u32 },
    MaxFlashes { value: u32 },
    AutoGain { value: bool },
    SyncMulticast { value: bool },
    Mirror { value: bool },
    Reverse { value: bool },
    ManualSpectrum { value: bool },
    BandLevel { index: usize, value: u32 },
    BandColor { index: usize, value: String },
}

/// What the app offers the settings pages. The app's composition (library, plugins) cannot leave
/// the thread that built it, so a host is not `Send`: [`run`](crate::run) keeps it on the main
/// thread, where Tauri runs the synchronous commands, and nothing else reaches it.
pub trait SettingsHost {
    /// The audio page as it stands.
    fn audio(&self) -> AudioPage;
    /// Applies one edit, saves the preferences and pushes them to the subsystems; the page as it
    /// stands afterwards, or the reason the edit was refused (shown as is).
    fn change_audio(&self, change: AudioChange) -> Result<AudioPage, String>;
    /// The MIDI, mapping and plugins pages; none where the app has no such services.
    fn devices(&self) -> Option<&dyn DevicesHost> {
        None
    }
    /// The appearance page as it stands.
    fn appearance(&self) -> AppearancePage;
    /// Applies one edit (saved, and the theme switched in the composition); the page and the
    /// theme to show, or the reason it was refused.
    fn change_appearance(&self, change: AppearanceChange) -> Result<AppearanceResult, String>;
    /// The window is now `size` logical px: the theme again when that changes the density.
    fn window_resized(&self, _size: (i32, i32)) -> Option<crate::ShellTheme> {
        None
    }
    /// Why the last settings change was not saved to disk, if it was not.
    fn save_notice(&self) -> Option<String> {
        None
    }
    /// The stems preferences as they stand.
    fn stems_prefs(&self) -> StemsPrefsPage;
    /// Applies one edit (saved); the preferences afterwards, or why it was refused.
    fn change_stems_prefs(&self, change: StemsPrefsChange) -> Result<StemsPrefsPage, String>;
    /// The Automix page as it stands.
    fn automix(&self) -> AutomixPage;
    /// The stored Automix settings, for the top bar's strip (it shows the length).
    fn automix_prefs(&self) -> AutomixPrefs;
    /// Applies one edit to the stored settings and the running controller, and saves; the page as
    /// it stands afterwards, or the reason it was refused. The top bar's switch and length chip
    /// use this too, so every part edits one copy of the preferences.
    fn change_automix(&self, change: AutomixChange) -> Result<AutomixPage, String>;
    /// The Recording page as it stands.
    fn record(&self) -> RecordPage;
    /// Applies one edit (saved, and pushed to the recorder for the next recording).
    fn change_record(&self, change: RecordChange) -> Result<RecordPage, String>;
    /// The Broadcast page as it stands.
    fn broadcast(&self) -> BroadcastPage;
    /// Applies one edit (saved, and pushed to the broadcaster for the next broadcast).
    fn change_broadcast(&self, change: BroadcastChange) -> Result<BroadcastPage, String>;
    /// The DVS page as it stands.
    fn dvs(&self) -> DvsPage;
    /// Applies one edit (saved, and applied to the running DVS).
    fn change_dvs(&self, change: DvsChange) -> Result<DvsPage, String>;
    /// The live DVS status; cheap enough to poll.
    fn dvs_status(&self) -> DvsStatus;
    /// Names of the input devices; empty when there are none or on the mock device.
    fn dvs_devices(&self) -> Vec<String>;
    /// The Video page as it stands.
    fn video(&self) -> VideoPage;
    /// Applies one edit (saved, and applied to the running video).
    fn change_video(&self, change: VideoChange) -> Result<VideoPage, String>;
    /// The live video status; cheap enough to poll.
    fn video_status(&self) -> VideoStatus;
    /// The thread-safe side of video, for the commands that must not run on the window's thread.
    fn video_feed(&self) -> Arc<dyn VideoFeed>;

    /// The Connector page as it stands.
    fn connector(&self) -> ConnectorPage;
    /// Applies one edit (saved; a running server follows it).
    fn change_connector(&self, change: ConnectorChange) -> Result<ConnectorPage, String>;
    /// The live connector status; cheap enough to poll.
    fn connector_status(&self) -> ConnectorStatus;
    /// The Discord bot page as it stands.
    fn discord(&self) -> DiscordPage;
    /// Applies one edit (saved; a running bot follows it), or why it was refused.
    fn change_discord(&self, change: DiscordChange) -> Result<DiscordPage, String>;
    /// The live bot status; cheap enough to poll.
    fn discord_status(&self) -> DiscordStatus;
    /// The DMX page as it stands.
    fn dmx(&self) -> DmxPage;
    /// Applies one edit (saved; a running output follows it), or why it was refused.
    fn change_dmx(&self, change: DmxChange) -> Result<DmxPage, String>;
    /// What the DMX output is doing, for the page's polling.
    fn dmx_status(&self) -> OutputStatus;
    /// The OSC page as it stands.
    fn osc(&self) -> OscPage;
    /// Applies one edit (saved; a running output follows it), or why it was refused.
    fn change_osc(&self, change: OscChange) -> Result<OscPage, String>;
    /// What the OSC output is doing, for the page's polling.
    fn osc_status(&self) -> OutputStatus;
    /// The Link page as it stands.
    fn link(&self) -> LinkPage;
    /// Applies one edit (saved; a running output follows it), or why it was refused.
    fn change_link(&self, change: LinkChange) -> Result<LinkPage, String>;
    /// The live Link status, for the page's polling.
    fn link_status(&self) -> LinkStatusDto;
    /// The Lighting page as it stands.
    fn lighting(&self) -> LightingPage;
    /// Applies one edit (saved; running lighting follows it), or why it was refused.
    fn change_lighting(&self, change: LightingChange) -> Result<LightingPage, String>;
    /// The live lighting status; cheap enough to poll.
    fn lighting_status(&self) -> LightingStatus;
    /// Starts writing the device's audio sync config without waiting for it; the status
    /// reports how it went.
    fn setup_lighting_audio_sync(&self) -> Result<LightingStatus, String>;
    /// Starts looking for devices on the network without waiting; the status reports them.
    fn discover_lighting(&self) -> LightingStatus;
    fn timecode(&self) -> TimecodePage;
    fn change_timecode(&self, change: TimecodeChange) -> Result<TimecodePage, String>;
    fn timecode_status(&self) -> TimecodeStatusDto;
    fn laser(&self) -> LaserPage;
    fn change_laser(&self, change: LaserChange) -> Result<LaserPage, String>;
    fn laser_status(&self) -> LaserStatusDto;
    /// The library's scan preferences as they stand.
    fn library_prefs(&self) -> LibraryPrefsPage;
    /// Applies one edit (saved, clamped to what the page allows); the preferences afterwards.
    fn change_library_prefs(&self, change: LibraryPrefsChange) -> LibraryPrefsPage;
    /// The Sync page as it stands.
    fn sync(&self) -> SyncPage;
    /// Applies one edit (saved, and pushed to the engine).
    fn change_sync(&self, change: SyncChange) -> Result<SyncPage, String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connector_change_reads_with_or_without_a_value() {
        let read = |json| serde_json::from_str::<ConnectorChange>(json);
        let c = read(r#"{"field":"rotateToken"}"#).unwrap();
        assert_eq!(c, ConnectorChange::RotateToken);
        let c = read(r#"{"field":"maxClients","value":8}"#).unwrap();
        assert_eq!(c, ConnectorChange::MaxClients(8));
        let c = read(r#"{"field":"enable","value":true}"#).unwrap();
        assert_eq!(c, ConnectorChange::Enable(true));
        assert!(read(r#"{"field":"port","value":-1}"#).is_err());
    }

    #[test]
    fn a_discord_change_reads_and_debug_hides_the_token() {
        let read = |json| serde_json::from_str::<DiscordChange>(json).unwrap();
        for (json, change) in [
            (
                r#"{"field":"enable","value":true}"#,
                DiscordChange::Enable(true),
            ),
            (
                r#"{"field":"consent","value":false}"#,
                DiscordChange::Consent(false),
            ),
            (
                r#"{"field":"voiceChannel","value":"12"}"#,
                DiscordChange::VoiceChannel("12".into()),
            ),
            (
                r#"{"field":"announceChannel","value":""}"#,
                DiscordChange::AnnounceChannel(String::new()),
            ),
            (r#"{"field":"clearToken"}"#, DiscordChange::ClearToken),
        ] {
            assert_eq!(read(json), change);
        }
        let save = read(r#"{"field":"saveToken","value":"secret-token"}"#);
        assert_eq!(save, DiscordChange::SaveToken("secret-token".into()));
        assert!(!format!("{save:?}").contains("secret"));
    }

    #[test]
    fn every_lighting_change_the_page_sends_reads() {
        use LightingChange as C;
        let read = |json: &str| serde_json::from_str::<LightingChange>(json);
        let host = "wled.local".to_owned();
        let mode = LightingMode::WledEffects;
        let pattern = LightingPattern::VuMeter;
        for (field, value, change) in [
            ("enable", "true", C::Enable { value: true }),
            ("host", r#""wled.local""#, C::Host { value: host }),
            ("ddpPort", "4048", C::DdpPort { value: 4048 }),
            ("syncPort", "11988", C::SyncPort { value: 11_988 }),
            ("mode", r#""wledEffects""#, C::Mode { value: mode }),
            ("pattern", r#""vuMeter""#, C::Pattern { value: pattern }),
            ("ledCount", "60", C::LedCount { value: 60 }),
            ("brightness", "160", C::Brightness { value: 160 }),
            ("fps", "40", C::Fps { value: 40 }),
            ("gamma", "2", C::Gamma { value: 2.0 }),
            ("sensitivity", "100", C::Sensitivity { value: 100 }),
            ("maxFlashes", "3", C::MaxFlashes { value: 3 }),
            ("autoGain", "false", C::AutoGain { value: false }),
            ("syncMulticast", "true", C::SyncMulticast { value: true }),
            ("mirror", "true", C::Mirror { value: true }),
            ("reverse", "true", C::Reverse { value: true }),
            ("manualSpectrum", "true", C::ManualSpectrum { value: true }),
        ] {
            let json = format!(r#"{{"field":"{field}","value":{value}}}"#);
            assert_eq!(read(&json).unwrap(), change, "{field}");
        }
        assert_eq!(
            read(r#"{"field":"bandLevel","index":0,"value":128}"#).unwrap(),
            C::BandLevel {
                index: 0,
                value: 128
            }
        );
        assert_eq!(
            read(r##"{"field":"bandColor","index":15,"value":"#00ff00"}"##).unwrap(),
            C::BandColor {
                index: 15,
                value: "#00ff00".into()
            }
        );
        for bad in [
            r#"{"field":"bogus","value":1}"#,
            r#"{"field":"ddpPort","value":-1}"#,
            r#"{"field":"mode","value":"strobe"}"#,
            r#"{"field":"bandLevel","value":1}"#,
            r#"{"field":"enable","value":true,"index":1}"#,
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_lighting_status_is_camel_case() {
        let status = LightingStatus {
            phase: LightingPhase::Streaming,
            effective_mode: LightingEffectiveMode::WledEffects,
            ..LightingStatus::default()
        };
        let json = serde_json::to_value(status).unwrap();
        assert_eq!(json["phase"], "streaming");
        assert_eq!(json["effectiveMode"], "wledEffects");
        assert!(json["lastError"].is_null());
        use LightingSetup as S;
        let setups = [S::Idle, S::Running, S::Succeeded, S::Failed];
        assert_eq!(
            serde_json::to_value(setups).unwrap(),
            serde_json::json!(["idle", "running", "succeeded", "failed"])
        );
        assert_eq!(json["setup"], "idle");
        for key in [
            "deviceName",
            "deviceLeds",
            "audioSyncReady",
            "liveMode",
            "liveSource",
            "framesSent",
            "bandLevels",
            "discovery",
        ] {
            assert!(json.get(key).is_some(), "{key}");
        }
    }

    #[test]
    fn a_change_reads_its_field_and_value() {
        let c: AudioChange =
            serde_json::from_str(r#"{"field":"sampleRate","value":48000}"#).unwrap();
        assert_eq!(c, AudioChange::SampleRate(48_000));
        let c: AudioChange = serde_json::from_str(r#"{"field":"cuePair","value":null}"#).unwrap();
        assert_eq!(c, AudioChange::CuePair(None));
        assert!(serde_json::from_str::<AudioChange>(r#"{"field":"bogus","value":1}"#).is_err());
    }

    #[test]
    fn an_appearance_change_reads_its_field_and_value() {
        let c: AppearanceChange =
            serde_json::from_str(r#"{"field":"density","value":"compact"}"#).unwrap();
        assert_eq!(c, AppearanceChange::Density("compact".into()));
    }

    #[test]
    fn a_stems_change_reads_its_field_and_value() {
        let c: StemsPrefsChange =
            serde_json::from_str(r#"{"field":"maxCacheGb","value":40}"#).unwrap();
        assert_eq!(c, StemsPrefsChange::MaxCacheGb(40));
        let c: StemsPrefsChange =
            serde_json::from_str(r#"{"field":"autoPrepare","value":true}"#).unwrap();
        assert_eq!(c, StemsPrefsChange::AutoPrepare(true));
        let c: StemsPrefsChange =
            serde_json::from_str(r#"{"field":"live","value":false}"#).unwrap();
        assert_eq!(c, StemsPrefsChange::Live(false));
        let c: StemsPrefsChange =
            serde_json::from_str(r#"{"field":"device","value":"cpu"}"#).unwrap();
        assert_eq!(c, StemsPrefsChange::Device("cpu".into()));
        let c: StemsPrefsChange =
            serde_json::from_str(r#"{"field":"liveTier","value":"full"}"#).unwrap();
        assert_eq!(c, StemsPrefsChange::LiveTier("full".into()));
        assert!(
            serde_json::from_str::<StemsPrefsChange>(r#"{"field":"live","value":"yes"}"#).is_err()
        );
        let page = serde_json::to_string(&StemsPrefsPage::default()).unwrap();
        assert!(page.contains("\"liveTier\":\"\"") && page.contains("\"live\":false"));
    }

    #[test]
    fn an_automix_change_reads_its_field_and_value() {
        let c: AutomixChange =
            serde_json::from_str(r#"{"field":"lengthBeats","value":16}"#).unwrap();
        assert_eq!(c, AutomixChange::LengthBeats(16));
        let c: AutomixChange =
            serde_json::from_str(r#"{"field":"queue","value":{"kind":"playlist","playlist":7}}"#)
                .unwrap();
        assert_eq!(
            c,
            AutomixChange::Queue(QueueSource {
                kind: "playlist".into(),
                playlist: 7
            })
        );
        let c: AutomixChange =
            serde_json::from_str(r#"{"field":"queue","value":{"kind":"search"}}"#).unwrap();
        assert!(matches!(c, AutomixChange::Queue(q) if q.playlist == 0));
    }

    #[test]
    fn a_broadcast_change_reads_its_field_and_hides_the_password_in_debug() {
        let c: BroadcastChange =
            serde_json::from_str(r#"{"field":"bitrateKbps","value":192}"#).unwrap();
        assert_eq!(c, BroadcastChange::BitrateKbps(192));
        let c: BroadcastChange =
            serde_json::from_str(r#"{"field":"password","value":"hunter2"}"#).unwrap();
        assert!(!format!("{c:?}").contains("hunter2"));
        assert!(serde_json::from_str::<BroadcastChange>(r#"{"field":"bogus","value":1}"#).is_err());
    }

    #[test]
    fn a_dvs_change_reads_its_field_and_the_status_is_camel_case() {
        let c: DvsChange =
            serde_json::from_str(r#"{"field":"vinylLengthSeconds","value":600}"#).unwrap();
        assert_eq!(c, DvsChange::VinylLengthSeconds(600));
        let c: DvsChange =
            serde_json::from_str(r#"{"field":"inputDevice","value":"Phono"}"#).unwrap();
        assert_eq!(c, DvsChange::InputDevice("Phono".into()));
        assert!(serde_json::from_str::<DvsChange>(r#"{"field":"deck","value":-1}"#).is_err());
        let json = serde_json::to_value(DvsStatus::default()).unwrap();
        for key in ["positionSeconds", "remainingSeconds", "inputDevice"] {
            assert!(json.get(key).is_some(), "{key}");
        }
    }

    #[test]
    fn a_video_change_reads_its_field_and_the_dtos_are_camel_case() {
        let read = |json: &str| serde_json::from_str::<VideoChange>(json);
        assert_eq!(
            read(r#"{"field":"deckOffsetSeconds","value":{"deck":2,"seconds":1.5}}"#).unwrap(),
            VideoChange::DeckOffsetSeconds {
                deck: 2,
                seconds: 1.5
            }
        );
        assert_eq!(
            read(r#"{"field":"deckPath","value":{"deck":1,"path":"/clips/b"}}"#).unwrap(),
            VideoChange::DeckPath {
                deck: 1,
                path: "/clips/b".into()
            }
        );
        assert_eq!(read(r#"{"field":"reload"}"#).unwrap(), VideoChange::Reload);
        assert!(read(r#"{"field":"width","value":-1}"#).is_err());
        let page = serde_json::to_value(VideoPage::default()).unwrap();
        assert_eq!(
            read(r#"{"field":"outputFullscreen","value":true}"#).unwrap(),
            VideoChange::OutputFullscreen(true)
        );
        for key in ["decks", "loopClips", "maxFps", "outputDisplay"] {
            assert!(page.get(key).is_some(), "{key}");
        }
        let deck = serde_json::to_value(VideoDeckPage::default()).unwrap();
        assert!(deck["offsetSeconds"].is_number() && deck["path"].is_string());
        let status = serde_json::to_value(VideoStatus {
            decks: vec![VideoDeckStatus::default()],
            ..VideoStatus::default()
        })
        .unwrap();
        assert!(status["framesRendered"].is_number() && status["decks"][0]["state"].is_string());
        let frame = VideoFrameDto {
            width: 1,
            height: 1,
            frame: 1,
            png_base64: "AA==".into(),
        };
        assert_eq!(serde_json::to_value(frame).unwrap()["pngBase64"], "AA==");
    }

    #[test]
    fn a_record_change_reads_its_field_and_value() {
        let c: RecordChange =
            serde_json::from_str(r#"{"field":"stopOnLowDisk","value":false}"#).unwrap();
        assert_eq!(c, RecordChange::StopOnLowDisk(false));
        assert!(serde_json::from_str::<RecordChange>(r#"{"field":"bogus","value":1}"#).is_err());
    }

    #[test]
    fn a_library_change_reads_its_field_and_value() {
        let c: LibraryPrefsChange =
            serde_json::from_str(r#"{"field":"scanIntervalMinutes","value":30}"#).unwrap();
        assert_eq!(c, LibraryPrefsChange::ScanIntervalMinutes(30));
        let c: LibraryPrefsChange =
            serde_json::from_str(r#"{"field":"scanOnStart","value":false}"#).unwrap();
        assert_eq!(c, LibraryPrefsChange::ScanOnStart(false));
    }

    #[test]
    fn a_sync_change_reads_its_field_and_value() {
        let c: SyncChange = serde_json::from_str(r#"{"field":"mode","value":"bar"}"#).unwrap();
        assert_eq!(c, SyncChange::Mode("bar".into()));
        let c: SyncChange =
            serde_json::from_str(r#"{"field":"keep","value":{"id":"jump","on":false}}"#).unwrap();
        let id = "jump".to_owned();
        assert_eq!(c, SyncChange::Keep { id, on: false });
    }

    #[test]
    fn the_page_serialises_in_camel_case() {
        let json = serde_json::to_string(&AudioPage::default()).unwrap();
        assert!(json.contains("\"deviceTypes\":[]") && json.contains("\"cuePair\":null"));
    }
}
