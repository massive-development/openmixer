//! Settings model: the logic behind the settings overlay. The non-drawing parts: the audio, MIDI, library, appearance and plugin pages.
//!
//! Pages edit the shared [`Preferences`] and report whether an edit changed anything; the caller
//! saves and applies (see `openmixer::composition`). The MIDI, library and plugin pages talk to
//! traits that the app implements over `om-controllers`, `om-library` and `om-plugins`. Drawing lives in `om-ui-gpui`.

use om_library::LibraryError;

mod appearance;
mod audio;
mod automix;
mod broadcast;
mod connector;
mod discord;
mod dmx;
mod dvs;
mod learn_targets;
mod library;
mod lighting;
mod link;
mod midi;
mod osc;
mod panel;
mod plugins;
mod record;
mod stems;
mod sync;
mod video;

pub use appearance::AppearanceSettingsPage;
pub use audio::{stats_text, AudioSettingsModel, AudioSettingsPage, AudioStats, DeviceChoice};
pub use automix::{
    length_label, AutomixControl, AutomixSettingsPage, QueueChoice, LENGTH_CHOICES, STYLE_LABELS,
};
pub use broadcast::{BroadcastHost, BroadcastSettingsPage, BITRATE_CHOICES};
pub use connector::{ConnectorHost, ConnectorSettingsPage};
pub use discord::{
    DiscordHost, DiscordSettingsPage, DISCORD_NEEDS_CONSENT, DISCORD_NEEDS_TOKEN,
    DISCORD_NEEDS_VOICE,
};
pub use dmx::{DmxHost, DmxSettingsPage};
pub use dvs::{export_timecode, DvsHost, DvsSettingsPage, EXPORT_SAMPLE_RATES};
pub use learn_targets::{learn_group, learnable_targets};
pub use library::{LibraryControl, LibrarySettingsPage};
pub use lighting::{LightingHost, LightingSettingsPage};
pub use link::{LinkHost, LinkSettingsPage};
pub use midi::{
    LearnOptions, MidiHost, MidiInputs, MidiPage, MidiSettingsPage, LEARN_CONTROLS,
};
pub use osc::{OscHost, OscSettingsPage};
pub use panel::{PageKind, SettingsPanel};
pub use plugins::{
    ClapStatus, PluginHost, PluginLatency, PluginParam, PluginSession, PluginWindow,
    PluginWindowMode, PluginsSettingsPage,
};
pub use record::{RecordHost, RecordSettingsPage, FORMAT_LABELS as RECORD_FORMAT_LABELS};
pub use stems::{
    device_words, format_gib, live_device_choices, live_tier_choices, tier_words, LiveChoice,
    StemsSettingsPage, GPU_NOTE, UNHOSTED_NOTE,
};

pub use sync::{sync_mode_label, sync_mode_note, KeepEvent, SYNC_MODE_ORDER};
pub use video::{VideoHost, VideoSettingsPage};

/// An error from a layer the settings page does not name (the audio device, the MIDI service, the
/// plugin host). The owning crate's error goes in boxed; its display text is shown as is.
pub type OpaqueError = Box<dyn std::error::Error + Send + Sync>;

/// Why a settings change was refused. The display text is shown to the user.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// The audio layer refused the change, or the device would not open with it.
    #[error("{0}")]
    Audio(#[source] OpaqueError),
    /// The MIDI service refused to load or save the controller map.
    #[error("{0}")]
    Midi(#[source] OpaqueError),
    /// The plugin host failed to reload or to load or unload a plugin.
    #[error("{0}")]
    Plugin(#[source] OpaqueError),
    #[error(transparent)]
    Library(#[from] LibraryError),
    #[error("The library is not available")]
    LibraryUnavailable,
    #[error("no watch folders available")]
    NoWatchFolders,
    #[error("import is not available")]
    ImportUnavailable,
    #[error("Plugins are not available")]
    PluginsUnavailable,
    #[error("stem separation is not available")]
    StemsUnavailable,
    /// The stem cache or its index failed.
    #[error("{0}")]
    Stems(#[source] OpaqueError),
    /// The model is not ready; the text says why (it is shown in the Library page).
    #[error("{0}")]
    StemsNotReady(String),
    /// The track's content hash is still empty (ingest has not finished), so its stems cannot be
    /// keyed in the cache.
    #[error("track has no content hash yet — wait for ingest to finish")]
    TrackNotHashed,
    /// A stored value does not fit the field it is written to.
    #[error("{field} is out of range")]
    InvalidValue { field: &'static str },
    /// A broadcast setting the broadcaster would refuse; the text says why.
    #[error("{0}")]
    Broadcast(String),
    /// A connector setting the server would refuse, or no token could be made.
    #[error("{0}")]
    Connector(String),
    /// A lighting setting that cannot be used; the text says why.
    #[error("{0}")]
    Lighting(String),
    /// Something the Discord bot needs is missing, or its token was refused.
    #[error("{0}")]
    Discord(String),
    #[error("unknown theme '{id}'")]
    UnknownTheme { id: String },
    #[error("no built-in plugin '{id}'")]
    NoBuiltinPlugin { id: String },
    #[error("plugin '{id}' is not loaded")]
    PluginNotLoaded { id: String },
}

/// Result of a settings change. `Ok(true)` when the stored value changed.
pub type SettingsResult<T = bool> = Result<T, SettingsError>;

/// Assigns and reports whether the value changed.
fn set_if_changed<T: PartialEq>(slot: &mut T, value: T) -> bool {
    if *slot == value {
        false
    } else {
        *slot = value;
        true
    }
}
