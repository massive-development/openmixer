//! The top bar's Automix strip, latency readout, loudness meter, Record and On air buttons: what
//! they show and what a press does. The view-models are om-ui's `AutomixBar`, `RecordBar`,
//! `BroadcastBar` and `LoudnessView`
//! (the labels and the rules for which button is offered, tested there); this module turns them into what the front end draws, and carries
//! the presses back to the app through a [`HeaderHost`]. The host is built by the binary, which
//! owns the automix service, the recorder and the preferences; its methods are called from Tauri's
//! command threads and must not block on the audio thread or the library.

use crate::commands::ShellState;
use crate::settings::{with_host, AutomixChange};
use om_core::{AutomixSnapshot, BroadcastSnapshot, RecordSnapshot};
use om_engine::{DjEngine, LoudnessReading};
use om_ui::automix_bar::{skip_name, AutomixBar};
use om_ui::broadcast_bar::BroadcastBar;
use om_ui::labels::latency_text;
use om_ui::library::hub::{SharedHub, SidebarLine};
use om_ui::preferences::AutomixPrefs;
use om_ui::record_bar::RecordBar;
use om_ui::settings::{length_label, stats_text, AudioStats, LENGTH_CHOICES};
use om_ui::sidebar::SidebarKind;
use om_ui::widgets::loudness::LoudnessView;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use tauri::State;

/// The three presses the automix bar offers, which the app sends as `automix.start`,
/// `automix.skip` and `automix.cancel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutomixAction {
    Start,
    Skip,
    Cancel,
}

impl AutomixAction {
    /// The router id the press goes to.
    pub fn id(self) -> &'static str {
        match self {
            Self::Start => "automix.start",
            Self::Skip => "automix.skip",
            Self::Cancel => "automix.cancel",
        }
    }
}

/// What the app gives the header: the snapshots and the presses. The Off | On switch and the
/// length chip are edits of the Automix settings, so they go through the settings host (one copy
/// of the preferences, whichever part edits it), not through here.
pub trait HeaderHost: Send + Sync {
    /// The automix controller's snapshot.
    fn automix(&self) -> AutomixSnapshot;
    /// The recorder's snapshot and the last start or stop failure (empty when none).
    fn record(&self) -> (RecordSnapshot, String);
    /// Start, Skip or Cancel.
    fn press_automix(&self, action: AutomixAction);
    /// The track to play next, or `None` to leave it to the queue.
    fn choose_next(&self, track_id: Option<i64>);
    /// The Record button and the `r` key: `record.toggle`.
    fn toggle_record(&self);
    /// The broadcaster's snapshot and the last failure (empty when none).
    fn broadcast(&self) -> (BroadcastSnapshot, String);
    /// The On air button: `broadcast.toggle`.
    fn toggle_broadcast(&self);
    /// Latency and load of the open device; a zero sample rate when none is open.
    fn audio(&self) -> AudioStats;
    /// What is wrong with the output (lost, or a stand-in for the stored device), if anything.
    fn audio_notice(&self) -> Option<String>;
    /// The master's loudness meter.
    fn loudness(&self) -> LoudnessReading;
    /// Starts the integrated loudness, the range and the true peak again.
    fn reset_loudness(&self);
    /// True while the laser is armed or connecting.
    fn laser_armed(&self) -> bool;
    /// The header's ARMED badge: `laser.disarm`.
    fn disarm_laser(&self);
    /// The main window is going: stops the laser for good. Quick, and safe to call again.
    fn shut_down_laser(&self);
}

/// The Automix strip as the front end draws it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomixBarDto {
    pub enabled: bool,
    /// A pick is loading, armed or mixing: the state word, progress, Skip and Cancel show.
    pub running: bool,
    /// Loading, Armed, Mixing and so on; shown while `running`.
    pub state: String,
    /// `Next: <title> · <bpm> BPM · <key>`, or `Next: Nothing queued`.
    pub next: String,
    /// 0 to 1 through the running transition.
    pub progress: f64,
    /// `12 beats left`; empty when no deck leads.
    pub remaining: String,
    /// The last error or the reason a plan was dropped; empty when none.
    pub error: String,
    /// What the next transition is waiting for or changed; empty when nothing.
    pub notice: String,
    /// Readiness gates and skipped tracks, one line each.
    pub reasons: Vec<String>,
    pub length_beats: i32,
    /// `16 beats`, or `Auto`.
    pub length_label: String,
    /// The length a press of the chip steps to.
    pub next_length_beats: i32,
    pub can_start: bool,
    pub can_skip: bool,
    pub can_cancel: bool,
}

/// The Record button as the front end draws it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordBarDto {
    pub recording: bool,
    pub failed: bool,
    /// `Record`, the elapsed time while recording, or `Stopped` after a failure.
    pub label: String,
    /// `12.3 MB` written so far.
    pub size: String,
    /// `12 frames dropped`; empty when none were.
    pub warning: String,
    /// `Low disk`, or empty.
    pub low_disk: String,
    pub dropped_frames: u64,
    pub peak_left: f32,
    pub peak_right: f32,
    pub error: String,
}

/// The On air button as the front end draws it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BroadcastBarDto {
    pub live: bool,
    pub connecting: bool,
    pub reconnecting: bool,
    pub failed: bool,
    /// `Go live`, `Connecting`, `Reconnecting`, `Live 01:15` or `Failed`.
    pub label: String,
    pub elapsed_ms: u64,
    pub bytes_sent: u64,
    pub dropped_frames: u64,
    pub bitrate_kbps: u32,
    /// `12.3 MB` sent, `128 kbit/s`, `2 frames dropped`: for the tooltip.
    pub detail: String,
    pub error: String,
}

/// The latency readout as the front end draws it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioBarDto {
    /// `13 ms  0 dropouts`, or `No audio`.
    pub label: String,
    /// The full figures, for the tooltip.
    pub detail: String,
    /// Dropouts since the device was opened, or no device at all.
    pub alert: bool,
    /// A device is open and playing.
    pub running: bool,
    /// What is wrong with the output; empty for nothing.
    pub notice: String,
}

/// The loudness meter as the front end draws it; levels are printed by the view-model.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LoudnessDto {
    /// 0 to 1 along the bars.
    pub momentary_fill: f32,
    pub short_term_fill: f32,
    pub momentary: String,
    pub short_term: String,
    pub integrated: String,
    pub range: String,
    pub true_peak: String,
    /// The true peak passed the EBU R128 limit since the last reset.
    pub clipping: bool,
    /// `12 frames dropped`; empty when none were.
    pub warning: String,
}

/// The parts of the header, read together.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HeaderState {
    pub automix: AutomixBarDto,
    pub record: RecordBarDto,
    pub broadcast: BroadcastBarDto,
    pub audio: AudioBarDto,
    pub loudness: LoudnessDto,
    /// The laser is armed or connecting: the header shows its badge.
    pub laser_armed: bool,
}

/// The length a press of the chip steps to: the next larger choice, wrapping to the first.
pub fn next_length(current: i32) -> i32 {
    LENGTH_CHOICES
        .iter()
        .copied()
        .find(|&beats| beats > current)
        .unwrap_or(LENGTH_CHOICES[0])
}

/// The Automix strip for `snapshot` and `prefs`.
pub fn automix_dto(snapshot: &AutomixSnapshot, prefs: &AutomixPrefs) -> AutomixBarDto {
    let bar = AutomixBar::new(snapshot, prefs);
    let actions = bar.actions();
    AutomixBarDto {
        enabled: bar.enabled,
        running: bar.running,
        state: bar.state.to_owned(),
        next: bar.next,
        progress: bar.progress,
        remaining: bar.remaining,
        error: bar.error,
        notice: bar.notice,
        reasons: bar.reasons,
        length_beats: bar.length_beats,
        length_label: length_label(bar.length_beats),
        next_length_beats: next_length(bar.length_beats),
        can_start: actions.start,
        can_skip: actions.skip,
        can_cancel: actions.cancel,
    }
}

/// The Record button for `snapshot`.
pub fn record_dto(snapshot: &RecordSnapshot, error: &str) -> RecordBarDto {
    let bar = RecordBar::new(snapshot, error);
    RecordBarDto {
        recording: bar.recording,
        failed: bar.failed,
        label: bar.label,
        size: bar.size,
        warning: bar.warning,
        low_disk: bar.low_disk,
        dropped_frames: snapshot.dropped_frames,
        peak_left: bar.peak_left,
        peak_right: bar.peak_right,
        error: bar.error,
    }
}

/// The On air button for `snapshot`.
pub fn broadcast_dto(snapshot: &BroadcastSnapshot, error: &str) -> BroadcastBarDto {
    let bar = BroadcastBar::new(snapshot, error);
    let detail: Vec<&str> = [&bar.sent, &bar.bitrate, &bar.warning]
        .into_iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .collect();
    BroadcastBarDto {
        live: bar.live,
        connecting: bar.connecting,
        reconnecting: bar.reconnecting,
        failed: bar.failed,
        detail: detail.join(", "),
        label: bar.label,
        elapsed_ms: (snapshot.elapsed_s.max(0.0) * 1000.0) as u64,
        bytes_sent: snapshot.bytes,
        dropped_frames: snapshot.dropped_frames,
        bitrate_kbps: snapshot.bitrate_kbps,
        error: bar.error,
    }
}

/// The latency readout for `stats`, with the output's `notice`.
pub fn audio_dto(stats: &AudioStats, notice: Option<String>) -> AudioBarDto {
    let open = stats.sample_rate > 0.0;
    AudioBarDto {
        label: if open {
            latency_text(stats.output_path_ms(), stats.xrun_count)
        } else {
            "No audio".to_owned()
        },
        detail: stats_text(stats, ""),
        alert: !open || stats.xrun_count > 0,
        running: open,
        notice: notice.unwrap_or_default(),
    }
}

/// The loudness meter for `reading`.
pub fn loudness_dto(reading: &LoudnessReading) -> LoudnessDto {
    let view = LoudnessView::from_reading(reading);
    LoudnessDto {
        momentary_fill: view.momentary_fill,
        short_term_fill: view.short_term_fill,
        momentary: view.momentary_text,
        short_term: view.short_term_text,
        integrated: view.integrated_text,
        range: view.range_text,
        true_peak: view.true_peak_text,
        clipping: view.clipping,
        warning: view.warning.unwrap_or_default(),
    }
}

/// The header as `host` has it now, with the stored Automix settings.
pub fn state(host: &dyn HeaderHost, prefs: &AutomixPrefs) -> HeaderState {
    let (record, error) = host.record();
    let (broadcast, broadcast_error) = host.broadcast();
    HeaderState {
        automix: automix_dto(&host.automix(), prefs),
        record: record_dto(&record, &error),
        broadcast: broadcast_dto(&broadcast, &broadcast_error),
        audio: audio_dto(&host.audio(), host.audio_notice()),
        loudness: loudness_dto(&host.loudness()),
        laser_armed: host.laser_armed(),
    }
}

/// What the control thread runs each tick (30 Hz) with the engine and the seconds since it
/// started: the automix runner's step. Built on that thread, so it may hold the library hub.
pub type Ticker = Box<dyn FnMut(&DjEngine, f64)>;

/// Builds the [`Ticker`] on the control thread, once the library hub exists. Not called for a run
/// with no library.
pub type TickSetup = Box<dyn FnOnce(&SharedHub) -> Ticker + Send>;

/// What the binary installs before the window runs: the host the commands call, and the step the
/// control thread runs beside the library (automix reads the library and the track loader, which
/// stay on that thread).
pub struct HeaderParts {
    pub host: Arc<dyn HeaderHost>,
    pub tick: Option<TickSetup>,
}

static INSTALLED: Mutex<Option<HeaderParts>> = Mutex::new(None);

/// Keeps `parts` for the next [`run`](crate::run); without it the header commands refuse and the
/// front end hides the strip. Not a parameter of `run`, so the pages that each add a part do not
/// all change its signature.
pub fn install_header(parts: HeaderParts) {
    *crate::lock(&INSTALLED) = Some(parts);
}

/// Takes what [`install_header`] kept.
pub(crate) fn take_installed() -> Option<HeaderParts> {
    crate::lock(&INSTALLED).take()
}

/// The header as it stands now, 10 Hz from the front end.
#[tauri::command]
pub fn header_state(slot: State<'_, HeaderSlot>) -> Result<HeaderState, String> {
    let host = slot.host()?;
    // The strip shows the stored length; without a settings host it shows the defaults.
    let prefs = with_host(|settings| settings.automix_prefs()).unwrap_or_default();
    Ok(state(host, &prefs))
}

/// The Off | On switch.
#[tauri::command]
pub fn automix_enable(on: bool, slot: State<'_, HeaderSlot>) -> Result<(), String> {
    slot.host()?;
    with_host(|settings| settings.change_automix(AutomixChange::Enabled(on)))?.map(drop)
}

/// The length chip: `beats` must be one of the usual choices.
#[tauri::command]
pub fn automix_length(beats: i32, slot: State<'_, HeaderSlot>) -> Result<(), String> {
    if !LENGTH_CHOICES.contains(&beats) {
        return Err(format!("{beats} beats is not a transition length"));
    }
    slot.host()?;
    with_host(|settings| settings.change_automix(AutomixChange::LengthBeats(beats)))?.map(drop)
}

/// A playlist the automix queue can play, labelled `Folder / Name`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistChoice {
    pub id: i64,
    pub label: String,
}

/// The library's playlists for the Automix page's queue source, in tree order.
#[tauri::command(async)]
pub fn automix_playlists(state: State<'_, ShellState>) -> Result<Vec<PlaylistChoice>, String> {
    state
        .library
        .call(|panel| playlist_choices(&panel.sidebar_lines()))
}

/// The playlists among the sidebar's lines (not folders), each labelled with the folders above it.
pub fn playlist_choices(lines: &[SidebarLine]) -> Vec<PlaylistChoice> {
    let mut folders: Vec<(usize, &str)> = Vec::new();
    let mut out = Vec::new();
    for line in lines {
        while folders
            .last()
            .is_some_and(|(depth, _)| *depth >= line.depth)
        {
            folders.pop();
        }
        match line.node.kind {
            SidebarKind::Folder => folders.push((line.depth, &line.node.label)),
            SidebarKind::Playlist => {
                let mut label: Vec<&str> = folders.iter().map(|(_, name)| *name).collect();
                label.push(&line.node.label);
                out.push(PlaylistChoice {
                    id: line.node.playlist_id,
                    label: label.join(" / "),
                });
            }
            _ => {}
        }
    }
    out
}

/// Start, Skip or Cancel.
#[tauri::command]
pub fn automix_press(action: AutomixAction, slot: State<'_, HeaderSlot>) -> Result<(), String> {
    slot.host()?.press_automix(action);
    Ok(())
}

/// One upcoming track as the Automix page lists it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomixCandidateDto {
    pub track_id: i64,
    pub title: String,
    /// `Artist · 124 BPM · 8A`, leaving out what is unknown.
    pub detail: String,
    pub chosen: bool,
}

/// The queue as the Automix page shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomixQueueDto {
    pub source: String,
    /// `In order, next is 3 of 12`, or `Shuffled`.
    pub order: String,
    pub upcoming: Vec<AutomixCandidateDto>,
    /// One line each: `Title: file is missing`.
    pub skips: Vec<String>,
    /// Analyses waited for and given up, and the last queue error; empty when none.
    pub notes: Vec<String>,
}

/// The queue page for `snapshot`.
pub fn automix_queue_dto(snapshot: &AutomixSnapshot) -> AutomixQueueDto {
    let queue = &snapshot.queue;
    let order = if queue.source.is_empty() {
        String::new()
    } else if !queue.in_order {
        "Shuffled".to_owned()
    } else if queue.total == 0 {
        "In order, the playlist is empty".to_owned()
    } else {
        format!("In order, next is {} of {}", queue.cursor + 1, queue.total)
    };
    let upcoming = queue
        .upcoming
        .iter()
        .map(|c| {
            let mut parts = Vec::new();
            if !c.artist.is_empty() {
                parts.push(c.artist.clone());
            }
            if let Some(bpm) = c.bpm {
                parts.push(format!("{bpm:.0} BPM"));
            }
            if !c.key.is_empty() {
                parts.push(c.key.clone());
            }
            AutomixCandidateDto {
                track_id: c.track_id,
                title: c.title.clone(),
                detail: parts.join(" · "),
                chosen: c.chosen,
            }
        })
        .collect();
    let mut notes = Vec::new();
    if queue.pending_analysis > 0 {
        notes.push(format!("{} waiting for analysis", queue.pending_analysis));
    }
    if queue.given_up > 0 {
        notes.push(format!("{} could not be analysed", queue.given_up));
    }
    if !queue.error.is_empty() {
        notes.push(queue.error.clone());
    }
    AutomixQueueDto {
        source: queue.source.clone(),
        order,
        upcoming,
        skips: queue
            .skips
            .iter()
            .map(|s| format!("{}: {}", skip_name(s), s.reason.label()))
            .collect(),
        notes,
    }
}

/// The queue, its skips and what is lined up.
#[tauri::command]
pub fn automix_queue(slot: State<'_, HeaderSlot>) -> Result<AutomixQueueDto, String> {
    Ok(automix_queue_dto(&slot.host()?.automix()))
}

/// Picks the track to play next; no id goes back to the queue's own choice.
#[tauri::command]
pub fn automix_choose_next(
    track_id: Option<i64>,
    slot: State<'_, HeaderSlot>,
) -> Result<(), String> {
    slot.host()?.choose_next(track_id);
    Ok(())
}

/// The Record button and the `r` key.
#[tauri::command]
pub fn record_toggle(slot: State<'_, HeaderSlot>) -> Result<(), String> {
    slot.host()?.toggle_record();
    Ok(())
}

/// The On air button.
#[tauri::command]
pub fn broadcast_toggle(slot: State<'_, HeaderSlot>) -> Result<(), String> {
    slot.host()?.toggle_broadcast();
    Ok(())
}

/// The ARMED badge. There is no command that arms from the header.
#[tauri::command]
pub fn laser_disarm(slot: State<'_, HeaderSlot>) -> Result<(), String> {
    slot.host()?.disarm_laser();
    Ok(())
}

/// The loudness panel's Reset button.
#[tauri::command]
pub fn loudness_reset(slot: State<'_, HeaderSlot>) -> Result<(), String> {
    slot.host()?.reset_loudness();
    Ok(())
}

/// The host the commands share; `None` for a run with no automix or recorder.
pub(crate) struct HeaderSlot(pub(crate) Option<Arc<dyn HeaderHost>>);

impl HeaderSlot {
    pub(crate) fn host(&self) -> Result<&dyn HeaderHost, String> {
        self.0
            .as_deref()
            .ok_or_else(|| "automix and recording are not available here".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_core::AutomixState;
    use om_core::{AutomixCandidate, AutomixQueueReport, AutomixSkip, AutomixSkipReason};

    fn running() -> AutomixSnapshot {
        AutomixSnapshot {
            enabled: true,
            state: AutomixState::Armed,
            next_track_title: "Night Drive".into(),
            next_track_bpm: Some(124.0),
            next_track_key: "8A".into(),
            progress: 0.25,
            remaining_beats: Some(31.6),
            ..Default::default()
        }
    }

    #[test]
    fn the_chip_steps_through_the_lengths_and_wraps() {
        assert_eq!(next_length(0), 8);
        assert_eq!(next_length(8), 16);
        assert_eq!(next_length(16), 32);
        assert_eq!(next_length(32), 0);
    }

    #[test]
    fn an_off_automix_offers_no_button() {
        let dto = automix_dto(&AutomixSnapshot::default(), &AutomixPrefs::default());
        assert!(!dto.enabled && !dto.running);
        assert!(!dto.can_start && !dto.can_skip && !dto.can_cancel);
    }

    #[test]
    fn an_armed_pick_offers_skip_and_cancel_but_not_start() {
        let dto = automix_dto(&running(), &AutomixPrefs::default());
        assert!(dto.running && dto.can_skip && dto.can_cancel && !dto.can_start);
        assert_eq!(dto.state, "Armed");
        assert_eq!(dto.next, "Next: Night Drive · 124.0 BPM · 8A");
        assert_eq!(dto.remaining, "32 beats left");
    }

    #[test]
    fn the_length_label_says_auto_for_zero() {
        let prefs = AutomixPrefs {
            length_beats: 0,
            ..AutomixPrefs::default()
        };
        assert_eq!(automix_dto(&running(), &prefs).length_label, "Auto");
        let prefs = AutomixPrefs {
            length_beats: 16,
            ..AutomixPrefs::default()
        };
        assert_eq!(automix_dto(&running(), &prefs).length_label, "16 beats");
    }

    #[test]
    fn the_record_button_carries_the_low_disk_warning() {
        let low = RecordSnapshot {
            recording: true,
            low_disk: true,
            ..Default::default()
        };
        assert_eq!(record_dto(&low, "").low_disk, "Low disk");
        assert_eq!(record_dto(&RecordSnapshot::default(), "").low_disk, "");
    }

    #[test]
    fn the_record_button_reads_idle_recording_and_failed() {
        let idle = record_dto(&RecordSnapshot::default(), "");
        assert_eq!((idle.recording, idle.label.as_str()), (false, "Record"));
        let live = record_dto(
            &RecordSnapshot {
                recording: true,
                elapsed_s: 75.0,
                bytes: 12_300_000,
                dropped_frames: 3,
                peak_left: 1.5,
                ..Default::default()
            },
            "",
        );
        assert_eq!(live.label, "01:15");
        assert_eq!(live.size, "12.3 MB");
        assert_eq!(live.warning, "3 frames dropped");
        assert_eq!(live.peak_left, 1.0, "a peak over full scale is clamped");
        let failed = record_dto(
            &RecordSnapshot {
                failed: true,
                ..Default::default()
            },
            "disk full",
        );
        assert_eq!((failed.failed, failed.label.as_str()), (true, "Stopped"));
        assert_eq!(failed.error, "disk full");
    }

    #[test]
    fn the_on_air_button_carries_the_counters_and_tooltip_parts() {
        let live = broadcast_dto(
            &BroadcastSnapshot {
                live: true,
                elapsed_s: 2.5,
                bytes: 40_000,
                bitrate_kbps: 128,
                ..Default::default()
            },
            "",
        );
        assert_eq!((live.label.as_str(), live.elapsed_ms), ("Live 00:02", 2500));
        assert_eq!(live.detail, "0.0 MB, 128 kbit/s");
        let failed = broadcast_dto(
            &BroadcastSnapshot {
                failed: true,
                ..Default::default()
            },
            "TLS: bad certificate",
        );
        assert!(failed.failed && failed.error.starts_with("TLS"));
    }

    fn line(kind: SidebarKind, depth: usize, label: &str, id: i64) -> SidebarLine {
        SidebarLine {
            depth,
            node: om_ui::sidebar::SidebarNode {
                kind,
                label: label.to_owned(),
                playlist_id: id,
                path: String::new(),
                children: Vec::new(),
            },
            selected: false,
        }
    }

    #[test]
    fn playlists_are_listed_with_the_folders_above_them() {
        let lines = [
            line(SidebarKind::AllTracks, 0, "All tracks", 0),
            line(SidebarKind::PlaylistGroup, 0, "Playlists", 0),
            line(SidebarKind::Playlist, 1, "Warm up", 3),
            line(SidebarKind::Folder, 1, "Sets", 9),
            line(SidebarKind::Folder, 2, "Club", 10),
            line(SidebarKind::Playlist, 3, "Peak", 4),
            line(SidebarKind::Playlist, 2, "Closing", 5),
            line(SidebarKind::WatchGroup, 0, "Watched", 0),
        ];
        let choices = playlist_choices(&lines);
        let labels: Vec<(i64, &str)> = choices.iter().map(|c| (c.id, c.label.as_str())).collect();
        assert_eq!(
            labels,
            [
                (3, "Warm up"),
                (4, "Sets / Club / Peak"),
                (5, "Sets / Closing")
            ]
        );
    }

    #[test]
    fn the_latency_readout_counts_the_block_and_flags_dropouts() {
        let mut stats = AudioStats {
            sample_rate: 48_000.0,
            buffer_size: 480,
            output_latency_ms: 3.0,
            ..AudioStats::default()
        };
        let clean = audio_dto(&stats, None);
        assert_eq!(clean.label, "13 ms  0 dropouts");
        assert!(!clean.alert);
        stats.xrun_count = 1;
        let dropped = audio_dto(&stats, None);
        assert_eq!(dropped.label, "13 ms  1 dropout");
        assert!(dropped.alert && dropped.detail.contains("dropouts 1"));
    }

    #[test]
    fn a_run_without_a_device_says_so() {
        let dto = audio_dto(&AudioStats::default(), None);
        assert_eq!(dto.label, "No audio");
        assert_eq!(dto.detail, "No audio device running");
        assert!(dto.alert && !dto.running && dto.notice.is_empty());
        let lost = audio_dto(&AudioStats::default(), Some("DJ disconnected.".to_owned()));
        assert_eq!(lost.notice, "DJ disconnected.");
    }

    #[test]
    fn the_loudness_meter_reads_silent_loud_and_dropped() {
        let silent = loudness_dto(&LoudnessReading::SILENT);
        assert_eq!(
            (silent.momentary.as_str(), silent.momentary_fill),
            ("—", 0.0)
        );
        assert!(!silent.clipping && silent.warning.is_empty());
        let loud = loudness_dto(&LoudnessReading {
            momentary_lufs: -9.04,
            short_term_lufs: -18.0,
            integrated_lufs: -10.0,
            loudness_range_lu: 4.26,
            true_peak_dbtp: [-3.0, 0.4],
            dropped_frames: 2,
            frames_measured: 48_000,
        });
        assert_eq!(loud.momentary, "-9.0");
        assert_eq!(
            (loud.short_term.as_str(), loud.short_term_fill),
            ("-18.0", 0.5)
        );
        assert_eq!(
            (loud.integrated.as_str(), loud.range.as_str()),
            ("-10.0", "4.3")
        );
        assert_eq!(loud.true_peak, "0.4");
        assert!(loud.clipping);
        assert_eq!(loud.warning, "2 frames dropped");
    }

    #[test]
    fn the_state_serialises_in_camel_case() {
        let json = serde_json::to_string(&HeaderState {
            automix: automix_dto(&running(), &AutomixPrefs::default()),
            record: record_dto(&RecordSnapshot::default(), ""),
            broadcast: broadcast_dto(&BroadcastSnapshot::default(), ""),
            audio: audio_dto(&AudioStats::default(), None),
            loudness: loudness_dto(&LoudnessReading::SILENT),
            laser_armed: true,
        })
        .unwrap();
        for key in [
            "\"alert\"",
            "\"laserArmed\"",
            "\"shortTermFill\"",
            "\"truePeak\"",
            "\"lengthBeats\"",
            "\"canSkip\"",
            "\"peakLeft\"",
            "\"droppedFrames\"",
            "\"elapsedMs\"",
            "\"bytesSent\"",
            "\"bitrateKbps\"",
        ] {
            assert!(json.contains(key), "{key}: {json}");
        }
    }

    #[test]
    fn an_action_reads_its_word_and_names_its_router_id() {
        let a: AutomixAction = serde_json::from_str("\"skip\"").unwrap();
        assert_eq!(a.id(), "automix.skip");
        assert!(serde_json::from_str::<AutomixAction>("\"explode\"").is_err());
    }

    #[test]
    fn the_queue_page_states_order_candidates_and_skips() {
        let mut snapshot = running();
        snapshot.queue = AutomixQueueReport {
            source: "Playlist: Friday".into(),
            in_order: true,
            cursor: 2,
            total: 12,
            upcoming: vec![AutomixCandidate {
                track_id: 7,
                title: "Night Drive".into(),
                artist: "Gen".into(),
                bpm: Some(124.0),
                key: "8A".into(),
                chosen: true,
            }],
            skips: vec![AutomixSkip {
                track_id: 3,
                title: "Lost".into(),
                reason: AutomixSkipReason::MissingFile,
            }],
            pending_analysis: 2,
            ..Default::default()
        };
        let dto = automix_queue_dto(&snapshot);
        assert_eq!(dto.order, "In order, next is 3 of 12");
        assert_eq!(dto.upcoming[0].detail, "Gen · 124 BPM · 8A");
        assert_eq!(dto.skips, ["Lost: file is missing"]);
        assert_eq!(dto.notes, ["2 waiting for analysis"]);
    }
}
