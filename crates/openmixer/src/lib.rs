#![forbid(unsafe_code)]

//! The app composition shared by the binary and the UI gate: engine, parameter router, theme
//! registry, preferences and the applier that pushes them into subsystems.

pub mod app_targets;
pub mod audio_settings;
pub mod automix_host;
pub mod automix_queue;
pub mod automix_service;
pub mod automix_settings;
pub mod broadcast_service;
pub mod connector_service;
pub mod discord_service;
pub mod error;
pub mod flags;

pub use error::AppError;
pub mod composition;
pub mod control_timer;
pub mod demo_map;
pub mod demo_scene;
pub mod device_choices;
pub mod dmx_service;
pub mod dvs_service;
pub mod engine_state;
pub mod hid_service;
pub mod hid_tool;
pub mod laser_level;
pub mod laser_service;
pub mod library_smoke;
pub mod lighting_service;
pub mod link_service;
pub mod live_setup;
pub mod live_stems;
pub mod logging;
pub mod midi;
pub mod midi_sim;
pub mod midi_tool;
pub mod net_output;
pub mod offline_hold;
pub mod osc_service;
pub mod plugin_slots;
pub mod plugin_state;
pub mod plugins;
pub mod record_service;
pub mod sampler_demo;
pub mod secret_store;
pub mod startup;
pub mod stems_host;
pub mod stems_smoke;
pub mod timecode_service;
pub mod video_service;
pub mod wiring;
