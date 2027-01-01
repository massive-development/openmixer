//! The Tauri commands the front end calls. Tauri runs them on the main thread or, for the ones
//! marked `async`, on its async runtime; never on the audio thread. None waits on a plugin.

use crate::artwork::ArtworkStore;
use crate::bench::BenchRun;
use crate::controls::{control_dtos, ControlDto};
use crate::deck_info::{self, DeckInfo, ZoomPlanDto};
use crate::decks::Decks;
use crate::devices::{
    DevicesHost, MappingChange, MappingPage, MidiChange, MidiPage, PluginsChange, PluginsPage, View,
};
use crate::drive::{parse_layout, write_json_atomic, DriveLayout};
use crate::fx::FxRackDto;
use crate::instruments::{Instruments, SamplerDto, StemAction, StemsDto};
use crate::library::LibraryQueue;
use crate::settings::{
    with_host, AppearanceChange, AppearancePage, AppearanceResult, AudioChange, AudioPage,
    AutomixChange, AutomixPage, BroadcastChange, BroadcastPage, ConnectorChange, ConnectorPage,
    ConnectorStatus, DiscordChange, DiscordPage, DiscordStatus, DmxChange, DmxPage, DvsChange,
    DvsPage, DvsStatus, LightingChange, LightingPage, LightingStatus, OscChange, OscPage,
    OutputStatus, RecordChange, RecordPage, SyncChange, SyncPage, VideoChange, VideoFeedSlot,
    VideoFrameDto, VideoPage, VideoStatus,
};
use crate::settings::{LaserChange, LaserPage, LaserStatusDto};
use crate::settings::{LinkChange, LinkPage, LinkStatusDto};
use crate::settings::{TimecodeChange, TimecodePage, TimecodeStatusDto};
use crate::stream::{PacketSink, StreamConfig};
use crate::stream_slot::StreamSlot;
use crate::strip_ink::StripInkDto;
use crate::video_output::{self, TauriScreen, VideoOutput, VideoOutputStatus};
use crate::ShellTheme;
use om_core::ParameterRouter;
use om_engine::DjEngine;
use om_ui::binding::MixerBinding;
use om_ui::stem_queue::StemChange;
use om_ui_bridge::{
    dispatch_control, fx_controls, slice_controls, FILL, MIN_HALF_PX, PLAYED_BRIGHTNESS,
};
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use tauri::ipc::{Channel, InvokeResponseBody, Response};
use tauri::Manager;
use tauri::{AppHandle, State};

/// What the commands share for the life of the window.
pub(crate) struct ShellState {
    /// The active theme; an appearance edit replaces it.
    pub(crate) theme: Mutex<ShellTheme>,
    pub(crate) config: RunConfig,
    /// Set for a `--ui-bench` run.
    pub(crate) bench: Option<Arc<BenchRun>>,
    pub(crate) smoke_play: bool,
    pub(crate) ready: Arc<AtomicBool>,
    pub(crate) ready_signal: Sender<()>,
    pub(crate) streams: Arc<StreamSlot>,
    pub(crate) decks: Arc<Decks>,
    pub(crate) instruments: Arc<Instruments>,
    /// Calls on the library browser, which the control thread answers.
    pub(crate) library: Arc<LibraryQueue>,
    /// Cover art loaded on the worker the control thread owns.
    pub(crate) artwork: Arc<ArtworkStore>,
    /// `--ui-drive-out`: where `ui_layout` writes the layout map; `None` refuses it.
    pub(crate) drive_layout: Option<PathBuf>,
}

/// The waveform constants the shader shares with the GPUI strip.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WaveformStyle {
    /// Share of the half-height a full-scale column reaches.
    pub fill: f32,
    /// Brightness the played part keeps.
    pub played_brightness: f32,
    /// A column with any height reaches at least this far from the centre line, in px.
    pub min_half_px: f32,
    /// The fixed-seconds zoom steps a lane uses before a track's grid or phrase is known.
    pub zoom: ZoomPlanDto,
}

/// The active theme as one `:root` block of `--om-*` variables.
#[tauri::command]
pub fn theme_css(state: State<'_, ShellState>) -> String {
    crate::lock(&state.theme).css.clone()
}

/// The window's size in logical px, at start and after a resize; the `--om-*` block to apply when
/// that changed the density, and nothing otherwise.
#[tauri::command]
pub fn window_resized(width: u32, height: u32, state: State<'_, ShellState>) -> Option<String> {
    let side = |n: u32| i32::try_from(n).unwrap_or(i32::MAX);
    let theme = with_host(|host| host.window_resized((side(width), side(height))))
        .ok()
        .flatten()?;
    let css = theme.css.clone();
    *crate::lock(&state.theme) = theme;
    Some(css)
}

/// Why the last settings change was not saved, if it was not.
#[tauri::command]
pub fn save_notice() -> Option<String> {
    with_host(|host| host.save_notice()).ok().flatten()
}

/// How the shell runs the window, as the front end reads it once at start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunConfig {
    /// The front end proves the stream before it calls `ready`.
    pub smoke: bool,
    /// Seconds of frames to record (`--ui-bench`).
    pub bench_seconds: Option<u32>,
    /// The waveform lanes' frame cap; 0 is uncapped.
    pub fps_cap: u32,
    /// The notice the top bar shows (the mock device); null for none.
    pub banner: Option<String>,
    /// Whether the top bar shows the frame counter; when not, the front end does not compute it.
    pub hud: bool,
    /// A `--ui-drive-out` run: the front end sends its layout map through `ui_layout`.
    pub drive: bool,
    /// Start with the sampler drawer open.
    pub sampler_open: bool,
    /// Start with the FX strip open.
    pub fx_open: bool,
    /// Start deck A on its stems tab.
    pub stems_tab: bool,
    /// Open the settings overlay on this page at start (`--settings[=TAB]`); null keeps it closed.
    pub settings_tab: Option<String>,
}

/// The run's smoke, bench and frame-cap settings.
#[tauri::command]
pub fn run_config(state: State<'_, ShellState>) -> RunConfig {
    state.config.clone()
}

/// The bench run's frame statistics: checked, written, and the window exits (1 when refused).
#[tauri::command]
pub fn bench_done(
    app: AppHandle,
    state: State<'_, ShellState>,
    stats: serde_json::Value,
) -> Result<(), String> {
    let Some(bench) = &state.bench else {
        return Err("bench_done outside a --ui-bench run".to_owned());
    };
    let result = bench.finish(stats);
    match &result {
        Ok(()) => {
            tracing::info!(seconds = bench.seconds, out = %bench.out.display(), "bench written")
        }
        Err(error) => tracing::error!(%error, "bench refused"),
    }
    app.exit(if result.is_ok() { 0 } else { 1 });
    result
}

/// Whether the smoke run must start deck A through `control` before `ready`: a library loads it.
#[tauri::command]
pub fn smoke_play(state: State<'_, ShellState>) -> bool {
    state.smoke_play
}

/// Called by the front end after its first paint; a smoke run ends here with code 0.
#[tauri::command]
pub fn ready(app: AppHandle, state: State<'_, ShellState>) {
    state.ready.store(true, Ordering::Release);
    // The smoke watchdog may already have given up; nothing else listens.
    let _ = state.ready_signal.send(());
    tracing::info!(smoke = state.config.smoke, "front end ready");
    if state.config.smoke {
        app.exit(0);
    }
}

/// The waveform constants of the GPUI strip.
#[tauri::command]
pub fn waveform_style() -> WaveformStyle {
    WaveformStyle {
        fill: FILL,
        played_brightness: PLAYED_BRIGHTNESS,
        min_half_px: MIN_HALF_PX,
        zoom: deck_info::fallback_zoom_plan(),
    }
}

/// Deck `deck`'s waveform lane colours and marker sizes.
#[tauri::command]
pub fn strip_ink(deck: usize, state: State<'_, ShellState>) -> Result<StripInkDto, String> {
    crate::lock(&state.theme)
        .strip_inks
        .get(deck)
        .cloned()
        .ok_or_else(|| format!("no strip ink for deck {deck}"))
}

/// Writes one control: the id is parsed and validated here, off the audio thread.
#[tauri::command]
pub fn control(
    router: State<'_, Arc<ParameterRouter>>,
    id: String,
    value: f64,
) -> Result<(), String> {
    dispatch_control(&router, &id, value).map_err(|e| e.to_string())
}

/// Front-end keys to each control's id, range, default and kind, from the GPUI widget models.
#[tauri::command]
pub fn controls(
    engine: State<'_, Arc<DjEngine>>,
    router: State<'_, Arc<ParameterRouter>>,
) -> HashMap<String, ControlDto> {
    slice_specs(&engine, &router)
}

fn slice_specs(
    engine: &Arc<DjEngine>,
    router: &Arc<ParameterRouter>,
) -> HashMap<String, ControlDto> {
    let decks = u8::try_from(engine.num_decks()).unwrap_or(u8::MAX);
    let mixer = MixerBinding::typed(Arc::clone(engine), Arc::clone(router));
    let mut specs = slice_controls(&mixer, decks);
    specs.extend(fx_controls(&mixer));
    control_dtos(specs)
}

/// The controls' rectangles for an outside driver: checked, then written to the drive path.
#[tauri::command]
pub fn ui_layout(
    engine: State<'_, Arc<DjEngine>>,
    router: State<'_, Arc<ParameterRouter>>,
    state: State<'_, ShellState>,
    map: serde_json::Value,
) -> Result<(), String> {
    let Some(path) = &state.drive_layout else {
        return Err("ui_layout outside a --ui-drive-out run".to_owned());
    };
    let specs = slice_specs(&engine, &router);
    let result = parse_layout(map)
        .and_then(|layout| {
            let file = DriveLayout {
                layout: &layout,
                specs: &specs,
            };
            write_json_atomic(path, &file)
        })
        .map_err(|e| e.to_string());
    if let Err(error) = &result {
        tracing::warn!(%error, "layout map refused");
    }
    result
}

/// Streams snapshot packets into `channel` at 30 Hz, replacing any earlier stream.
#[tauri::command(async)]
pub fn start_stream(
    channel: Channel<InvokeResponseBody>,
    engine: State<'_, Arc<DjEngine>>,
    state: State<'_, ShellState>,
) -> Result<(), String> {
    let sink = ChannelSink(channel);
    let engine = Arc::clone(&engine);
    state
        .streams
        .start(engine, sink, StreamConfig::default())
        .map_err(|e| format!("could not start the stream: {e}"))
}

/// Deck `deck`'s peaks generation (u64 LE) then its packed waveform peaks, none while it has none.
#[tauri::command(async)]
pub fn deck_peaks(
    deck: usize,
    engine: State<'_, Arc<DjEngine>>,
    state: State<'_, ShellState>,
) -> Result<Response, String> {
    deck_info::deck_peaks(&state.decks, &engine, deck).map(Response::new)
}

/// Deck `deck`'s track info and peak layout.
#[tauri::command(async)]
pub fn deck_info(
    deck: usize,
    engine: State<'_, Arc<DjEngine>>,
    state: State<'_, ShellState>,
) -> Result<DeckInfo, String> {
    deck_info::deck_info(&state.decks, &engine, deck)
}

/// Track `track_id`'s cover: generation, kind, size and image bytes; generation 0 while it loads.
#[tauri::command(async)]
pub fn artwork(track_id: i64, state: State<'_, ShellState>) -> Response {
    let (generation, view) = state.artwork.request(track_id);
    Response::new(crate::artwork::encode_artwork(generation, &view))
}

/// Queues a load of the audio file at `path` into `deck`. The control thread runs it within a
/// tick: the deck then changes (`deck-changed`), or `load-failed` says why it did not.
#[tauri::command]
pub fn load_file(deck: usize, path: String, state: State<'_, ShellState>) -> Result<(), String> {
    state.decks.request_load(deck, PathBuf::from(path))
}

/// The sampler's pads and the selected pad's controls, as the strip draws them.
#[tauri::command]
pub fn sampler_state(state: State<'_, ShellState>) -> SamplerDto {
    state.instruments.sampler_dto()
}

/// Every FX rack as the engine has it now; changes come as `fx-state` events.
#[tauri::command]
pub fn fx_state(state: State<'_, ShellState>) -> Vec<FxRackDto> {
    state.instruments.fx_dtos()
}

/// Presses `pad` (and selects it) with `velocity`; it is held until `sampler_release`.
#[tauri::command]
pub fn sampler_press(
    pad: usize,
    velocity: f32,
    state: State<'_, ShellState>,
) -> Result<(), String> {
    let velocity = velocity.clamp(0.0, 1.0);
    state.instruments.sampler_action(|s| {
        if s.press_held(pad, velocity) {
            Ok(())
        } else {
            Err(format!("no pad {pad}"))
        }
    })
}

/// Lets go of the held pad; a gate pad's voices end, the other modes ignore it.
#[tauri::command]
pub fn sampler_release(state: State<'_, ShellState>) -> Result<(), String> {
    state
        .instruments
        .sampler_action(|s| -> Result<_, String> { Ok(s.release_held()) })
}

/// Selects `pad` without playing it.
#[tauri::command]
pub fn sampler_select(pad: usize, state: State<'_, ShellState>) -> Result<(), String> {
    state.instruments.sampler_action(|s| {
        if s.select(pad) {
            Ok(())
        } else {
            Err(format!("no pad {pad}"))
        }
    })
}

/// Moves the selected pad to its next mode (one-shot, gate, loop).
#[tauri::command]
pub fn sampler_cycle_mode(state: State<'_, ShellState>) -> Result<(), String> {
    state
        .instruments
        .sampler_action(|s| s.cycle_mode(s.selected()))
}

/// Sets the selected pad's gain (linear; the engine clamps it to its ceiling).
#[tauri::command]
pub fn sampler_set_gain(gain: f32, state: State<'_, ShellState>) -> Result<(), String> {
    state
        .instruments
        .sampler_action(|s| s.set_gain(s.selected(), gain))
}

/// Sets the selected pad's pitch in semitones (the engine clamps it to its limit).
#[tauri::command]
pub fn sampler_set_pitch(semitones: f32, state: State<'_, ShellState>) -> Result<(), String> {
    state
        .instruments
        .sampler_action(|s| s.set_pitch(s.selected(), semitones))
}

/// Copies the audio file at `path` into the bank and decodes it onto `pad`.
#[tauri::command]
pub fn sampler_load(pad: usize, path: String, state: State<'_, ShellState>) -> Result<(), String> {
    state.instruments.load_pad(pad, &PathBuf::from(path))
}

/// Empties `pad`.
#[tauri::command]
pub fn sampler_clear(pad: usize, state: State<'_, ShellState>) -> Result<(), String> {
    state.instruments.sampler_action(|s| s.clear(pad))
}

/// Stops every sounding pad.
#[tauri::command]
pub fn sampler_stop_all(state: State<'_, ShellState>) -> Result<(), String> {
    state.instruments.sampler_action(|s| -> Result<(), String> {
        s.stop_all();
        Ok(())
    })
}

/// Deck `deck`'s stems as the control thread last reported them.
#[tauri::command]
pub fn stems_state(deck: usize, state: State<'_, ShellState>) -> Option<StemsDto> {
    state.instruments.stems_latest(deck)
}

/// Sets one stem's volume (linear gain, clamped to the engine's range).
#[tauri::command]
pub fn stem_volume(
    deck: usize,
    stem: usize,
    gain: f64,
    state: State<'_, ShellState>,
) -> Result<(), String> {
    state
        .instruments
        .stem_change(deck, StemChange::Volume { stem, gain })
}

/// Sets one stem's sweep filter, -1 (low-pass) to +1 (high-pass).
#[tauri::command]
pub fn stem_filter(
    deck: usize,
    stem: usize,
    position: f64,
    state: State<'_, ShellState>,
) -> Result<(), String> {
    state
        .instruments
        .stem_change(deck, StemChange::Filter { stem, position })
}

/// Flips one stem's mute. Changes made while live stems separate wait until they are ready.
#[tauri::command]
pub fn stem_mute(deck: usize, stem: usize, state: State<'_, ShellState>) -> Result<(), String> {
    state
        .instruments
        .stem_change(deck, StemChange::ToggleMute { stem })
}

/// Solos one stem, or ends the solo when it already is the one.
#[tauri::command]
pub fn stem_solo(deck: usize, stem: usize, state: State<'_, ShellState>) -> Result<(), String> {
    state
        .instruments
        .stem_change(deck, StemChange::Solo { stem })
}

/// Unmutes every stem at unity gain with the filters off.
#[tauri::command]
pub fn stem_all_on(deck: usize, state: State<'_, ShellState>) -> Result<(), String> {
    state.instruments.stem_change(deck, StemChange::AllOn)
}

/// 'Load stems' / 'Stems off' for the deck's track; the control thread runs it within a tick.
#[tauri::command]
pub fn stem_toggle(deck: usize, state: State<'_, ShellState>) -> Result<(), String> {
    state.instruments.queue(StemAction::Toggle(deck))
}

/// Separates the deck's track into stems; progress shows in `stems_state`.
#[tauri::command]
pub fn stem_prepare(deck: usize, state: State<'_, ShellState>) -> Result<(), String> {
    state.instruments.queue(StemAction::Prepare(deck))
}

/// The audio settings page as it stands.
#[tauri::command]
pub fn audio_settings() -> Result<AudioPage, String> {
    with_host(|host| host.audio())
}

/// One edit of the audio page: saved and applied, then the page as it stands.
#[tauri::command]
pub fn audio_change(change: AudioChange) -> Result<AudioPage, String> {
    with_host(|host| host.change_audio(change))?
}

/// The Automix settings page as it stands.
#[tauri::command]
pub fn automix_settings() -> Result<AutomixPage, String> {
    with_host(|host| host.automix())
}

/// One edit of the Automix page: stored, pushed to the running controller and saved.
#[tauri::command]
pub fn automix_change(change: AutomixChange) -> Result<AutomixPage, String> {
    with_host(|host| host.change_automix(change))?
}

/// The Recording settings page as it stands.
#[tauri::command]
pub fn record_settings() -> Result<RecordPage, String> {
    with_host(|host| host.record())
}

/// One edit of the Recording page: stored, pushed to the recorder and saved.
#[tauri::command]
pub fn record_change(change: RecordChange) -> Result<RecordPage, String> {
    with_host(|host| host.change_record(change))?
}

/// The Broadcast settings page as it stands.
#[tauri::command]
pub fn broadcast_settings() -> Result<BroadcastPage, String> {
    with_host(|host| host.broadcast())
}

/// One edit of the Broadcast page: stored, pushed to the broadcaster and saved.
#[tauri::command]
pub fn broadcast_change(change: BroadcastChange) -> Result<BroadcastPage, String> {
    with_host(|host| host.change_broadcast(change))?
}

/// The Connector settings page as it stands.
#[tauri::command]
pub fn connector_settings() -> Result<ConnectorPage, String> {
    with_host(|host| host.connector())
}

/// One edit of the Connector page: stored, followed by the server and saved.
#[tauri::command]
pub fn connector_change(change: ConnectorChange) -> Result<ConnectorPage, String> {
    with_host(|host| host.change_connector(change))?
}

/// The live connector status, for the page's polling.
#[tauri::command]
pub fn connector_status() -> Result<ConnectorStatus, String> {
    with_host(|host| host.connector_status())
}

/// The Discord bot settings page as it stands.
#[tauri::command]
pub fn discord_settings() -> Result<DiscordPage, String> {
    with_host(|host| host.discord())
}

/// One edit of the Discord page: stored, followed by the bot and saved.
#[tauri::command]
pub fn discord_change(change: DiscordChange) -> Result<DiscordPage, String> {
    with_host(|host| host.change_discord(change))?
}

/// The live bot status, for the page's polling.
#[tauri::command]
pub fn discord_status() -> Result<DiscordStatus, String> {
    with_host(|host| host.discord_status())
}

/// The DMX settings page as it stands.
#[tauri::command]
pub fn dmx_settings() -> Result<DmxPage, String> {
    with_host(|host| host.dmx())
}

/// One edit of the DMX page: stored, followed by the output and saved.
#[tauri::command]
pub fn dmx_change(change: DmxChange) -> Result<DmxPage, String> {
    with_host(|host| host.change_dmx(change))?
}

/// The DMX output's status, for the page's polling.
#[tauri::command]
pub fn dmx_status() -> Result<OutputStatus, String> {
    with_host(|host| host.dmx_status())
}

/// The OSC settings page as it stands.
#[tauri::command]
pub fn osc_settings() -> Result<OscPage, String> {
    with_host(|host| host.osc())
}

/// One edit of the OSC page: stored, followed by the output and saved.
#[tauri::command]
pub fn osc_change(change: OscChange) -> Result<OscPage, String> {
    with_host(|host| host.change_osc(change))?
}

/// The OSC output's status, for the page's polling.
#[tauri::command]
pub fn osc_status() -> Result<OutputStatus, String> {
    with_host(|host| host.osc_status())
}

/// The Link settings page as it stands.
#[tauri::command]
pub fn link_settings() -> Result<LinkPage, String> {
    with_host(|host| host.link())
}

/// One edit of the Link page: stored, followed by the output and saved.
#[tauri::command]
pub fn link_change(change: LinkChange) -> Result<LinkPage, String> {
    with_host(|host| host.change_link(change))?
}

/// The live Link status, for the page's polling.
#[tauri::command]
pub fn link_status() -> Result<LinkStatusDto, String> {
    with_host(|host| host.link_status())
}

/// The Lighting settings page as it stands.
#[tauri::command]
pub fn lighting_settings() -> Result<LightingPage, String> {
    with_host(|host| host.lighting())
}

/// One edit of the Lighting page: stored, followed by the output and saved.
#[tauri::command]
pub fn lighting_change(change: LightingChange) -> Result<LightingPage, String> {
    with_host(|host| host.change_lighting(change))?
}

/// The live lighting status, for the page's polling.
#[tauri::command]
pub fn lighting_status() -> Result<LightingStatus, String> {
    with_host(|host| host.lighting_status())
}

/// Starts the device's audio sync setup and returns at once; the page polls for the result.
#[tauri::command]
pub fn lighting_setup_audio_sync() -> Result<LightingStatus, String> {
    with_host(|host| host.setup_lighting_audio_sync())?
}

/// The Timecode settings page as it stands.
#[tauri::command]
pub fn timecode_settings() -> Result<TimecodePage, String> {
    with_host(|host| host.timecode())
}

/// One edit of the Timecode page: stored, followed by the output and saved.
#[tauri::command]
pub fn timecode_change(change: TimecodeChange) -> Result<TimecodePage, String> {
    with_host(|host| host.change_timecode(change))?
}

/// The live timecode status, for the page's polling.
#[tauri::command]
pub fn timecode_status() -> Result<TimecodeStatusDto, String> {
    with_host(|host| host.timecode_status())
}

/// The Laser settings page as it stands.
#[tauri::command]
pub fn laser_settings() -> Result<LaserPage, String> {
    with_host(|host| host.laser())
}

/// One edit, arm or disarm of the Laser page.
#[tauri::command]
pub fn laser_change(change: LaserChange) -> Result<LaserPage, String> {
    with_host(|host| host.change_laser(change))?
}

/// The live laser status, for the page's polling.
#[tauri::command]
pub fn laser_status() -> Result<LaserStatusDto, String> {
    with_host(|host| host.laser_status())
}

/// Searches the network for devices and returns at once; the page polls for what answered.
#[tauri::command]
pub fn lighting_discover() -> Result<LightingStatus, String> {
    with_host(|host| host.discover_lighting())
}

/// The DVS settings page as it stands.
#[tauri::command]
pub fn dvs_settings() -> Result<DvsPage, String> {
    with_host(|host| host.dvs())
}

/// One edit of the DVS page: stored, applied to the running DVS and saved.
#[tauri::command]
pub fn dvs_change(change: DvsChange) -> Result<DvsPage, String> {
    with_host(|host| host.change_dvs(change))?
}

/// The live DVS status, for the page's polling.
/// Writes the timecode WAV on a blocking thread; a long side takes a moment.
#[tauri::command]
pub async fn dvs_export(path: String, seconds: u32, sample_rate: u32) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        om_ui::settings::export_timecode(std::path::Path::new(&path), seconds, sample_rate)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn dvs_status() -> Result<DvsStatus, String> {
    with_host(|host| host.dvs_status())
}

/// The input devices DVS can listen to.
#[tauri::command]
pub fn dvs_devices() -> Result<Vec<String>, String> {
    with_host(|host| host.dvs_devices())
}

/// The Video settings page as it stands.
#[tauri::command]
pub fn video_settings() -> Result<VideoPage, String> {
    with_host(|host| host.video())
}

/// One edit of the Video page: stored, applied to the running video and saved. A changed
/// display or fullscreen choice moves the output window.
#[tauri::command]
pub fn video_change(app: AppHandle, change: VideoChange) -> Result<VideoPage, String> {
    let moves_output = matches!(
        change,
        VideoChange::OutputDisplay(_) | VideoChange::OutputFullscreen(_)
    );
    let page = with_host(|host| host.change_video(change))??;
    if moves_output {
        let output = app.state::<Arc<VideoOutput>>();
        output.apply(
            &TauriScreen(app.clone()),
            &page.output_display,
            page.output_fullscreen,
        )?;
    }
    Ok(page)
}

/// Opens the video output window on the chosen display, or moves the open one there.
#[tauri::command(async)]
pub fn video_output_open(app: AppHandle) -> Result<(), String> {
    let (display, fullscreen) = app.state::<VideoFeedSlot>().get()?.output_choice();
    video_output::open(&app, &display, fullscreen)
}

#[tauri::command(async)]
pub fn video_output_close(app: AppHandle) {
    let output = app.state::<Arc<VideoOutput>>();
    output.close(&TauriScreen(app.clone()));
}

/// The connected displays and where the output window stands.
#[tauri::command(async)]
pub fn video_output_state(app: AppHandle) -> VideoOutputStatus {
    let output = app.state::<Arc<VideoOutput>>();
    output.status(&TauriScreen(app.clone()))
}

/// The newest frame for the output window: see [`video_output::video_packet`].
#[tauri::command(async)]
pub fn video_output_frame(app: AppHandle, after: u64, planar: bool) -> Result<Response, String> {
    let packet = app
        .state::<VideoFeedSlot>()
        .get()?
        .output_packet(after, planar);
    if packet.len() > video_output::PACKET_HEADER_LEN {
        app.state::<Arc<VideoOutput>>().delivered();
    }
    Ok(Response::new(packet))
}

/// The live video status, for the page's polling.
#[tauri::command]
pub fn video_status() -> Result<VideoStatus, String> {
    with_host(|host| host.video_status())
}

/// The latest mixed frame for the preview, if there is one. It runs off the window's thread:
/// scaling and PNG-encoding a frame takes milliseconds.
#[tauri::command(async)]
pub fn video_frame(app: AppHandle) -> Result<Option<VideoFrameDto>, String> {
    Ok(app.state::<VideoFeedSlot>().get()?.preview())
}

/// The Sync settings page as it stands.
#[tauri::command]
pub fn sync_settings() -> Result<SyncPage, String> {
    with_host(|host| host.sync())
}

/// One edit of the Sync page: stored, pushed to the engine and saved.
#[tauri::command]
pub fn sync_change(change: SyncChange) -> Result<SyncPage, String> {
    with_host(|host| host.change_sync(change))?
}

/// Runs `f` on the app's MIDI, mapping and plugins host.
fn with_devices<R>(f: impl FnOnce(&dyn DevicesHost) -> R) -> Result<R, String> {
    with_host(|host| host.devices().map(f))?
        .ok_or_else(|| "MIDI and plugins are not available".to_owned())
}

/// The MIDI page as it stands; also where a finished MIDI learn reports.
#[tauri::command]
pub fn midi_page() -> Result<View<MidiPage>, String> {
    with_devices(|d| d.midi())
}

/// One edit of the MIDI page, then the page.
#[tauri::command]
pub fn midi_change(change: MidiChange) -> Result<View<MidiPage>, String> {
    with_devices(|d| d.change_midi(change))
}

/// The mapping editor as it stands.
#[tauri::command]
pub fn mapping_page() -> Result<View<MappingPage>, String> {
    with_devices(|d| d.mapping())
}

/// One edit of the mapping editor, then the page.
#[tauri::command]
pub fn mapping_change(change: MappingChange) -> Result<View<MappingPage>, String> {
    with_devices(|d| d.change_mapping(change))
}

/// The plugins page as it stands.
#[tauri::command]
pub fn plugins_page() -> Result<View<PluginsPage>, String> {
    with_devices(|d| d.plugins())
}

/// One edit of the plugins page, then the page.
#[tauri::command]
pub fn plugins_change(change: PluginsChange) -> Result<View<PluginsPage>, String> {
    with_devices(|d| d.change_plugins(change))
}

/// Opens loaded plugin `id`'s own window; says what happened, or why the page's Parameters panel
/// is the way in. Runs on the main thread (a synchronous command), where windows are made.
#[tauri::command]
pub fn open_plugin_window(
    id: String,
    window: tauri::WebviewWindow,
    app: tauri::AppHandle,
) -> Result<String, String> {
    let source = with_devices(|d| d.plugin_window(&id))?
        .ok_or_else(|| "This plugin has no window of its own; use Parameters.".to_owned())?;
    crate::plugin_window::open(&app, &window, &id, source)
}

/// The appearance settings page as it stands.
#[tauri::command]
pub fn appearance_settings() -> Result<AppearancePage, String> {
    with_host(|host| host.appearance())
}

/// One edit of the appearance page; the shell keeps the new theme for `theme_css` and `strip_ink`
/// and returns it so the front end can switch at once.
#[tauri::command]
pub fn appearance_change(
    change: AppearanceChange,
    state: State<'_, ShellState>,
) -> Result<AppearanceResult, String> {
    let result = with_host(|host| host.change_appearance(change))??;
    *crate::lock(&state.theme) = ShellTheme {
        css: result.css.clone(),
        strip_inks: result.strip_inks.clone(),
    };
    Ok(result)
}

/// Raw packets into the front end's channel; a failed send means the webview is gone.
struct ChannelSink(Channel<InvokeResponseBody>);

impl PacketSink for ChannelSink {
    fn send(&mut self, bytes: &[u8]) -> bool {
        self.0.send(InvokeResponseBody::Raw(bytes.to_vec())).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_for(settings_tab: Option<&str>, banner: Option<&str>) -> RunConfig {
        RunConfig {
            smoke: false,
            bench_seconds: None,
            fps_cap: 60,
            banner: banner.map(str::to_owned),
            hud: true,
            drive: false,
            sampler_open: false,
            fx_open: false,
            stems_tab: false,
            settings_tab: settings_tab.map(str::to_owned),
        }
    }

    fn config(banner: Option<&str>) -> String {
        serde_json::to_string(&config_for(None, banner)).unwrap()
    }

    #[test]
    fn the_run_config_names_the_banner_or_null() {
        assert!(config(Some("Demo mode")).contains("\"banner\":\"Demo mode\""));
        assert!(config(None).contains("\"banner\":null"));
        assert!(config(None).contains("\"hud\":true"));
        assert!(config(None).contains("\"drive\":false"));
        assert!(config(None).contains("\"settingsTab\":null"));
    }

    #[test]
    fn the_run_config_passes_the_settings_tab_to_the_front_end() {
        let json = serde_json::to_string(&config_for(Some("midi"), None)).unwrap();
        assert!(json.contains("\"settingsTab\":\"midi\""), "{json}");
    }

    #[test]
    fn waveform_style_carries_the_fallback_zoom_plan() {
        let style = waveform_style();
        assert_eq!(style.fill, FILL);
        assert_eq!(style.zoom.source, "seconds");
        assert_eq!(
            style.zoom.levels[style.zoom.default_step].seconds, 8.0,
            "no track yet: the fixed 8 s default"
        );
        assert_eq!(style.zoom.levels[0].label, "4 s");
    }

    #[test]
    fn the_fallback_zoom_plan_matches_the_shared_fixture() {
        let expected: serde_json::Value = serde_json::from_str(include_str!(
            "../../../fixtures/ui-bridge/waveform-fallback.json"
        ))
        .unwrap();
        let actual = serde_json::to_value(deck_info::fallback_zoom_plan()).unwrap();
        assert_eq!(actual, expected);
    }

    /// The settings host is thread-local to the window's thread; an `async` command runs on
    /// another one and would always be refused.
    #[test]
    fn no_async_command_reads_the_settings_host() {
        for (name, source) in [
            ("commands.rs", include_str!("commands.rs")),
            ("header.rs", include_str!("header.rs")),
            ("library_commands.rs", include_str!("library_commands.rs")),
            ("library_settings.rs", include_str!("library_settings.rs")),
            ("stems_settings.rs", include_str!("stems_settings.rs")),
        ] {
            let commands = source.split("\nmod tests {").next().unwrap_or_default();
            for block in commands.split("#[tauri::command(async)]").skip(1) {
                let body = block.split("\n}").next().unwrap_or_default();
                assert!(!body.contains("with_host("), "{name}: {body}");
            }
        }
    }
}
