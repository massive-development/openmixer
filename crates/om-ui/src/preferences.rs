//! User preferences: one plain model, versioned JSON on disk.
//!
//! Schema, field names and migration rules are kept stable: unknown or bad fields fall back to
//! their default one by one; a file from a newer schema (or not a JSON object) is refused and the
//! target is left untouched; a corrupt file is kept as `<name>.bad` and the defaults are used until
//! the next save. No UI or subsystem knowledge here: `PreferencesApplier` pushes values into
//! subsystems.

mod outputs;

use om_broadcast::{BroadcastConfig, DEFAULT_BITRATE_KBPS, MAX_BITRATE_KBPS, MIN_BITRATE_KBPS};
use om_connector::ConnectorConfig;
use om_core::sync::LockExt;
use om_discord::config::is_snowflake;
use om_engine::{SyncMode, SyncSettings};
use om_lighting::{LightingMode, LightingPattern, BAND_COUNT};
pub use outputs::{
    valid_cid, validate_osc_host, DmxPrefs, OscPrefs, DEFAULT_DMX_DECK_COLORS, DEFAULT_OSC_PORT,
    MAX_DMX_PRIORITY, MAX_OSC_RATE, MIN_DMX_FPS, MIN_OSC_RATE,
};
use serde_json::{Map, Value};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use thiserror::Error;

mod laser;
mod link;
mod plugin_slots;
mod timecode;
pub use laser::LaserPrefs;
pub use link::{LinkPrefs, MAX_LINK_OFFSET_MS};
pub use plugin_slots::PluginSlot;
pub use timecode::{
    TimecodePrefs, MAX_LTC_CHANNEL, MAX_TIMECODE_LEAD, MAX_TIMECODE_OFFSET_SECONDS,
};

/// Schema version written to disk. Files with a higher version are refused.
///
/// History: 1 = audio, midi, library, plugins. 2 adds `stems` (cache cap and auto-prepare). 3 adds
/// `automix`. 4 adds `record` (mix recording). 5 adds live stems to `stems` (`live`, `device`,
/// `liveTier`; ADR 0010). Each step is additive: an older file has no new section or key, so it
/// reads with the defaults (live stems on) and is written back as the current version on the next
/// save. The `plugins` section gained `clapScan` and `clapWarningAccepted` without a bump: the
/// section is old and both keys are optional. `density` and the `sync` section came without a bump
/// too: a file without them reads with the defaults, and an older build ignores them. 6 adds
/// `broadcast` (live broadcast). 7 adds `dvs` (digital vinyl system). 8 adds `video` (video
/// mixing). 9 adds `connector` (the local connector service). 10 adds `discord` (the built-in bot;
/// its token is not stored here). 11 adds `lighting` (WLED lighting output). 12 adds `dmx` (Art-Net
/// and sACN output) and `osc` (OSC output).
/// 13 adds `timecode` (MTC and LTC) and `laser`. 14 adds `link` (Ableton Link output).
/// `dvs.inputPair` came without a bump: a file without it reads inputs 1 and 2.
/// `maxFlashes` in `lighting` and `dmx` came without a bump: a file without it reads as the
/// default. 15 adds `library.autoGain` (auto-gain trim on track load, off by default). 16 adds
/// `plugins.slots` (the plugin in each mixer slot).
pub const PREFERENCES_VERSION: i64 = 16;

/// Longest clip offset, in seconds of deck position.
pub const MAX_VIDEO_OFFSET_SECONDS: f64 = 86_400.0;
pub const MIN_VIDEO_WIDTH: u32 = 160;
pub const MAX_VIDEO_WIDTH: u32 = 1_920;
pub const MIN_VIDEO_HEIGHT: u32 = 120;
pub const MAX_VIDEO_HEIGHT: u32 = 1_080;
pub const MIN_VIDEO_FPS: u32 = 1;
pub const MAX_VIDEO_FPS: u32 = 60;

/// Video decks, one per audio deck.
pub const VIDEO_DECKS: usize = 4;

/// One video deck's clip.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct VideoDeckPrefs {
    /// PNG still, folder of PNG frames or video file; empty is no clip.
    pub path: String,
    /// Deck position at which the clip's first frame shows.
    pub offset_seconds: f64,
}

/// Video mixing settings. Video is off until the user turns it on.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoPrefs {
    pub enabled: bool,
    /// Decks A to D, following audio decks 1 to 4.
    pub decks: [VideoDeckPrefs; VIDEO_DECKS],
    pub loop_clips: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// The output window's display id; empty picks the second display when there is one.
    pub output_display: String,
    /// The output window covers its display.
    pub output_fullscreen: bool,
}

impl Default for VideoPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            decks: Default::default(),
            loop_clips: true,
            width: 640,
            height: 360,
            fps: 30,
            output_display: String::new(),
            output_fullscreen: false,
        }
    }
}

/// The stored keys of each deck's clip and offset.
const VIDEO_DECK_KEYS: [(&str, &str); VIDEO_DECKS] = [
    ("deckAPath", "deckAOffsetSeconds"),
    ("deckBPath", "deckBOffsetSeconds"),
    ("deckCPath", "deckCOffsetSeconds"),
    ("deckDPath", "deckDOffsetSeconds"),
];

/// Built-in Discord bot settings. Off until the user turns it on. The bot token is deliberately
/// not here: it lives only in the OS keychain.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscordPrefs {
    pub enabled: bool,
    /// The user accepted the music-rights notice; without it the bot does not start.
    pub consent: bool,
    /// Discord ids (digits); empty until entered.
    pub voice_channel_id: String,
    pub announce_channel_id: String,
}

pub const MIN_LIGHTING_FPS: u8 = 1;
pub const MAX_LIGHTING_FPS: u8 = 60;
pub const MIN_LIGHTING_GAMMA: f32 = 0.5;
pub const MAX_LIGHTING_GAMMA: f32 = 4.0;
pub const MIN_LIGHTING_SENSITIVITY: u8 = 25;
pub const MAX_LIGHTING_SENSITIVITY: u8 = 200;

/// WLED lighting output settings. Off, and nothing is sent, until the user turns it on.
#[derive(Debug, Clone, PartialEq)]
pub struct LightingPrefs {
    pub enabled: bool,
    /// Host name or IP address, optionally with the HTTP `:port`; empty = not set up.
    pub host: String,
    pub ddp_port: u16,
    pub sync_port: u16,
    pub mode: LightingMode,
    pub pattern: LightingPattern,
    /// 0 = the count the device reports.
    pub led_count: u16,
    pub brightness: u8,
    pub fps: u8,
    pub gamma: f32,
    /// Percent.
    pub sensitivity: u8,
    pub auto_gain: bool,
    /// Flashes OpenMixer may start in any one second.
    pub max_flashes: u8,
    /// Sound sync goes to the multicast group; off sends it to `host` alone.
    pub sync_multicast: bool,
    pub mirror: bool,
    pub reverse: bool,
    /// `band_levels` override the live audio.
    pub manual_spectrum: bool,
    pub band_levels: [u8; BAND_COUNT],
    pub band_colors: [[u8; 3]; BAND_COUNT],
}

impl Default for LightingPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            ddp_port: om_lighting::DDP_PORT,
            sync_port: om_lighting::SOUND_SYNC_PORT,
            mode: LightingMode::Auto,
            pattern: LightingPattern::Spectrum,
            led_count: 0,
            brightness: 160,
            fps: 40,
            gamma: 2.2,
            sensitivity: 100,
            auto_gain: true,
            max_flashes: om_lighting::DEFAULT_FLASHES,
            sync_multicast: true,
            mirror: false,
            reverse: false,
            manual_spectrum: false,
            band_levels: [0; BAND_COUNT],
            band_colors: om_lighting::default_band_colors(),
        }
    }
}

/// Checks a typed WLED host (surrounding space ignored): a host name or IP address, optionally
/// with `:port`. `Err` says what is wrong.
pub fn validate_lighting_host(host: &str) -> Result<(), String> {
    om_lighting::udp_host(host.trim())
        .map(drop)
        .map_err(|error| error.to_string())
}

/// Most clients the connector setting accepts.
pub const MAX_CONNECTOR_CLIENTS: u32 = 64;

/// Local connector settings. It is off, and nothing listens, until the user turns it on. `Debug`
/// redacts the token; the preferences file holds it in plain text.
#[derive(Clone, PartialEq, Eq)]
pub struct ConnectorPrefs {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    /// Empty until the connector first starts, which generates one.
    pub token: String,
    pub max_clients: u32,
}

impl Default for ConnectorPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            host: om_connector::DEFAULT_HOST.into(),
            port: om_connector::DEFAULT_PORT,
            token: String::new(),
            max_clients: om_connector::DEFAULT_MAX_CLIENTS as u32,
        }
    }
}

impl std::fmt::Debug for ConnectorPrefs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let token = if self.token.is_empty() {
            ""
        } else {
            "<redacted>"
        };
        f.debug_struct("ConnectorPrefs")
            .field("enabled", &self.enabled)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("token", &token)
            .field("max_clients", &self.max_clients)
            .finish()
    }
}

impl ConnectorPrefs {
    /// The server settings these describe; an empty token does not validate.
    pub fn config(&self) -> ConnectorConfig {
        let mut config = ConnectorConfig::new(self.token.clone());
        config.host = self.host.clone();
        config.port = self.port;
        config.max_clients = self.max_clients as usize;
        config
    }
}

/// Checks one field against the connector's rules; the other fields are known good. `Err` says
/// what is wrong.
pub fn check_connector_field(edit: impl FnOnce(&mut ConnectorConfig)) -> Result<(), String> {
    let mut config = ConnectorConfig::new("0123456789abcdef");
    edit(&mut config);
    config.validate().map_err(|error| error.to_string())
}

pub const DEFAULT_DVS_VINYL_SECONDS: u32 = 900;
pub const MIN_DVS_VINYL_SECONDS: u32 = 30;
pub const MAX_DVS_VINYL_SECONDS: u32 = 3_600;
/// Range of the latency correction the user adds to what DVS measures.
pub const MIN_DVS_LATENCY_MS: i32 = -100;
pub const MAX_DVS_LATENCY_MS: i32 = 200;
/// Decks DVS can control (the grammar's `deck.0` to `deck.3`).
pub const DVS_DECKS: u8 = om_core::param_id::MAX_DECKS;
/// Input pairs DVS can take: inputs 1 and 2 up to 31 and 32.
pub const DVS_INPUT_PAIRS: u8 = 16;

/// Digital vinyl system settings. DVS is off until the user turns it on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DvsPrefs {
    pub enabled: bool,
    /// An [`om_dvs::DvsMode`] name.
    pub mode: String,
    /// Deck index, 0 to 3.
    pub deck: u8,
    /// Input device name; empty is the system default.
    pub input_device: String,
    /// Which pair of the device's inputs: 0 is inputs 1 and 2, 1 is 3 and 4.
    pub input_pair: u8,
    pub vinyl_length_seconds: u32,
    /// Added to the measured latency, for device buffering nothing reports.
    pub latency_offset_ms: i32,
}

impl Default for DvsPrefs {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: om_dvs::DvsMode::Absolute.as_str().to_owned(),
            deck: 0,
            input_device: String::new(),
            input_pair: 0,
            vinyl_length_seconds: DEFAULT_DVS_VINYL_SECONDS,
            latency_offset_ms: 0,
        }
    }
}

impl DvsPrefs {
    /// The stored mode; absolute when the name is unknown.
    pub fn mode(&self) -> om_dvs::DvsMode {
        self.mode.parse().unwrap_or(om_dvs::DvsMode::Absolute)
    }
}

/// Compute devices the live stems setting accepts, as stored. `gpu` stands for the platform's GPU
/// provider; the app maps each name to its device and falls back to CPU when it is not built in.
pub const STEM_DEVICES: [&str; 7] = ["auto", "cpu", "gpu", "cuda", "rocm", "coreml", "directml"];

/// The stored value of an automatic choice (device or live tier).
pub const AUTOMATIC: &str = "auto";

/// A device name if it is one of [`STEM_DEVICES`] (any case), else `None`.
pub fn valid_stem_device(s: &str) -> Option<&'static str> {
    STEM_DEVICES
        .iter()
        .copied()
        .find(|d| d.eq_ignore_ascii_case(s.trim()))
}

/// A live tier preference: [`AUTOMATIC`] or a tier id (letters, digits, `.`, `_`, `-`; at most 64).
pub fn valid_live_tier(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// What the user answered to the first-run question "scan the standard CLAP folders?". Scanning
/// loads each plugin library, which runs its code, so nothing outside the plugin folder is scanned
/// until the answer is `Allowed` (ADR 0007, decision 6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClapScan {
    /// Not asked yet (or the question was dismissed). The prompt is still due.
    #[default]
    Unasked,
    Allowed,
    Declined,
}

impl ClapScan {
    fn as_str(self) -> &'static str {
        match self {
            ClapScan::Unasked => "unasked",
            ClapScan::Allowed => "allowed",
            ClapScan::Declined => "declined",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "unasked" => ClapScan::Unasked,
            "allowed" => ClapScan::Allowed,
            "declined" => ClapScan::Declined,
            _ => return None,
        })
    }
}

/// Plugin consent (ADR 0007). Both answers are remembered here, in the preferences file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PluginPrefs {
    /// Whether the standard CLAP folders may be scanned (the first-run prompt).
    pub clap_scan: ClapScan,
    /// The user accepted the first-load warning: a CLAP plugin runs its native code inside OpenMixer.
    pub clap_warning_accepted: bool,
}

impl PluginPrefs {
    /// Whether the standard CLAP folders may be scanned.
    pub fn scan_standard_folders(&self) -> bool {
        self.clap_scan == ClapScan::Allowed
    }
}

/// Mix recording settings. The `format` is one of [`RECORD_FORMATS`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordPrefs {
    /// Empty = `<music dir or home>/OpenMixer Recordings`.
    pub folder: String,
    /// `pcm16`, `pcm24` or `float32`.
    pub format: String,
    /// Stop a recording that runs the disk below 200 MB.
    pub stop_on_low_disk: bool,
}

/// The sample formats a recording can use, as stored.
pub const RECORD_FORMATS: [&str; 3] = ["pcm16", "pcm24", "float32"];

impl Default for RecordPrefs {
    fn default() -> Self {
        Self {
            folder: String::new(),
            format: "pcm24".to_owned(),
            stop_on_low_disk: true,
        }
    }
}

/// Live broadcast settings: the Icecast server and what the stream says about itself. `Debug`
/// redacts the password; the preferences file holds it in plain text.
#[derive(Clone, PartialEq, Eq)]
pub struct BroadcastPrefs {
    /// `http://host[:port]` or `https://host[:port]`; empty = not set up.
    pub server: String,
    /// Mount point, starting with `/`.
    pub mount: String,
    /// Empty = the server's default source user.
    pub username: String,
    pub password: String,
    /// Stream name listeners see.
    pub name: String,
    pub description: String,
    pub genre: String,
    pub bitrate_kbps: u32,
    /// Full path of a PEM certificate to trust for an `https://` server; empty = public only.
    pub certificate_file: String,
}

pub const DEFAULT_BROADCAST_MOUNT: &str = "/openmixer";
pub const DEFAULT_BROADCAST_NAME: &str = "OpenMixer DJ";

impl Default for BroadcastPrefs {
    fn default() -> Self {
        Self {
            server: String::new(),
            mount: DEFAULT_BROADCAST_MOUNT.to_owned(),
            username: String::new(),
            password: String::new(),
            name: DEFAULT_BROADCAST_NAME.to_owned(),
            description: String::new(),
            genre: String::new(),
            bitrate_kbps: DEFAULT_BITRATE_KBPS,
            certificate_file: String::new(),
        }
    }
}

impl std::fmt::Debug for BroadcastPrefs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Built through the crate's config so the two redact the same way.
        let mut shown = self.config();
        shown.password = shown.password.map(|_| String::new());
        f.debug_tuple("BroadcastPrefs").field(&shown).finish()
    }
}

impl BroadcastPrefs {
    /// The broadcaster's settings. Empty user name and password are left out.
    pub fn config(&self) -> BroadcastConfig {
        let set = |s: &str| (!s.is_empty()).then(|| s.to_owned());
        let mut c = BroadcastConfig::new(self.server.clone(), self.mount.clone());
        c.username = set(&self.username);
        c.password = set(&self.password);
        c.name = self.name.clone();
        c.description = self.description.clone();
        c.genre = self.genre.clone();
        c.bitrate_kbps = self.bitrate_kbps;
        c.certificate_file = set(&self.certificate_file).map(Into::into);
        c
    }

    /// Why a broadcast cannot start with these settings; `None` when it can try.
    pub fn problem(&self) -> Option<String> {
        if self.server.is_empty() {
            return Some("enter a server address".to_owned());
        }
        self.config().validate().err().map(|e| e.to_string())
    }
}

/// Checks one edited field against the broadcaster's rules; the other fields are known good.
pub fn check_broadcast_field(edit: impl FnOnce(&mut BroadcastConfig)) -> Result<(), String> {
    let mut probe = BroadcastConfig::new("http://localhost:8000", DEFAULT_BROADCAST_MOUNT);
    edit(&mut probe);
    probe.validate().map_err(|e| e.to_string())
}

/// A format string if it is one of [`RECORD_FORMATS`], else `None`.
pub fn valid_record_format(s: &str) -> Option<&'static str> {
    RECORD_FORMATS.iter().copied().find(|f| *f == s)
}

/// Automix settings. Read when the window starts and when the Automix page changes them. Whether
/// automix runs is not among them: it starts off on every launch, so nothing is ever mixed without
/// the user turning it on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomixPrefs {
    /// Style code (`AutomixStyle::as_u8`): 0 Auto, others per the style list. Clamped to 0..=5 (5 is Stem bridge).
    pub style: i32,
    /// Transition length in beats: 8, 16 or 32 (other values snap to the nearest).
    pub length_beats: i32,
    /// Queue source: a playlist id, or 0 for the whole library. Ignored while `queue_search` is set.
    pub queue_playlist: i64,
    /// Queue source is the library browser's current search (live, not saved as text). Read as
    /// false when missing, so version 3 files from before this field keep their playlist source.
    pub queue_search: bool,
    /// Smart pick: prefer harmonic and tempo matches among the queue candidates.
    pub smart: bool,
    /// Largest tempo gap a beat-matched style accepts, in percent (0..=20).
    pub min_bpm_gap_percent: i32,
    /// Start the next track by itself when the playing one nears its end.
    pub autostart_at_end: bool,
}

pub const MAX_AUTOMIX_STYLE: i64 = 5;
pub const MAX_BPM_GAP_PERCENT: i64 = 20;

impl Default for AutomixPrefs {
    fn default() -> Self {
        Self {
            style: 0,
            length_beats: 16,
            queue_playlist: 0,
            queue_search: false,
            smart: true,
            min_bpm_gap_percent: 6,
            autostart_at_end: true,
        }
    }
}

/// Snaps a requested transition length to 8, 16 or 32 beats (the nearest; ties go shorter).
///
/// 0 is "Auto": the planner picks the length, so it passes through unchanged.
pub fn snap_length_beats(beats: i64) -> i32 {
    if beats == 0 {
        return 0;
    }
    [8i64, 16, 32]
        .into_iter()
        .min_by_key(|candidate| ((candidate - beats).abs(), *candidate))
        .unwrap_or(16) as i32
}
/// Largest stem cache cap accepted, in GB.
pub const MAX_STEM_CACHE_GB: i64 = 1000;
/// Environment variable that overrides the preferences file location.
pub const PREFS_ENV: &str = "OPENMIXER_PREFS";

const MAX_PAIR: i64 = 31;
const MAX_INTERVAL_MINUTES: i64 = 24 * 60;

/// Audio section. `device_state` is the device manager's state (type, device, rate, buffer,
/// channels) as an opaque string; empty means the system default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioPrefs {
    pub device_state: String,
    /// Device output pair carrying the master mix (pair p = channels 2p, 2p+1).
    pub master_pair: i32,
    /// Headphone cue pair; -1 = none.
    pub cue_pair: i32,
}

impl Default for AudioPrefs {
    fn default() -> Self {
        Self {
            device_state: String::new(),
            master_pair: 0,
            cue_pair: 1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MidiPrefs {
    pub enable_all: bool,
    /// Device identifiers, used when `enable_all` is false.
    pub enabled_inputs: Vec<String>,
    /// Empty = the default map file.
    pub map_file: String,
}

impl Default for MidiPrefs {
    fn default() -> Self {
        Self {
            enable_all: true,
            enabled_inputs: Vec::new(),
            map_file: String::new(),
        }
    }
}

/// Read when the library services are created (restart to change).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryPrefs {
    pub scan_on_start: bool,
    pub scan_interval_minutes: i32,
    /// Apply an automatic loudness gain trim when a track loads (true-peak limited). Off by default.
    pub auto_gain: bool,
}

impl Default for LibraryPrefs {
    fn default() -> Self {
        Self {
            scan_on_start: true,
            scan_interval_minutes: 5,
            auto_gain: false,
        }
    }
}

/// Stem separation. Read when the stem service starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StemsPrefs {
    /// Cap for the stem cache, in GB (1..=1000). Least recently used stems are removed above it.
    pub max_cache_gb: i32,
    /// Prepare (offline) stems automatically for tracks analysed after the library opened. Off by
    /// default; loading a track never starts an offline separation, whatever this says.
    pub auto_prepare: bool,
    /// Load a track's cached stems into its deck after the track loads (when the deck is not
    /// playing). On by default.
    pub auto_load: bool,
    /// Live (real-time) stems: when a loaded track has no cached stems, separation starts at load
    /// for that deck while it plays (ADR 0010). On by default; off turns live separation off
    /// entirely (no benchmark, no model session). Offline auto-prepare is separate.
    pub live: bool,
    /// Compute device for live stems, one of [`STEM_DEVICES`]; `auto` by default.
    pub device: String,
    /// Live tier: [`AUTOMATIC`] (the benchmark picks) or a tier id, honoured only when it keeps up.
    pub live_tier: String,
}

impl Default for StemsPrefs {
    fn default() -> Self {
        Self {
            max_cache_gb: 20,
            auto_prepare: false,
            auto_load: true,
            live: true,
            device: AUTOMATIC.to_owned(),
            live_tier: AUTOMATIC.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Preferences {
    pub theme: String,
    /// Roomy, Compact or Automatic (from the window height). A file without it reads Automatic.
    pub density: crate::theme::DensityChoice,
    pub audio: AudioPrefs,
    pub midi: MidiPrefs,
    pub library: LibraryPrefs,
    /// Empty = the default plugin folder.
    pub plugin_folder: String,
    /// Consent for CLAP plugins; the folder above stays a plain string for compatibility.
    pub plugins: PluginPrefs,
    /// The plugins in the mixer's slots.
    pub plugin_slots: Vec<PluginSlot>,
    pub stems: StemsPrefs,
    pub automix: AutomixPrefs,
    pub record: RecordPrefs,
    /// Sync mode and what keeps sync on. A file without the section reads beat lock, all kept.
    pub sync: SyncSettings,
    pub broadcast: BroadcastPrefs,
    pub dvs: DvsPrefs,
    pub video: VideoPrefs,
    pub connector: ConnectorPrefs,
    pub discord: DiscordPrefs,
    pub lighting: LightingPrefs,
    pub timecode: TimecodePrefs,
    pub laser: LaserPrefs,
    pub dmx: DmxPrefs,
    pub osc: OscPrefs,
    pub link: LinkPrefs,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: "openmixer.dark".to_owned(),
            density: crate::theme::DensityChoice::Automatic,
            audio: AudioPrefs::default(),
            midi: MidiPrefs::default(),
            library: LibraryPrefs::default(),
            plugin_folder: String::new(),
            plugins: PluginPrefs::default(),
            plugin_slots: Vec::new(),
            stems: StemsPrefs::default(),
            automix: AutomixPrefs::default(),
            record: RecordPrefs::default(),
            sync: SyncSettings::default(),
            broadcast: BroadcastPrefs::default(),
            dvs: DvsPrefs::default(),
            video: VideoPrefs::default(),
            connector: ConnectorPrefs::default(),
            discord: DiscordPrefs::default(),
            lighting: LightingPrefs::default(),
            timecode: TimecodePrefs::default(),
            laser: LaserPrefs::default(),
            dmx: DmxPrefs::default(),
            osc: OscPrefs::default(),
            link: LinkPrefs::default(),
        }
    }
}

#[derive(Debug, Error)]
pub enum PreferencesError {
    #[error("preferences: not a JSON object")]
    NotAnObject,
    #[error("preferences: unsupported version {0}")]
    UnsupportedVersion(i64),
    #[error("preferences: invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("preferences: {0}")]
    Io(#[from] std::io::Error),
}

impl PreferencesError {
    /// True when a save may replace the file that failed to load. A corrupt file has been copied to
    /// `.bad`, so replacing it loses nothing. An unreadable file or one from a newer schema holds
    /// data this build cannot read, so it must be left alone.
    pub fn allows_replacing_file(&self) -> bool {
        matches!(self, Self::Json(_) | Self::NotAnObject)
    }
}

/// `<user config>/OpenMixer`, the folder that holds preferences, plugins and the map by default.
pub fn data_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("OpenMixer")
}

/// The preferences file: `OPENMIXER_PREFS` when set and non-empty, else `<data dir>/preferences.json`.
pub fn default_file() -> PathBuf {
    default_file_from(std::env::var_os(PREFS_ENV).as_deref())
}

/// [`default_file`] with the environment value passed in (testable without touching the process env).
pub fn default_file_from(env: Option<&OsStr>) -> PathBuf {
    match env {
        Some(custom) if !custom.is_empty() => PathBuf::from(custom),
        _ => data_dir().join("preferences.json"),
    }
}

pub fn default_plugin_folder() -> PathBuf {
    data_dir().join("plugins")
}

pub fn default_map_file() -> PathBuf {
    data_dir().join("controller_map.json")
}

/// Where a learned binding is saved when no map file is set: the user map beside the preferences.
pub fn default_user_map_file() -> PathBuf {
    data_dir().join("midi-user-map.json")
}

impl Preferences {
    pub fn effective_plugin_folder(&self) -> PathBuf {
        if self.plugin_folder.is_empty() {
            default_plugin_folder()
        } else {
            PathBuf::from(&self.plugin_folder)
        }
    }

    pub fn effective_map_file(&self) -> PathBuf {
        if self.midi.map_file.is_empty() {
            default_map_file()
        } else {
            PathBuf::from(&self.midi.map_file)
        }
    }

    /// Serialises every field, compact, with the schema version.
    pub fn to_json(&self) -> String {
        let mut audio = Map::new();
        audio.insert("deviceState".into(), self.audio.device_state.clone().into());
        audio.insert("masterPair".into(), self.audio.master_pair.into());
        audio.insert("cuePair".into(), self.audio.cue_pair.into());

        let mut midi = Map::new();
        midi.insert("enableAll".into(), self.midi.enable_all.into());
        midi.insert(
            "enabledInputs".into(),
            Value::Array(
                self.midi
                    .enabled_inputs
                    .iter()
                    .cloned()
                    .map(Value::from)
                    .collect(),
            ),
        );
        midi.insert("mapFile".into(), self.midi.map_file.clone().into());

        let mut library = Map::new();
        library.insert("scanOnStart".into(), self.library.scan_on_start.into());
        library.insert(
            "scanIntervalMinutes".into(),
            self.library.scan_interval_minutes.into(),
        );
        library.insert("autoGain".into(), self.library.auto_gain.into());

        let mut plugins = Map::new();
        plugins.insert("folder".into(), self.plugin_folder.clone().into());
        plugins.insert("clapScan".into(), self.plugins.clap_scan.as_str().into());
        plugins.insert(
            "clapWarningAccepted".into(),
            self.plugins.clap_warning_accepted.into(),
        );
        plugins.insert("slots".into(), plugin_slots::write(&self.plugin_slots));

        let mut root = Map::new();
        root.insert("version".into(), PREFERENCES_VERSION.into());
        root.insert("theme".into(), self.theme.clone().into());
        root.insert("density".into(), self.density.id().into());
        root.insert("audio".into(), Value::Object(audio));
        root.insert("midi".into(), Value::Object(midi));
        root.insert("library".into(), Value::Object(library));
        root.insert("plugins".into(), Value::Object(plugins));
        let mut stems = Map::new();
        stems.insert("maxCacheGb".into(), self.stems.max_cache_gb.into());
        stems.insert("autoPrepare".into(), self.stems.auto_prepare.into());
        stems.insert("autoLoad".into(), self.stems.auto_load.into());
        stems.insert("live".into(), self.stems.live.into());
        stems.insert("device".into(), self.stems.device.clone().into());
        stems.insert("liveTier".into(), self.stems.live_tier.clone().into());
        root.insert("stems".into(), Value::Object(stems));
        let mut automix = Map::new();
        automix.insert("style".into(), self.automix.style.into());
        automix.insert("lengthBeats".into(), self.automix.length_beats.into());
        automix.insert("queuePlaylist".into(), self.automix.queue_playlist.into());
        automix.insert("queueSearch".into(), self.automix.queue_search.into());
        automix.insert("smart".into(), self.automix.smart.into());
        automix.insert(
            "minBpmGapPercent".into(),
            self.automix.min_bpm_gap_percent.into(),
        );
        automix.insert(
            "autostartAtEnd".into(),
            self.automix.autostart_at_end.into(),
        );
        root.insert("automix".into(), Value::Object(automix));
        let mut record = Map::new();
        record.insert("folder".into(), self.record.folder.clone().into());
        record.insert("format".into(), self.record.format.clone().into());
        record.insert("stopOnLowDisk".into(), self.record.stop_on_low_disk.into());
        root.insert("record".into(), Value::Object(record));
        root.insert("sync".into(), Value::Object(write_sync(&self.sync)));
        root.insert(
            "broadcast".into(),
            Value::Object(write_broadcast(&self.broadcast)),
        );
        root.insert("dvs".into(), Value::Object(write_dvs(&self.dvs)));
        root.insert("video".into(), Value::Object(write_video(&self.video)));
        root.insert(
            "connector".into(),
            Value::Object(write_connector(&self.connector)),
        );
        root.insert(
            "discord".into(),
            Value::Object(write_discord(&self.discord)),
        );
        root.insert(
            "lighting".into(),
            Value::Object(write_lighting(&self.lighting)),
        );
        root.insert("dmx".into(), Value::Object(outputs::write_dmx(&self.dmx)));
        root.insert("osc".into(), Value::Object(outputs::write_osc(&self.osc)));
        root.insert("laser".into(), Value::Object(laser::write(&self.laser)));
        root.insert("link".into(), Value::Object(link::write(&self.link)));
        root.insert(
            "timecode".into(),
            Value::Object(timecode::write(&self.timecode)),
        );
        Value::Object(root).to_string()
    }

    /// Parses `json` over the defaults. Fails (leaving nothing) for non-JSON, a non-object, or a
    /// schema version outside `1..=PREFERENCES_VERSION`.
    pub fn from_json(json: &str) -> Result<Self, PreferencesError> {
        let root: Value = serde_json::from_str(json)?;
        let Some(root) = root.as_object() else {
            return Err(PreferencesError::NotAnObject);
        };
        let version = int_or(root.get("version"), 0, 1_000_000, 0);
        if !(1..=PREFERENCES_VERSION).contains(&version) {
            return Err(PreferencesError::UnsupportedVersion(version));
        }

        let mut p = Self::default();
        p.theme = string_or(root.get("theme"), p.theme);
        p.density = root
            .get("density")
            .and_then(Value::as_str)
            .and_then(crate::theme::DensityChoice::from_id)
            .unwrap_or(p.density);
        read_audio(section(root, "audio"), &mut p.audio);
        read_midi(section(root, "midi"), &mut p.midi);
        read_library(section(root, "library"), &mut p.library);
        let plugins = section(root, "plugins");
        p.plugin_folder = string_or(plugins.get("folder"), p.plugin_folder);
        p.plugins.clap_scan = plugins
            .get("clapScan")
            .and_then(Value::as_str)
            .and_then(ClapScan::parse)
            .unwrap_or(p.plugins.clap_scan);
        p.plugins.clap_warning_accepted = bool_or(
            plugins.get("clapWarningAccepted"),
            p.plugins.clap_warning_accepted,
        );
        p.plugin_slots = plugin_slots::read(plugins.get("slots"));
        read_stems(section(root, "stems"), &mut p.stems);
        read_automix(section(root, "automix"), &mut p.automix);
        read_record(section(root, "record"), &mut p.record);
        read_sync(section(root, "sync"), &mut p.sync);
        read_broadcast(section(root, "broadcast"), &mut p.broadcast);
        read_dvs(section(root, "dvs"), &mut p.dvs);
        read_video(section(root, "video"), &mut p.video);
        read_connector(section(root, "connector"), &mut p.connector);
        read_discord(section(root, "discord"), &mut p.discord);
        read_lighting(section(root, "lighting"), &mut p.lighting);
        outputs::read_dmx(section(root, "dmx"), &mut p.dmx);
        outputs::read_osc(section(root, "osc"), &mut p.osc);
        timecode::read(section(root, "timecode"), &mut p.timecode);
        laser::read(section(root, "laser"), &mut p.laser);
        link::read(section(root, "link"), &mut p.link);
        Ok(p)
    }

    /// A missing file means defaults. A corrupt file is copied to `<name>.bad` and the error is
    /// returned; the caller uses `Preferences::default()` in that case, and the next save replaces
    /// the broken file.
    pub fn load(path: &Path) -> Result<Self, PreferencesError> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(path)?;
        match Self::from_json(&text) {
            Ok(p) => Ok(p),
            Err(error) => {
                let mut bad = path.as_os_str().to_owned();
                bad.push(".bad");
                fs::copy(path, PathBuf::from(bad))?;
                Err(error)
            }
        }
    }

    /// Writes the file, creating its folder. Written to a sibling temp file and renamed into place.
    pub fn save(&self, path: &Path) -> Result<(), PreferencesError> {
        let _saving = SAVING.lock_unpoisoned();
        self.write(path)
    }

    /// Loads the file, applies `edit` and writes it back, with no other save in between. A file
    /// that cannot be read is left as it is.
    pub fn update_file(path: &Path, edit: impl FnOnce(&mut Self)) -> Result<(), PreferencesError> {
        let _saving = SAVING.lock_unpoisoned();
        let mut prefs = Self::load(path)?;
        edit(&mut prefs);
        prefs.write(path)
    }

    fn write(&self, path: &Path) -> Result<(), PreferencesError> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        write_private(&tmp, &self.to_json())?;
        fs::rename(&tmp, path)?;
        Ok(())
    }
}

/// Locks the file's folder for this run, so a second copy of the app cannot overwrite the
/// preferences this one holds. `Ok(None)` when another copy already holds it; the lock lasts until
/// the returned value is dropped or the process ends.
pub fn lock_instance(prefs_file: &Path) -> std::io::Result<Option<om_library::FileLock>> {
    om_library::FileLock::beside(prefs_file)
}

/// Saves share one temp file, and some come from helper threads.
static SAVING: Mutex<()> = Mutex::new(());

/// Writes a file only the user can read: the preferences can hold a broadcast password and the
/// connector token.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    // A leftover file keeps its old mode, so set it again before writing the text.
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    std::io::Write::write_all(&mut file, text.as_bytes())?;
    // On disk before the rename, so a power cut cannot leave an empty file in its place.
    file.sync_all()
}

fn write_broadcast(b: &BroadcastPrefs) -> Map<String, Value> {
    let mut s = Map::new();
    s.insert("server".into(), b.server.clone().into());
    s.insert("mount".into(), b.mount.clone().into());
    s.insert("username".into(), b.username.clone().into());
    s.insert("password".into(), b.password.clone().into());
    s.insert("name".into(), b.name.clone().into());
    s.insert("description".into(), b.description.clone().into());
    s.insert("genre".into(), b.genre.clone().into());
    s.insert("bitrateKbps".into(), b.bitrate_kbps.into());
    s.insert("certificateFile".into(), b.certificate_file.clone().into());
    s
}

/// Each field that the broadcaster would refuse falls back to its default on its own; the bitrate
/// is clamped to the supported range.
fn read_broadcast(s: &Map<String, Value>, b: &mut BroadcastPrefs) {
    let text = |key: &str, fallback: &str, edit: fn(&mut BroadcastConfig, String)| {
        s.get(key)
            .and_then(Value::as_str)
            .filter(|v| check_broadcast_field(|c| edit(c, (*v).to_owned())).is_ok())
            .unwrap_or(fallback)
            .to_owned()
    };
    b.server = text("server", "", |c, v| c.server = v);
    b.mount = text("mount", DEFAULT_BROADCAST_MOUNT, |c, v| c.mount = v);
    b.username = text("username", "", |c, v| c.username = Some(v));
    b.password = text("password", "", |c, v| c.password = Some(v));
    b.name = text("name", DEFAULT_BROADCAST_NAME, |c, v| c.name = v);
    b.description = text("description", "", |c, v| c.description = v);
    b.genre = text("genre", "", |c, v| c.genre = v);
    b.certificate_file = text("certificateFile", "", |c, v| {
        c.certificate_file = (!v.is_empty()).then(|| v.into());
    });
    if let Some(kbps) = s.get("bitrateKbps").and_then(Value::as_u64) {
        b.bitrate_kbps = kbps.clamp(MIN_BITRATE_KBPS.into(), MAX_BITRATE_KBPS.into()) as u32;
    }
}

fn write_connector(c: &ConnectorPrefs) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("enabled".into(), c.enabled.into());
    m.insert("host".into(), c.host.clone().into());
    m.insert("port".into(), c.port.into());
    m.insert("token".into(), c.token.clone().into());
    m.insert("maxClients".into(), c.max_clients.into());
    m
}

fn write_discord(d: &DiscordPrefs) -> Map<String, Value> {
    let mut s = Map::new();
    s.insert("enabled".into(), d.enabled.into());
    s.insert("consent".into(), d.consent.into());
    s.insert("voiceChannelId".into(), d.voice_channel_id.clone().into());
    s.insert(
        "announceChannelId".into(),
        d.announce_channel_id.clone().into(),
    );
    s
}

/// An id that is not a Discord id reads as not entered.
fn read_discord(s: &Map<String, Value>, d: &mut DiscordPrefs) {
    let id = |key: &str| {
        s.get(key)
            .and_then(Value::as_str)
            .filter(|v| is_snowflake(v))
            .map(str::to_owned)
    };
    d.enabled = bool_or(s.get("enabled"), d.enabled);
    d.consent = bool_or(s.get("consent"), d.consent);
    d.voice_channel_id = id("voiceChannelId").unwrap_or_default();
    d.announce_channel_id = id("announceChannelId").unwrap_or_default();
}

/// A value the connector would refuse keeps the default.
fn read_connector(s: &Map<String, Value>, c: &mut ConnectorPrefs) {
    c.enabled = bool_or(s.get("enabled"), c.enabled);
    let text = |key: &str| s.get(key).and_then(Value::as_str);
    if let Some(host) =
        text("host").filter(|v| check_connector_field(|c| c.host = (*v).into()).is_ok())
    {
        c.host = host.to_owned();
    }
    if let Some(token) =
        text("token").filter(|v| check_connector_field(|c| c.token = (*v).into()).is_ok())
    {
        c.token = token.to_owned();
    }
    c.port = int_or(s.get("port"), 1, u16::MAX.into(), c.port.into()) as u16;
    let max = MAX_CONNECTOR_CLIENTS.into();
    c.max_clients = int_or(s.get("maxClients"), 1, max, c.max_clients.into()) as u32;
}

/// A damaged or out-of-range limit reads as the default, never as more flashing.
fn read_flashes(s: &Map<String, Value>, fallback: u8) -> u8 {
    let (lo, hi) = (om_lighting::MIN_FLASHES, om_lighting::MAX_FLASHES);
    int_or(s.get("maxFlashes"), lo.into(), hi.into(), fallback.into()) as u8
}

fn write_lighting(l: &LightingPrefs) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("enabled".into(), l.enabled.into());
    m.insert("host".into(), l.host.clone().into());
    m.insert("ddpPort".into(), l.ddp_port.into());
    m.insert("syncPort".into(), l.sync_port.into());
    m.insert("mode".into(), serde_json::json!(l.mode));
    m.insert("pattern".into(), serde_json::json!(l.pattern));
    m.insert("ledCount".into(), l.led_count.into());
    m.insert("brightness".into(), l.brightness.into());
    m.insert("fps".into(), l.fps.into());
    m.insert("gamma".into(), l.gamma.into());
    m.insert("sensitivity".into(), l.sensitivity.into());
    m.insert("autoGain".into(), l.auto_gain.into());
    m.insert("maxFlashes".into(), l.max_flashes.into());
    m.insert("syncMulticast".into(), l.sync_multicast.into());
    m.insert("mirror".into(), l.mirror.into());
    m.insert("reverse".into(), l.reverse.into());
    m.insert("manualSpectrum".into(), l.manual_spectrum.into());
    m.insert("bandLevels".into(), serde_json::json!(l.band_levels));
    m.insert("bandColors".into(), serde_json::json!(l.band_colors));
    m
}

/// Each value falls back or is clamped on its own. A host that does not validate reads as not set
/// up, and lighting without a host reads as off.
fn read_lighting(s: &Map<String, Value>, l: &mut LightingPrefs) {
    for (key, flag) in [
        ("enabled", &mut l.enabled),
        ("autoGain", &mut l.auto_gain),
        ("syncMulticast", &mut l.sync_multicast),
        ("mirror", &mut l.mirror),
        ("reverse", &mut l.reverse),
        ("manualSpectrum", &mut l.manual_spectrum),
    ] {
        *flag = bool_or(s.get(key), *flag);
    }
    if let Some(host) = s
        .get("host")
        .and_then(Value::as_str)
        .filter(|v| validate_lighting_host(v).is_ok())
    {
        host.trim().clone_into(&mut l.host);
    }
    l.enabled &= !l.host.is_empty();
    l.ddp_port = int_or(s.get("ddpPort"), 1, u16::MAX.into(), l.ddp_port.into()) as u16;
    l.sync_port = int_or(s.get("syncPort"), 1, u16::MAX.into(), l.sync_port.into()) as u16;
    // An unknown enum name keeps the default.
    let choice = |key: &str| s.get(key).cloned().unwrap_or_default();
    l.mode = serde_json::from_value(choice("mode")).unwrap_or(l.mode);
    l.pattern = serde_json::from_value(choice("pattern")).unwrap_or(l.pattern);
    let leds = om_lighting::MAX_LED_COUNT.into();
    l.led_count = clamped_or(s.get("ledCount"), 0, leds, l.led_count.into()) as u16;
    l.brightness = clamped_or(s.get("brightness"), 0, 255, l.brightness.into()) as u8;
    let (lo, hi) = (MIN_LIGHTING_FPS.into(), MAX_LIGHTING_FPS.into());
    l.fps = clamped_or(s.get("fps"), lo, hi, l.fps.into()) as u8;
    if let Some(gamma) = s.get("gamma").and_then(Value::as_f64) {
        l.gamma = (gamma as f32).clamp(MIN_LIGHTING_GAMMA, MAX_LIGHTING_GAMMA);
    }
    let (lo, hi) = (
        MIN_LIGHTING_SENSITIVITY.into(),
        MAX_LIGHTING_SENSITIVITY.into(),
    );
    l.sensitivity = clamped_or(s.get("sensitivity"), lo, hi, l.sensitivity.into()) as u8;
    l.max_flashes = read_flashes(s, l.max_flashes);
    read_bands(s, l);
}

/// A list of the wrong length keeps the defaults.
fn read_bands(s: &Map<String, Value>, l: &mut LightingPrefs) {
    let list = |key: &str| {
        s.get(key)
            .and_then(Value::as_array)
            .filter(|list| list.len() == BAND_COUNT)
    };
    if let Some(levels) = list("bandLevels") {
        for (slot, value) in l.band_levels.iter_mut().zip(levels) {
            *slot = clamped_or(Some(value), 0, 255, (*slot).into()) as u8;
        }
    }
    if let Some(colors) = list("bandColors") {
        for (slot, value) in l.band_colors.iter_mut().zip(colors) {
            let Some(channels) = value.as_array().filter(|c| c.len() == 3) else {
                continue;
            };
            for (channel, value) in slot.iter_mut().zip(channels) {
                *channel = int_or(Some(value), 0, 255, (*channel).into()) as u8;
            }
        }
    }
}

fn write_video(v: &VideoPrefs) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("enabled".into(), v.enabled.into());
    for (deck, (path, offset)) in v.decks.iter().zip(VIDEO_DECK_KEYS) {
        m.insert(path.into(), deck.path.clone().into());
        m.insert(offset.into(), deck.offset_seconds.into());
    }
    m.insert("loopClips".into(), v.loop_clips.into());
    m.insert("width".into(), v.width.into());
    m.insert("height".into(), v.height.into());
    m.insert("fps".into(), v.fps.into());
    m.insert("outputDisplay".into(), v.output_display.clone().into());
    m.insert("outputFullscreen".into(), v.output_fullscreen.into());
    m
}

/// Numbers are clamped; a path with a NUL is dropped.
fn read_video(s: &Map<String, Value>, v: &mut VideoPrefs) {
    v.enabled = bool_or(s.get("enabled"), v.enabled);
    v.loop_clips = bool_or(s.get("loopClips"), v.loop_clips);
    v.output_fullscreen = bool_or(s.get("outputFullscreen"), v.output_fullscreen);
    if let Some(id) = s.get("outputDisplay").and_then(Value::as_str) {
        if !id.contains('\0') {
            id.clone_into(&mut v.output_display);
        }
    }
    for (deck, (path, offset)) in v.decks.iter_mut().zip(VIDEO_DECK_KEYS) {
        if let Some(text) = s.get(path).and_then(Value::as_str) {
            if !text.contains('\0') {
                text.clone_into(&mut deck.path);
            }
        }
        if let Some(seconds) = s.get(offset).and_then(Value::as_f64) {
            deck.offset_seconds = seconds.clamp(0.0, MAX_VIDEO_OFFSET_SECONDS);
        }
    }
    for (key, slot, lo, hi) in [
        ("width", &mut v.width, MIN_VIDEO_WIDTH, MAX_VIDEO_WIDTH),
        ("height", &mut v.height, MIN_VIDEO_HEIGHT, MAX_VIDEO_HEIGHT),
        ("fps", &mut v.fps, MIN_VIDEO_FPS, MAX_VIDEO_FPS),
    ] {
        if let Some(n) = s.get(key).and_then(Value::as_u64) {
            *slot = n.clamp(lo.into(), hi.into()) as u32;
        }
    }
}

fn write_dvs(d: &DvsPrefs) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("enabled".into(), d.enabled.into());
    m.insert("mode".into(), d.mode.clone().into());
    m.insert("deck".into(), d.deck.into());
    m.insert("inputDevice".into(), d.input_device.clone().into());
    m.insert("inputPair".into(), d.input_pair.into());
    m.insert("vinylLengthSeconds".into(), d.vinyl_length_seconds.into());
    m.insert("latencyOffsetMs".into(), d.latency_offset_ms.into());
    m
}

/// An unknown mode or deck falls back on its own; the vinyl length is clamped.
fn read_dvs(s: &Map<String, Value>, d: &mut DvsPrefs) {
    d.enabled = bool_or(s.get("enabled"), d.enabled);
    if let Some(mode) = s.get("mode").and_then(Value::as_str) {
        if let Ok(mode) = mode.parse::<om_dvs::DvsMode>() {
            d.mode = mode.as_str().to_owned();
        }
    }
    let last = i64::from(DVS_DECKS) - 1;
    d.deck = int_or(s.get("deck"), 0, last, d.deck.into()) as u8;
    d.input_device = string_or(s.get("inputDevice"), d.input_device.clone());
    let pairs = i64::from(DVS_INPUT_PAIRS) - 1;
    d.input_pair = int_or(s.get("inputPair"), 0, pairs, d.input_pair.into()) as u8;
    if let Some(seconds) = s.get("vinylLengthSeconds").and_then(Value::as_u64) {
        d.vinyl_length_seconds =
            seconds.clamp(MIN_DVS_VINYL_SECONDS.into(), MAX_DVS_VINYL_SECONDS.into()) as u32;
    }
    d.latency_offset_ms = int_or(
        s.get("latencyOffsetMs"),
        MIN_DVS_LATENCY_MS.into(),
        MAX_DVS_LATENCY_MS.into(),
        d.latency_offset_ms.into(),
    ) as i32;
}

fn section<'a>(root: &'a Map<String, Value>, name: &str) -> &'a Map<String, Value> {
    static EMPTY: std::sync::OnceLock<Map<String, Value>> = std::sync::OnceLock::new();
    root.get(name)
        .and_then(Value::as_object)
        .unwrap_or_else(|| EMPTY.get_or_init(Map::new))
}

fn string_or(v: Option<&Value>, fallback: String) -> String {
    v.and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or(fallback)
}

fn bool_or(v: Option<&Value>, fallback: bool) -> bool {
    v.and_then(Value::as_bool).unwrap_or(fallback)
}

/// Integer in `lo..=hi`, otherwise the fallback. Floats and strings are not integers.
fn int_or(v: Option<&Value>, lo: i64, hi: i64, fallback: i64) -> i64 {
    v.and_then(Value::as_i64)
        .filter(|n| (lo..=hi).contains(n))
        .unwrap_or(fallback)
}

/// Integer clamped to `lo..=hi`, otherwise (not an integer) the fallback.
fn clamped_or(v: Option<&Value>, lo: i64, hi: i64, fallback: i64) -> i64 {
    v.and_then(Value::as_i64)
        .map_or(fallback, |n| n.clamp(lo, hi))
}

fn read_audio(s: &Map<String, Value>, a: &mut AudioPrefs) {
    a.device_state = string_or(s.get("deviceState"), a.device_state.clone());
    a.master_pair = int_or(s.get("masterPair"), 0, MAX_PAIR, a.master_pair.into()) as i32;
    a.cue_pair = int_or(s.get("cuePair"), -1, MAX_PAIR, a.cue_pair.into()) as i32;
}

fn read_midi(s: &Map<String, Value>, m: &mut MidiPrefs) {
    m.enable_all = bool_or(s.get("enableAll"), m.enable_all);
    m.map_file = string_or(s.get("mapFile"), m.map_file.clone());
    if let Some(list) = s.get("enabledInputs").and_then(Value::as_array) {
        m.enabled_inputs.clear();
        for item in list {
            if let Some(name) = item.as_str() {
                if !m.enabled_inputs.iter().any(|existing| existing == name) {
                    m.enabled_inputs.push(name.to_owned());
                }
            }
        }
    }
}

fn read_stems(s: &Map<String, Value>, st: &mut StemsPrefs) {
    st.max_cache_gb = int_or(
        s.get("maxCacheGb"),
        1,
        MAX_STEM_CACHE_GB,
        st.max_cache_gb.into(),
    ) as i32;
    st.auto_prepare = bool_or(s.get("autoPrepare"), st.auto_prepare);
    st.auto_load = bool_or(s.get("autoLoad"), st.auto_load);
    st.live = bool_or(s.get("live"), st.live);
    if let Some(device) = s
        .get("device")
        .and_then(Value::as_str)
        .and_then(valid_stem_device)
    {
        device.clone_into(&mut st.device);
    }
    if let Some(tier) = s
        .get("liveTier")
        .and_then(Value::as_str)
        .filter(|t| valid_live_tier(t))
    {
        tier.clone_into(&mut st.live_tier);
    }
}

/// Reads the record section. An unknown format falls back to the default, and a folder with a
/// `..` component or a NUL is dropped (the default folder is used instead).
fn read_record(s: &Map<String, Value>, r: &mut RecordPrefs) {
    let format = string_or(s.get("format"), r.format.clone());
    r.format = valid_record_format(&format).unwrap_or("pcm24").to_owned();
    let folder = string_or(s.get("folder"), String::new());
    r.folder = if safe_folder(&folder) {
        folder
    } else {
        String::new()
    };
    r.stop_on_low_disk = bool_or(s.get("stopOnLowDisk"), r.stop_on_low_disk);
}

fn write_sync(sync: &SyncSettings) -> Map<String, Value> {
    let mut s = Map::new();
    s.insert("mode".into(), sync.mode.id().into());
    s.insert("keepOnPause".into(), sync.keep.on_pause.into());
    s.insert("keepOnJump".into(), sync.keep.on_jump.into());
    s.insert("keepOnLoad".into(), sync.keep.on_load.into());
    s
}

fn read_sync(s: &Map<String, Value>, sync: &mut SyncSettings) {
    sync.mode = s
        .get("mode")
        .and_then(Value::as_str)
        .and_then(SyncMode::from_id)
        .unwrap_or(sync.mode);
    sync.keep.on_pause = bool_or(s.get("keepOnPause"), sync.keep.on_pause);
    sync.keep.on_jump = bool_or(s.get("keepOnJump"), sync.keep.on_jump);
    sync.keep.on_load = bool_or(s.get("keepOnLoad"), sync.keep.on_load);
}

/// A stored recording folder that is short, has no NUL and no `..` component.
pub fn safe_folder(folder: &str) -> bool {
    folder.len() <= 4096
        && !folder.contains('\0')
        && !Path::new(folder)
            .components()
            .any(|c| c == std::path::Component::ParentDir)
}

/// Reads the automix section. Every value is clamped or defaulted on its own, so a hostile file
/// (negative, huge, wrong type) never reaches the controller unchecked.
fn read_automix(s: &Map<String, Value>, a: &mut AutomixPrefs) {
    a.style = int_or(s.get("style"), 0, MAX_AUTOMIX_STYLE, a.style.into()) as i32;
    a.length_beats = snap_length_beats(int_or(
        s.get("lengthBeats"),
        0,
        1_000,
        a.length_beats.into(),
    ));
    a.queue_playlist = int_or(s.get("queuePlaylist"), 0, i64::MAX, a.queue_playlist);
    a.queue_search = bool_or(s.get("queueSearch"), a.queue_search);
    a.smart = bool_or(s.get("smart"), a.smart);
    a.min_bpm_gap_percent = int_or(
        s.get("minBpmGapPercent"),
        0,
        MAX_BPM_GAP_PERCENT,
        a.min_bpm_gap_percent.into(),
    ) as i32;
    a.autostart_at_end = bool_or(s.get("autostartAtEnd"), a.autostart_at_end);
}

fn read_library(s: &Map<String, Value>, l: &mut LibraryPrefs) {
    l.scan_on_start = bool_or(s.get("scanOnStart"), l.scan_on_start);
    l.scan_interval_minutes = int_or(
        s.get("scanIntervalMinutes"),
        1,
        MAX_INTERVAL_MINUTES,
        l.scan_interval_minutes.into(),
    ) as i32;
    l.auto_gain = bool_or(s.get("autoGain"), l.auto_gain);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn customised() -> Preferences {
        Preferences {
            theme: "openmixer.daylight".into(),
            density: crate::theme::DensityChoice::Compact,
            audio: AudioPrefs {
                device_state: "<DEVICESETUP deviceType=\"ALSA\" audioOutputDeviceName=\"hw:1\"/>"
                    .into(),
                master_pair: 2,
                cue_pair: -1,
            },
            midi: MidiPrefs {
                enable_all: false,
                enabled_inputs: vec!["usb-1".into(), "usb-2".into()],
                map_file: "/maps/my map.json".into(),
            },
            library: LibraryPrefs {
                scan_on_start: false,
                scan_interval_minutes: 15,
                auto_gain: true,
            },
            plugin_folder: "/opt/openmixer/plugins".into(),
            plugin_slots: vec![PluginSlot {
                channel: Some(1),
                plugin: "om.gain".into(),
                bypass: true,
            }],
            plugins: PluginPrefs {
                clap_scan: ClapScan::Allowed,
                clap_warning_accepted: true,
            },
            stems: StemsPrefs {
                max_cache_gb: 64,
                auto_prepare: true,
                auto_load: false,
                live: false,
                device: "gpu".into(),
                live_tier: "short-segment".into(),
            },
            automix: AutomixPrefs {
                style: 2,
                length_beats: 32,
                queue_playlist: 7,
                queue_search: true,
                smart: false,
                min_bpm_gap_percent: 3,
                autostart_at_end: false,
            },
            record: RecordPrefs {
                folder: "/srv/rec".into(),
                format: "float32".into(),
                stop_on_low_disk: false,
            },
            sync: SyncSettings {
                mode: SyncMode::Phrase,
                keep: om_engine::KeepSync {
                    on_pause: false,
                    on_jump: true,
                    on_load: false,
                },
            },
            broadcast: BroadcastPrefs {
                server: "https://radio.example:8443".into(),
                mount: "/live".into(),
                username: "dj".into(),
                password: "hunter2".into(),
                name: "My set".into(),
                description: "d".into(),
                genre: "house".into(),
                bitrate_kbps: 192,
                certificate_file: std::env::temp_dir()
                    .join("server.pem")
                    .display()
                    .to_string(),
            },
            dvs: DvsPrefs {
                enabled: true,
                mode: "relative".into(),
                deck: 1,
                input_device: "Phono".into(),
                input_pair: 1,
                vinyl_length_seconds: 600,
                latency_offset_ms: 25,
            },
            video: VideoPrefs {
                enabled: true,
                decks: video_decks([("/clips/a", 2.5), ("", 0.0), ("", 0.0), ("/clips/d", 1.0)]),
                ..VideoPrefs::default()
            },
            discord: DiscordPrefs {
                enabled: true,
                consent: true,
                voice_channel_id: "123456789012345678".into(),
                announce_channel_id: "42".into(),
            },
            connector: ConnectorPrefs {
                enabled: true,
                host: "0.0.0.0".into(),
                port: 9000,
                token: "stored-token-0123456789".into(),
                max_clients: 2,
            },
            laser: LaserPrefs {
                host: "dac".into(),
                brightness: 30,
                ..LaserPrefs::default()
            },
            timecode: TimecodePrefs {
                mtc_enabled: true,
                midi_port: "desk".into(),
                offsets: [(3, 2.5)].into(),
                ..TimecodePrefs::default()
            },
            lighting: LightingPrefs {
                enabled: true,
                host: "wled.local".into(),
                mode: LightingMode::Pixels,
                ..LightingPrefs::default()
            },
            dmx: DmxPrefs::default(),
            osc: OscPrefs::default(),
            link: LinkPrefs::default(),
        }
    }

    #[test]
    fn older_files_read_with_todays_sync_and_hostile_values_fall_back() {
        for json in [
            r#"{"version":1}"#,
            r#"{"version":5}"#,
            r#"{"version":5,"sync":{"mode":"warp","keepOnPause":"no","keepOnJump":0}}"#,
            r#"{"version":5,"sync":7}"#,
        ] {
            let p = Preferences::from_json(json).unwrap();
            assert_eq!(p.sync, SyncSettings::default(), "{json}");
        }
        let p =
            Preferences::from_json(r#"{"version":5,"sync":{"mode":"tempo","keepOnLoad":false}}"#)
                .unwrap();
        assert_eq!(p.sync.mode, SyncMode::Tempo);
        assert!(p.sync.keep.on_pause && !p.sync.keep.on_load);
    }

    #[test]
    fn record_section_is_additive_and_hostile_values_fall_back() {
        let p = Preferences::from_json(r#"{"version":3}"#).unwrap();
        assert_eq!(p.record, RecordPrefs::default());
        let p = Preferences::from_json(
            r#"{"version":4,"record":{"folder":"/a/../../etc","format":"mp3","stopOnLowDisk":"no"}}"#,
        )
        .unwrap();
        assert_eq!(p.record, RecordPrefs::default());
        let p =
            Preferences::from_json(r#"{"version":4,"record":{"format":"pcm16","folder":"/ok"}}"#)
                .unwrap();
        assert_eq!(
            (p.record.format.as_str(), p.record.folder.as_str()),
            ("pcm16", "/ok")
        );
    }

    #[test]
    fn broadcast_section_is_additive_and_hostile_values_fall_back() {
        let p = Preferences::from_json(r#"{"version":5}"#).unwrap();
        assert_eq!(p.broadcast, BroadcastPrefs::default());
        assert_eq!(p.broadcast.mount, "/openmixer");
        assert_eq!(p.broadcast.name, "OpenMixer DJ");
        assert_eq!(p.broadcast.bitrate_kbps, 128);
        let p = Preferences::from_json(
            r#"{"version":6,"broadcast":{"server":"ftp://x","mount":"live","username":"a:b",
                "password":"p\r\nq","name":7,"genre":"g","bitrateKbps":100000}}"#,
        )
        .unwrap();
        let expected = BroadcastPrefs {
            genre: "g".into(),
            bitrate_kbps: MAX_BITRATE_KBPS,
            ..BroadcastPrefs::default()
        };
        assert_eq!(p.broadcast, expected);
        let low = Preferences::from_json(r#"{"version":6,"broadcast":{"bitrateKbps":1}}"#).unwrap();
        assert_eq!(low.broadcast.bitrate_kbps, MIN_BITRATE_KBPS);
        // A password in the URL is not kept.
        let p = Preferences::from_json(
            r#"{"version":6,"broadcast":{"server":"http://u:pw@host:8000"}}"#,
        )
        .unwrap();
        assert_eq!(p.broadcast.server, "");
    }

    #[test]
    fn dvs_section_is_additive_roundtrips_and_hostile_values_fall_back() {
        let old = Preferences::from_json(r#"{"version":6}"#).unwrap();
        assert_eq!(old.dvs, DvsPrefs::default());
        assert!(!old.dvs.enabled);
        assert_eq!(old.dvs.mode(), om_dvs::DvsMode::Absolute);
        assert_eq!(old.dvs.vinyl_length_seconds, 900);

        let hostile = Preferences::from_json(
            r#"{"version":7,"dvs":{"enabled":"yes","mode":"warp","deck":4,"inputDevice":3,
                "inputPair":99,"vinylLengthSeconds":5,"latencyOffsetMs":-9999}}"#,
        )
        .unwrap();
        let expected = DvsPrefs {
            vinyl_length_seconds: MIN_DVS_VINYL_SECONDS,
            ..DvsPrefs::default()
        };
        // An out-of-range latency correction falls back to none.
        assert_eq!(hostile.dvs, expected);
        let long = Preferences::from_json(r#"{"version":7,"dvs":{"vinylLengthSeconds":99999}}"#);
        assert_eq!(long.unwrap().dvs.vinyl_length_seconds, 3_600);

        let set = DvsPrefs {
            enabled: true,
            mode: "thru".into(),
            deck: 3,
            input_device: "USB Phono".into(),
            input_pair: 3,
            vinyl_length_seconds: 1_200,
            latency_offset_ms: -40,
        };
        let p = Preferences {
            dvs: set.clone(),
            ..Preferences::default()
        };
        assert_eq!(Preferences::from_json(&p.to_json()).unwrap().dvs, set);
    }

    #[test]
    fn lighting_section_is_additive_and_roundtrips() {
        for version in 1..=PREFERENCES_VERSION {
            let text = format!(r#"{{"version":{version}}}"#);
            let old = Preferences::from_json(&text).unwrap();
            assert_eq!(old.lighting, LightingPrefs::default(), "{version}");
            assert!(!old.lighting.enabled);
        }
        let mut band_colors = om_lighting::default_band_colors();
        band_colors[15] = [1, 2, 3];
        let mut band_levels = [0; BAND_COUNT];
        band_levels[3] = 255;
        let set = LightingPrefs {
            enabled: true,
            host: "wled.local:8080".into(),
            ddp_port: 1,
            sync_port: 65_535,
            mode: LightingMode::WledEffects,
            pattern: LightingPattern::VuMeter,
            led_count: 2_048,
            brightness: 255,
            fps: 60,
            gamma: 1.8,
            sensitivity: 200,
            auto_gain: false,
            max_flashes: 7,
            sync_multicast: false,
            mirror: true,
            reverse: true,
            manual_spectrum: true,
            band_levels,
            band_colors,
        };
        let p = Preferences {
            lighting: set.clone(),
            ..Preferences::default()
        };
        assert_eq!(Preferences::from_json(&p.to_json()).unwrap().lighting, set);
    }

    #[test]
    fn hostile_lighting_values_fall_back_or_clamp_one_by_one() {
        let read = |body: &str| {
            let text = format!(r#"{{"version":11,"lighting":{body}}}"#);
            Preferences::from_json(&text).unwrap().lighting
        };
        let hostile = read(
            r#"{"enabled":true,"host":"http://x/","ddpPort":0,"syncPort":70000,"mode":"disco",
                "pattern":3,"ledCount":-1,"brightness":999,"fps":0,"gamma":99,"sensitivity":1,
                "autoGain":"no","mirror":true,"bandLevels":[1],"bandColors":"red"}"#,
        );
        let expected = LightingPrefs {
            brightness: 255,
            fps: MIN_LIGHTING_FPS,
            gamma: MAX_LIGHTING_GAMMA,
            sensitivity: MIN_LIGHTING_SENSITIVITY,
            mirror: true,
            ..LightingPrefs::default()
        };
        assert_eq!(hostile, expected);

        let bands = read(
            r#"{"bandLevels":[-4,300,"x",9,0,0,0,0,0,0,0,0,0,0,0,0],
                "bandColors":[[1,256,"b"],[1,2],7,[4,5,6],0,0,0,0,0,0,0,0,0,0,0,0]}"#,
        );
        assert_eq!(bands.band_levels[..4], [0, 255, 0, 9]);
        let defaults = om_lighting::default_band_colors();
        assert_eq!(bands.band_colors[0], [1, defaults[0][1], defaults[0][2]]);
        assert_eq!(bands.band_colors[1..3], defaults[1..3]);
        assert_eq!(bands.band_colors[3], [4, 5, 6]);
    }

    #[test]
    fn lighting_hosts_are_names_or_addresses_with_an_optional_port() {
        for good in ["wled.local", " 192.168.1.50 ", "wled:80", "[::1]:80"] {
            assert_eq!(validate_lighting_host(good), Ok(()), "{good}");
        }
        let long = "a".repeat(254);
        for bad in [
            "", "  ", "a b", "a\nb", "a/b", "http://x", "x:0", "x:70000", "x:y", &long,
        ] {
            assert!(validate_lighting_host(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn discord_section_is_additive_roundtrips_and_hostile_values_fall_back() {
        let old = Preferences::from_json(r#"{"version":9,"connector":{"enabled":true}}"#).unwrap();
        assert_eq!(old.discord, DiscordPrefs::default());
        assert!(!old.discord.enabled && !old.discord.consent);
        let hostile = Preferences::from_json(
            r#"{"version":10,"discord":{"enabled":"yes","consent":1,"voiceChannelId":"12a",
                "announceChannelId":0,"token":"ignored"}}"#,
        )
        .unwrap();
        assert_eq!(hostile.discord, DiscordPrefs::default());
        let zero = r#"{"version":10,"discord":{"voiceChannelId":"0"}}"#;
        assert_eq!(
            Preferences::from_json(zero).unwrap().discord,
            DiscordPrefs::default()
        );
        let set = DiscordPrefs {
            enabled: true,
            consent: true,
            voice_channel_id: "123456789012345678".into(),
            announce_channel_id: "42".into(),
        };
        let p = Preferences {
            discord: set.clone(),
            ..Preferences::default()
        };
        let text = p.to_json();
        assert_eq!(Preferences::from_json(&text).unwrap().discord, set);
        // The token has no place in the file.
        let root: Value = serde_json::from_str(&text).unwrap();
        let keys: Vec<&String> = root["discord"].as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            ["enabled", "consent", "voiceChannelId", "announceChannelId"]
        );
    }

    #[test]
    fn connector_section_is_additive_roundtrips_and_hostile_values_fall_back() {
        let old = Preferences::from_json(r#"{"version":8}"#).unwrap();
        assert_eq!(old.connector, ConnectorPrefs::default());
        assert!(!old.connector.enabled);
        assert_eq!(
            (old.connector.host.as_str(), old.connector.port),
            ("127.0.0.1", 8788)
        );
        assert_eq!(
            (old.connector.token.as_str(), old.connector.max_clients),
            ("", 4)
        );

        let hostile = Preferences::from_json(
            r#"{"version":9,"connector":{"enabled":"yes","host":"not a host","port":70000,
                "token":"short","maxClients":0}}"#,
        )
        .unwrap();
        assert_eq!(hostile.connector, ConnectorPrefs::default());

        let set = ConnectorPrefs {
            enabled: true,
            host: "::1".into(),
            port: 1,
            token: "stored-token-0123456789".into(),
            max_clients: MAX_CONNECTOR_CLIENTS,
        };
        let p = Preferences {
            connector: set.clone(),
            ..Preferences::default()
        };
        assert_eq!(Preferences::from_json(&p.to_json()).unwrap().connector, set);
        assert!(!format!("{set:?}").contains("stored-token"));
    }

    #[test]
    fn video_section_is_additive_roundtrips_and_hostile_values_are_clamped() {
        let old = Preferences::from_json(r#"{"version":7}"#).unwrap();
        assert_eq!(old.video, VideoPrefs::default());
        assert!(!old.video.enabled);
        assert!(old.video.loop_clips);
        assert_eq!(
            (old.video.width, old.video.height, old.video.fps),
            (640, 360, 30)
        );

        let hostile = Preferences::from_json(
            r#"{"version":8,"video":{"enabled":"yes","deckAPath":"a\u0000b","deckBPath":7,
                "deckAOffsetSeconds":-5,"deckBOffsetSeconds":1e12,"loopClips":0,"width":1,
                "height":99999,"fps":0}}"#,
        )
        .unwrap();
        let expected = VideoPrefs {
            decks: video_decks([
                ("", 0.0),
                ("", MAX_VIDEO_OFFSET_SECONDS),
                ("", 0.0),
                ("", 0.0),
            ]),
            width: MIN_VIDEO_WIDTH,
            height: MAX_VIDEO_HEIGHT,
            fps: MIN_VIDEO_FPS,
            ..VideoPrefs::default()
        };
        assert_eq!(hostile.video, expected);

        let set = VideoPrefs {
            enabled: true,
            decks: video_decks([
                ("/clips/a.png", 1.5),
                ("/clips/b", 30.0),
                ("/clips/c.mp4", 0.0),
                ("/clips/d", 2.0),
            ]),
            loop_clips: false,
            width: 1_280,
            height: 720,
            fps: 25,
            output_display: "HDMI-1@1920,0".into(),
            output_fullscreen: true,
        };
        let p = Preferences {
            video: set.clone(),
            ..Preferences::default()
        };
        assert_eq!(Preferences::from_json(&p.to_json()).unwrap().video, set);
    }

    fn video_decks(clips: [(&str, f64); VIDEO_DECKS]) -> [VideoDeckPrefs; VIDEO_DECKS] {
        clips.map(|(path, offset_seconds)| VideoDeckPrefs {
            path: path.into(),
            offset_seconds,
        })
    }

    #[test]
    fn broadcast_debug_never_shows_the_password_and_problem_explains_why_not() {
        let mut b = BroadcastPrefs {
            password: "hunter2".into(),
            ..BroadcastPrefs::default()
        };
        assert!(!format!("{b:?}").contains("hunter2"));
        let p = Preferences {
            broadcast: b.clone(),
            ..Preferences::default()
        };
        assert!(!format!("{p:?}").contains("hunter2"));
        assert!(b.problem().is_some(), "no server yet");
        b.server = "http://localhost:8000".into();
        assert_eq!(b.problem(), None);
        b.mount = "nope".into();
        assert!(b.problem().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn the_saved_file_is_private_to_the_user() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch();
        let path = dir.path().join("p.json");
        Preferences::default().save(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn clap_consent_defaults_to_not_asked_and_hostile_values_fall_back() {
        let p = Preferences::from_json(r#"{"version":4,"plugins":{"folder":"/p"}}"#).unwrap();
        assert_eq!(p.plugins, PluginPrefs::default());
        assert_eq!(p.plugins.clap_scan, ClapScan::Unasked);
        assert!(!p.plugins.scan_standard_folders() && !p.plugins.clap_warning_accepted);
        let p = Preferences::from_json(
            r#"{"version":4,"plugins":{"clapScan":"maybe","clapWarningAccepted":"yes"}}"#,
        )
        .unwrap();
        assert_eq!(p.plugins, PluginPrefs::default());
        let p = Preferences::from_json(
            r#"{"version":4,"plugins":{"clapScan":"allowed","clapWarningAccepted":true}}"#,
        )
        .unwrap();
        assert!(p.plugins.scan_standard_folders() && p.plugins.clap_warning_accepted);
        let declined =
            Preferences::from_json(r#"{"version":1,"plugins":{"clapScan":"declined"}}"#).unwrap();
        assert!(!declined.plugins.scan_standard_folders());
        assert_eq!(declined.plugins.clap_scan, ClapScan::Declined);
    }

    fn scratch() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn defaults_are_sensible() {
        let p = Preferences::default();
        assert_eq!(p.theme, "openmixer.dark");
        assert!(p.midi.enable_all);
        assert_eq!(p.audio.master_pair, 0);
        assert_eq!(p.audio.cue_pair, 1);
        assert!(p.library.scan_on_start);
        assert_eq!(p.library.scan_interval_minutes, 5);
        assert_eq!(p.effective_plugin_folder(), default_plugin_folder());
        assert_eq!(p.effective_map_file(), default_map_file());
        assert_eq!(
            p.stems,
            StemsPrefs {
                max_cache_gb: 20,
                auto_prepare: false,
                auto_load: true,
                live: true,
                device: "auto".into(),
                live_tier: "auto".into(),
            }
        );
    }

    #[test]
    fn version_four_files_read_with_live_stems_on() {
        let p = Preferences::from_json(
            r#"{"version":4,"stems":{"maxCacheGb":7,"autoPrepare":true,"autoLoad":false}}"#,
        )
        .unwrap();
        assert_eq!(
            (
                p.stems.max_cache_gb,
                p.stems.auto_prepare,
                p.stems.auto_load
            ),
            (7, true, false),
            "the old keys are kept"
        );
        assert!(
            p.stems.live,
            "live stems are on by default (owner, 2026-12-04)"
        );
        assert_eq!(
            (p.stems.device.as_str(), p.stems.live_tier.as_str()),
            ("auto", "auto")
        );
        let root: Value = serde_json::from_str(&p.to_json()).unwrap();
        assert_eq!(
            root["version"], PREFERENCES_VERSION,
            "written back as the current version"
        );
        assert_eq!(root["stems"]["live"], true);
    }

    #[test]
    fn live_stem_fields_parse_and_hostile_values_fall_back() {
        let p = Preferences::from_json(
            r#"{"version":5,"stems":{"live":false,"device":" CUDA ","liveTier":"short-segment"}}"#,
        )
        .unwrap();
        assert!(!p.stems.live);
        assert_eq!(p.stems.device, "cuda", "stored lower case");
        assert_eq!(p.stems.live_tier, "short-segment");
        let p = Preferences::from_json(
            r#"{"version":5,"stems":{"live":"no","device":"tpu","liveTier":"../x"}}"#,
        )
        .unwrap();
        assert_eq!(p.stems, StemsPrefs::default());
        assert!(STEM_DEVICES
            .iter()
            .all(|d| valid_stem_device(d) == Some(*d)));
        assert!(valid_live_tier(AUTOMATIC) && !valid_live_tier("") && !valid_live_tier("a b"));
    }

    #[test]
    fn version_one_files_read_with_stem_defaults() {
        let p = Preferences::from_json(
            r#"{"version":1,"theme":"openmixer.dark","library":{"scanOnStart":false}}"#,
        )
        .unwrap();
        assert!(!p.library.scan_on_start);
        assert_eq!(p.stems, StemsPrefs::default());
    }

    #[test]
    fn version_two_files_read_with_automix_defaults() {
        let p = Preferences::from_json(r#"{"version":2,"stems":{"autoLoad":false}}"#).unwrap();
        assert_eq!(p.automix, AutomixPrefs::default());
        assert_eq!(p.automix.length_beats, 16);
    }

    /// Builds before this one stored whether automix ran and switched it on at the next launch.
    #[test]
    fn a_stored_automix_switch_is_dropped_and_the_rest_is_kept() {
        let old = r#"{"version":14,"automix":{"enabled":true,"style":2,"lengthBeats":32,
            "queuePlaylist":7}}"#;
        let p = Preferences::from_json(old).unwrap();
        let a = &p.automix;
        assert_eq!((a.style, a.length_beats, a.queue_playlist), (2, 32, 7));
        let saved: Value = serde_json::from_str(&p.to_json().to_string()).unwrap();
        assert_eq!(saved["automix"].get("enabled"), None);
        assert_eq!(saved["automix"]["style"], 2);
    }

    #[test]
    fn stem_bridge_style_survives_a_reload() {
        let p = Preferences::from_json(r#"{"version":3,"automix":{"style":5}}"#).unwrap();
        assert_eq!(p.automix.style, 5);
    }

    #[test]
    fn hostile_automix_values_fall_back_or_snap() {
        let p = Preferences::from_json(
            r#"{"version":3,"automix":{"enabled":"yes","style":99,"lengthBeats":-4,
                "queuePlaylist":-1,"minBpmGapPercent":500,"smart":3}}"#,
        )
        .unwrap();
        let a = &p.automix;
        assert_eq!(a.style, 0);
        assert_eq!(
            a.length_beats, 16,
            "-4 is out of range and falls back to the default"
        );
        assert_eq!(a.queue_playlist, 0);
        assert_eq!(a.min_bpm_gap_percent, 6);
        assert!(a.smart);
        assert_eq!(snap_length_beats(20), 16);
        assert_eq!(snap_length_beats(1_000), 32);
        assert_eq!(snap_length_beats(0), 0, "0 is Auto: the planner picks");
    }

    #[test]
    fn zero_length_beats_is_auto() {
        let p = Preferences::from_json(r#"{"version":3,"automix":{"lengthBeats":0}}"#).unwrap();
        assert_eq!(p.automix.length_beats, 0);
    }

    #[test]
    fn stem_fields_fall_back_when_out_of_range() {
        let p =
            Preferences::from_json(r#"{"version":2,"stems":{"maxCacheGb":0,"autoPrepare":"yes"}}"#)
                .unwrap();
        assert_eq!(p.stems.max_cache_gb, 20);
        assert!(!p.stems.auto_prepare);
        assert!(p.stems.auto_load, "a missing key keeps the default");
        let p = Preferences::from_json(r#"{"version":2,"stems":{"maxCacheGb":5000}}"#).unwrap();
        assert_eq!(p.stems.max_cache_gb, 20);
    }

    #[test]
    fn json_round_trips_every_field() {
        let original = customised();
        let loaded = Preferences::from_json(&original.to_json()).unwrap();
        assert_eq!(loaded, original);
        assert_eq!(
            loaded.effective_plugin_folder(),
            PathBuf::from("/opt/openmixer/plugins")
        );
        assert_eq!(loaded.to_json(), original.to_json());
    }

    #[test]
    fn the_density_round_trips_and_an_unknown_one_reads_automatic() {
        use crate::theme::DensityChoice;
        let p = Preferences {
            density: DensityChoice::Compact,
            ..Preferences::default()
        };
        assert_eq!(
            Preferences::from_json(&p.to_json()).unwrap().density,
            DensityChoice::Compact
        );
        let old = Preferences::from_json(r#"{"version":4}"#).unwrap();
        assert_eq!(old.density, DensityChoice::Automatic);
        let odd = Preferences::from_json(r#"{"version":4,"density":"huge"}"#).unwrap();
        assert_eq!(odd.density, DensityChoice::Automatic);
    }

    #[test]
    fn json_carries_the_schema_version() {
        let root: Value = serde_json::from_str(&Preferences::default().to_json()).unwrap();
        assert_eq!(root["version"], PREFERENCES_VERSION);
    }

    #[test]
    fn missing_sections_and_bad_fields_fall_back_one_by_one() {
        let p = Preferences::from_json(
            r#"{"version":1,"theme":"x","audio":{"masterPair":"two","cuePair":99999},
                "midi":{"enableAll":"yes","enabledInputs":["a",3,"a","b"]},
                "library":{"scanIntervalMinutes":0}}"#,
        )
        .unwrap();
        assert_eq!(p.theme, "x");
        assert_eq!(p.audio.master_pair, 0, "wrong type keeps the default");
        assert_eq!(p.audio.cue_pair, 1, "out of range keeps the default");
        assert!(p.midi.enable_all);
        assert_eq!(p.midi.enabled_inputs, vec!["a", "b"]);
        assert_eq!(p.library.scan_interval_minutes, 5);
        assert_eq!(p.plugin_folder, "");
    }

    #[test]
    fn rejects_non_json_and_unsupported_versions() {
        for bad in [
            "",
            "not json",
            "[]",
            "{}",
            r#"{"version":0}"#,
            r#"{"version":17}"#,
            r#"{"version":"1"}"#,
        ] {
            assert!(Preferences::from_json(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn save_and_load_through_a_file() {
        let dir = scratch();
        let file = dir.path().join("nested").join("preferences.json");
        customised().save(&file).unwrap();
        assert_eq!(Preferences::load(&file).unwrap(), customised());
    }

    #[test]
    fn missing_file_means_defaults() {
        let dir = scratch();
        assert_eq!(
            Preferences::load(&dir.path().join("none.json")).unwrap(),
            Preferences::default()
        );
    }

    #[test]
    fn corrupt_file_is_kept_as_bad_and_the_next_save_replaces_it() {
        let dir = scratch();
        let file = dir.path().join("preferences.json");
        fs::write(&file, "{ broken").unwrap();
        assert!(Preferences::load(&file).is_err());
        assert_eq!(
            fs::read_to_string(dir.path().join("preferences.json.bad")).unwrap(),
            "{ broken"
        );
        Preferences::default().save(&file).unwrap();
        assert_eq!(Preferences::load(&file).unwrap(), Preferences::default());
    }

    #[test]
    fn an_unreadable_file_is_never_replaced_but_a_corrupt_one_may_be() {
        let dir = scratch();
        let file = dir.path().join("preferences.json");
        let bytes = [0xff_u8, 0xfe, 0x00];
        fs::write(&file, bytes).unwrap();
        let error = Preferences::load(&file).unwrap_err();
        assert!(matches!(error, PreferencesError::Io(_)), "{error}");
        assert!(
            !error.allows_replacing_file(),
            "a save would destroy the file"
        );
        assert_eq!(fs::read(&file).unwrap(), bytes, "load leaves it alone");

        fs::write(&file, "{ broken").unwrap();
        let corrupt = Preferences::load(&file).unwrap_err();
        assert!(
            corrupt.allows_replacing_file(),
            "kept as .bad, so replacing it loses nothing"
        );

        fs::write(&file, "[]").unwrap();
        let not_an_object = Preferences::load(&file).unwrap_err();
        assert!(matches!(not_an_object, PreferencesError::NotAnObject));
        assert!(not_an_object.allows_replacing_file(), "also kept as .bad");

        fs::write(&file, r#"{"version": 99}"#).unwrap();
        let newer = Preferences::load(&file).unwrap_err();
        assert!(
            !newer.allows_replacing_file(),
            "a newer schema is not ours to overwrite"
        );
    }

    #[test]
    fn only_one_copy_can_lock_the_settings_folder() {
        let dir = tempfile::tempdir().expect("dir");
        let prefs = dir.path().join("OpenMixer").join("preferences.json");
        let first = lock_instance(&prefs).expect("lock").expect("free");
        assert!(lock_instance(&prefs).expect("lock").is_none());
        drop(first);
        assert!(lock_instance(&prefs).expect("lock").is_some());
    }

    #[test]
    fn default_file_honours_the_environment_override() {
        assert_eq!(
            default_file_from(Some(OsStr::new("/tmp/om_prefs_env/p.json"))),
            PathBuf::from("/tmp/om_prefs_env/p.json")
        );
        assert_eq!(
            default_file_from(Some(OsStr::new(""))),
            data_dir().join("preferences.json")
        );
        assert!(default_file_from(None).ends_with("OpenMixer/preferences.json"));
    }
}
