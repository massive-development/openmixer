//! The deck data the front end asks for: a deck's track info and its packed waveform peaks. Built
//! on Tauri's IPC threads from the shared deck state and the engine's control side.

use crate::decks::{DeckView, Decks, HotcueMeta};
use om_analysis::{arrange, StructureResult, VocalActivityResult};
use om_core::DeckFault;
use om_core::ParameterTarget;
use om_engine::grid::{BeatGrid, PhraseGrid};
use om_engine::DjEngine;
use om_ui::binding::DeckBinding;
use om_ui::library::{WaveformProgress, WaveformState};
use om_ui::waveform::{ZoomPlan, ZoomSource};
use om_ui::widgets::deck::TrackHeader;
use om_ui_bridge::{pack_partial_peaks, pack_peaks, peak_levels, PeakLevel};
use serde::Serialize;
use std::sync::Arc;

/// One analysed structure section on the deck's track, in source frames.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SectionHintDto {
    /// Analysis label: "intro", "build", "drop", "main", "breakdown" or "outro".
    pub label: String,
    pub start_frame: i64,
    pub end_frame: i64,
}

/// One vocal-activity region on the deck's track, in source frames; camelCase on the wire.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct VocalRegionDto {
    pub start_frame: i64,
    pub end_frame: i64,
    /// 0..1 confidence from the analyser.
    pub confidence: f32,
    /// True when the region is a full-mix estimate rather than a separated-stem detection.
    pub fallback: bool,
}

/// One zoom step: its width and the words that name it.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ZoomLevelDto {
    pub seconds: f64,
    pub label: String,
}

/// A deck's zoom steps: the track's phrases or bars, else fixed seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ZoomPlanDto {
    pub levels: Vec<ZoomLevelDto>,
    pub default_step: usize,
    /// "phrase", "bar" or "seconds".
    pub source: String,
}

impl From<&ZoomPlan> for ZoomPlanDto {
    fn from(plan: &ZoomPlan) -> Self {
        Self {
            levels: plan
                .levels
                .iter()
                .map(|level| ZoomLevelDto {
                    seconds: level.seconds,
                    label: level.label.clone(),
                })
                .collect(),
            default_step: plan.default_step,
            source: match plan.source {
                ZoomSource::Phrase => "phrase",
                ZoomSource::Bar => "bar",
                ZoomSource::Seconds => "seconds",
            }
            .to_owned(),
        }
    }
}

/// The fixed-seconds plan a lane uses before a track's grid or phrase is known.
pub fn fallback_zoom_plan() -> ZoomPlanDto {
    ZoomPlanDto::from(&ZoomPlan::fallback())
}

/// Where a deck's waveform display stands on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum WaveformStateDto {
    #[default]
    None,
    Pending,
    Partial,
    Complete,
    Failed,
}

/// The waveform progress the deck reports: state, covered share and snapshot order.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct WaveformProgressDto {
    pub state: WaveformStateDto,
    /// Share of the track shown by the waveform, 0..1.
    pub coverage: f64,
    /// Snapshot contract version; 0 when no progress is known.
    pub version: u32,
    /// Analysis attempt that produced the shown waveform; higher is newer.
    pub attempt: u64,
    /// Snapshot revision within the attempt; higher is newer.
    pub revision: u64,
}

impl From<WaveformProgress> for WaveformProgressDto {
    fn from(progress: WaveformProgress) -> Self {
        let state = match progress.state {
            WaveformState::None => WaveformStateDto::None,
            WaveformState::Pending => WaveformStateDto::Pending,
            WaveformState::Partial => WaveformStateDto::Partial,
            WaveformState::Complete => WaveformStateDto::Complete,
            WaveformState::Failed => WaveformStateDto::Failed,
        };
        Self {
            state,
            coverage: progress.coverage,
            version: progress.version,
            attempt: progress.attempt,
            revision: progress.revision,
        }
    }
}

/// A deck's track as the front end shows it; camelCase on the wire.
#[derive(Debug, Clone, PartialEq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckInfo {
    pub title: String,
    /// The library track loaded in the deck, for its cover art; null when empty or not from a library.
    pub track_id: Option<i64>,
    /// The title as GPUI's deck header prints it: the track's, or its empty-deck words.
    pub title_text: String,
    /// The key as GPUI's deck header prints it (its default notation), or `--`.
    pub key_text: String,
    pub artist: String,
    pub bpm: Option<f64>,
    pub key: Option<String>,
    /// Source frame of the grid's beat 0, a downbeat.
    pub first_beat_frame: Option<i64>,
    /// Beats per bar of the display grid (4 unless set manually).
    pub beats_per_bar: i32,
    /// Confidence 0..1 of the analysed grid; null for stored/manual grids.
    pub grid_confidence: Option<f64>,
    /// True when the analysed grid is below the low-confidence threshold.
    pub grid_low_confidence: bool,
    pub sample_rate: f64,
    pub num_samples: i64,
    /// False for a colourless silhouette (all height in the low byte).
    pub spectral: bool,
    pub levels: Vec<PeakLevelDto>,
    pub hotcues: Vec<Option<i64>>,
    /// The deck's main cue point in source frames, or null when unset.
    pub main_cue: Option<i64>,
    /// Stored colour and label per hot cue slot, aligned with `hotcues`.
    pub hotcue_meta: Vec<HotcueMetaDto>,
    /// Suggested cue positions in source frames, ascending; the DJ accepts or dismisses each.
    pub cue_suggestions: Vec<i64>,
    /// Structure sections on the track, aligned to the deck's grid when it has one; empty when the
    /// track has no structure or no known sample rate.
    pub sections: Vec<SectionHintDto>,
    /// Vocal-activity regions on the track in source frames; empty when none are cached or the
    /// sample rate is unknown.
    pub vocal_regions: Vec<VocalRegionDto>,
    /// The zoom steps for the track: phrases, bars, else fixed seconds.
    pub zoom: ZoomPlanDto,
    /// Counts every change to the deck: track, waveform, hot and main cues, stored cue
    /// label/colour, structure, grid, phrase.
    pub generation: u64,
    /// Counts waveform changes only; the peaks need fetching again only when it moves.
    pub peaks_generation: u64,
    /// Whether the waveform is complete, filling in, pending, failed or absent.
    pub waveform_progress: WaveformProgressDto,
    /// Why the deck cannot go on with its track, in words for the header; `None` when it can.
    pub fault: Option<&'static str>,
}

fn fault_text(fault: DeckFault) -> &'static str {
    match fault {
        DeckFault::Decoder => "Deck stopped: the decoder crashed. Load a track.",
        DeckFault::Read => "Stopped: the file could not be read further.",
    }
}

/// A hot cue's stored presentation; camelCase on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HotcueMetaDto {
    /// The stored colour as `#rrggbb`; `None` keeps the pad on its palette slot.
    pub colour: Option<String>,
    /// The stored label; empty when the cue has none.
    pub label: String,
}

impl From<&HotcueMeta> for HotcueMetaDto {
    fn from(meta: &HotcueMeta) -> Self {
        Self {
            colour: stored_colour(meta.colour_argb),
            label: meta.label.clone(),
        }
    }
}

/// `#rrggbb` for an ARGB colour; `None` when the cue has no visible stored colour (no alpha).
fn stored_colour(argb: u32) -> Option<String> {
    (argb & 0xFF00_0000 != 0).then(|| format!("#{:06x}", argb & 0x00FF_FFFF))
}

/// Bytes before the peaks in a `deck_peaks` answer: the peaks generation, u64 little-endian.
pub const PEAKS_HEADER_LEN: usize = 8;

/// One level's place in the `deck_peaks` bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakLevelDto {
    pub samples_per_point: u32,
    pub len: u32,
}

impl From<PeakLevel> for PeakLevelDto {
    fn from(level: PeakLevel) -> Self {
        Self {
            samples_per_point: level.samples_per_point,
            len: level.len,
        }
    }
}

/// Deck `deck`'s info, or why there is none.
pub(crate) fn deck_info(
    decks: &Decks,
    engine: &Arc<DjEngine>,
    deck: usize,
) -> Result<DeckInfo, String> {
    let view = read(decks, engine, deck)?;
    let grid = engine.deck_control(deck).grid();
    let snapshot = engine.deck_snapshot(deck);
    let hotcues = snapshot.map(|s| s.hotcues.to_vec()).unwrap_or_default();
    let main_cue = snapshot.and_then(|s| s.main_cue);
    let phrase = engine.sync().phrase(deck);
    let file_rate = snapshot.map_or(0.0, |s| s.file_sample_rate);
    let source_rate = if file_rate > 0.0 {
        file_rate
    } else {
        view.waveform.as_ref().map_or(0.0, |w| w.sample_rate())
    };
    let words = header_words(engine, deck, &view);
    Ok(DeckInfo {
        title_text: words.0,
        key_text: words.1,
        fault: snapshot.and_then(|s| s.fault).map(fault_text),
        ..info_of(
            view,
            grid.as_deref(),
            hotcues,
            main_cue,
            phrase,
            source_rate,
        )
    })
}

/// The title and key GPUI's header model prints for this track.
fn header_words(engine: &Arc<DjEngine>, deck: usize, view: &DeckView) -> (String, String) {
    let binding = DeckBinding::new(Arc::clone(engine), Arc::new(NoWrites), deck);
    let mut header = TrackHeader::new(binding);
    header.set_track(view.track.clone());
    let text = header.text();
    (text.title, text.key)
}

/// The header model only reads; a write it might attempt goes nowhere.
struct NoWrites;

impl ParameterTarget for NoWrites {
    fn set_parameter(&self, _id: &str, _value: f64) -> bool {
        false
    }
}

/// Deck `deck`'s packed peaks after their generation (read with them, so a late answer is
/// recognised); no peak bytes while it has no waveform.
pub(crate) fn deck_peaks(decks: &Decks, engine: &DjEngine, deck: usize) -> Result<Vec<u8>, String> {
    let view = read(decks, engine, deck)?;
    let partial = view.waveform_progress.state == WaveformState::Partial;
    let bytes = view.waveform.map(|w| {
        if partial {
            pack_partial_peaks(&w).bytes
        } else {
            pack_peaks(&w).bytes
        }
    });
    Ok(tagged(view.peaks_generation, &bytes.unwrap_or_default()))
}

fn tagged(peaks_generation: u64, bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(PEAKS_HEADER_LEN + bytes.len());
    out.extend_from_slice(&peaks_generation.to_le_bytes());
    out.extend_from_slice(bytes);
    out
}

fn read(decks: &Decks, engine: &DjEngine, deck: usize) -> Result<DeckView, String> {
    let known = deck < engine.num_decks();
    known
        .then(|| decks.read(deck))
        .flatten()
        .ok_or_else(|| format!("no deck {deck}"))
}

// A beat grid on the deck takes precedence for the BPM, as in the GPUI header.
fn info_of(
    view: DeckView,
    grid: Option<&dyn BeatGrid>,
    hotcues: Vec<Option<i64>>,
    main_cue: Option<i64>,
    phrase: Option<PhraseGrid>,
    source_rate: f64,
) -> DeckInfo {
    let sections = sections_of(view.structure.as_deref(), grid, source_rate);
    let vocal_regions = vocal_regions_of(view.vocal_activity.as_deref(), source_rate);
    let zoom = ZoomPlanDto::from(&ZoomPlan::for_track(grid, phrase, source_rate));
    let grid_confidence = grid.is_some().then_some(view.grid_confidence).flatten();
    let track = view.track;
    let waveform = view.waveform.as_deref();
    let hotcue_meta = (0..hotcues.len())
        .map(|slot| {
            view.hotcue_meta
                .get(slot)
                .map(HotcueMetaDto::from)
                .unwrap_or_default()
        })
        .collect();
    DeckInfo {
        bpm: grid
            .map(BeatGrid::bpm)
            .or((track.bpm > 0.0).then_some(track.bpm)),
        key: (!track.key.is_empty()).then_some(track.key),
        first_beat_frame: grid.map(|g| g.frame_at_beat(0.0)),
        beats_per_bar: grid.map_or(4, BeatGrid::beats_per_bar),
        grid_confidence,
        grid_low_confidence: grid_confidence
            .is_some_and(|confidence| confidence < om_analysis::LOW_CONFIDENCE),
        title: track.title,
        track_id: view.track_id,
        title_text: String::new(),
        key_text: String::new(),
        artist: track.artist,
        sample_rate: waveform.map_or(0.0, |w| w.sample_rate()),
        num_samples: waveform.map_or(0, |w| w.num_samples()),
        spectral: waveform.is_some_and(|w| w.has_spectrum()),
        levels: waveform
            .map(peak_levels)
            .unwrap_or_default()
            .into_iter()
            .map(PeakLevelDto::from)
            .collect(),
        hotcues,
        main_cue,
        hotcue_meta,
        cue_suggestions: view.cue_suggestions.to_vec(),
        sections,
        vocal_regions,
        zoom,
        generation: view.generation,
        peaks_generation: view.peaks_generation,
        waveform_progress: view.waveform_progress.into(),
        fault: None,
    }
}

/// The track's sections in source frames, aligned to `grid` when there is one. Sections stay as
/// analysed without a grid; without a structure or a usable rate there is nothing to draw.
fn sections_of(
    structure: Option<&StructureResult>,
    grid: Option<&dyn BeatGrid>,
    source_rate: f64,
) -> Vec<SectionHintDto> {
    let usable_rate = source_rate.is_finite() && source_rate > 0.0;
    let Some(structure) = structure.filter(|_| usable_rate) else {
        return Vec::new();
    };
    arrange(structure, grid, source_rate)
        .sections
        .into_iter()
        .filter_map(|section| {
            let start = frame_at_seconds(section.start_seconds, source_rate)?;
            let end = frame_at_seconds(section.end_seconds, source_rate)?;
            (end > start).then_some(SectionHintDto {
                label: section.label,
                start_frame: start,
                end_frame: end,
            })
        })
        .collect()
}

/// The track's vocal regions in source frames. Without a usable rate there is nothing to draw;
/// inverted or out-of-range spans are dropped rather than inventing bodies.
fn vocal_regions_of(
    activity: Option<&VocalActivityResult>,
    source_rate: f64,
) -> Vec<VocalRegionDto> {
    let usable_rate = source_rate.is_finite() && source_rate > 0.0;
    let Some(activity) = activity.filter(|_| usable_rate) else {
        return Vec::new();
    };
    let fallback = activity.source.is_fallback();
    activity
        .regions
        .iter()
        .filter_map(|region| {
            let start = frame_at_seconds(region.start_seconds, source_rate)?;
            let end = frame_at_seconds(region.end_seconds, source_rate)?;
            (end > start).then_some(VocalRegionDto {
                start_frame: start,
                end_frame: end,
                confidence: region.confidence.clamp(0.0, 1.0) as f32,
                fallback,
            })
        })
        .collect()
}

/// Source frame for `seconds` at `rate`, or `None` when either is unusable or the frame would not
/// fit in an `i64` (the cast saturates at the bounds, which would invent oversized bands).
fn frame_at_seconds(seconds: f64, rate: f64) -> Option<i64> {
    let frame = (seconds * rate).round();
    const LIMIT: f64 = i64::MAX as f64;
    if !frame.is_finite() || frame < i64::MIN as f64 || frame >= LIMIT {
        return None;
    }
    Some(frame as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decks::{HotcueMeta, PublishedDeck};
    use om_analysis::{WaveformData, WaveformLevel, WaveformPoint};
    use om_engine::grid::FixedTempoGrid;
    use om_ui::widgets::deck::TrackInfo;
    use std::sync::Arc;

    fn waveform() -> Arc<WaveformData> {
        let base = WaveformLevel {
            samples_per_point: 256,
            points: vec![WaveformPoint::default(); 10],
        };
        Arc::new(WaveformData::new(48_000.0, 2560, base))
    }

    /// What the control thread would publish: deck 0 holds `waveform` as track 7.
    fn published(waveform: Arc<WaveformData>) -> Vec<PublishedDeck> {
        let loaded = PublishedDeck {
            track_id: Some(7),
            waveform: Some(waveform),
            waveform_progress: WaveformProgress::default(),
            structure: None,
            vocal_activity: None,
            grid_confidence: None,
            track: TrackInfo::default(),
            hotcue_meta: Arc::new(Vec::new()),
            cue_suggestions: Arc::default(),
        };
        vec![loaded, PublishedDeck::default()]
    }

    #[test]
    fn peaks_read_before_any_tick_carry_the_generation_the_info_names() {
        let engine = Arc::new(DjEngine::new(2).0);
        let decks = Decks::new(&engine);
        let changes = decks.publish(&engine, published(waveform()));
        let peaks = deck_peaks(&decks, &engine, 0).unwrap();
        let generation = u64::from_le_bytes(peaks[..PEAKS_HEADER_LEN].try_into().unwrap());
        let info = deck_info(&decks, &engine, 0).unwrap();
        assert_eq!(generation, info.peaks_generation);
        assert_eq!(generation, 1, "the generation moved with the waveform");
        assert!(peaks.len() > PEAKS_HEADER_LEN && !info.levels.is_empty());
        // The publish reports deck 0's change itself, so the tick has nothing left to say.
        assert_eq!(changes.iter().map(|c| c.deck).collect::<Vec<_>>(), [0]);
        assert!(decks.tick(&engine).is_empty());
    }

    fn view() -> DeckView {
        DeckView {
            generation: 3,
            peaks_generation: 2,
            track_id: Some(7),
            vocal_activity: None,
            track: TrackInfo {
                title: "Loop".into(),
                artist: "Gen".into(),
                key: "Am".into(),
                camelot: "8A".into(),
                bpm: 124.0,
            },
            waveform: Some(waveform()),
            waveform_progress: WaveformProgress::default(),
            structure: None,
            grid_confidence: None,
            hotcue_meta: Arc::new(Vec::new()),
            cue_suggestions: Arc::default(),
        }
    }

    #[test]
    fn a_loaded_deck_reports_track_grid_and_levels() {
        let grid = FixedTempoGrid::new(126.0, 48_000.0, 1_000);
        let info = info_of(
            view(),
            Some(&grid),
            vec![Some(5), None],
            Some(2_500),
            None,
            48_000.0,
        );
        assert_eq!((info.title.as_str(), info.artist.as_str()), ("Loop", "Gen"));
        assert_eq!(info.bpm, Some(126.0), "the grid wins");
        assert_eq!(info.key.as_deref(), Some("Am"));
        assert_eq!(info.first_beat_frame, Some(1_000));
        assert_eq!(
            (info.sample_rate, info.num_samples, info.spectral),
            (48_000.0, 2560, true)
        );
        assert_eq!(
            info.levels,
            vec![PeakLevelDto {
                samples_per_point: 256,
                len: 10
            }]
        );
        assert_eq!(
            (info.hotcues, info.main_cue, info.generation),
            (vec![Some(5), None], Some(2_500), 3)
        );
        assert_eq!(info.hotcue_meta, vec![HotcueMetaDto::default(); 2]);
        assert_eq!(info.peaks_generation, 2);
    }

    #[test]
    fn a_deck_reports_stored_cue_colours_and_labels_with_palette_fallback() {
        let mut view = view();
        view.hotcue_meta = Arc::new(vec![
            HotcueMeta {
                colour_argb: 0xFF28_E214,
                label: "Drop".into(),
            },
            HotcueMeta::default(),
        ]);
        let info = info_of(
            view,
            None,
            vec![Some(5), Some(9), None],
            None,
            None,
            48_000.0,
        );
        assert_eq!(
            info.hotcue_meta,
            vec![
                HotcueMetaDto {
                    colour: Some("#28e214".into()),
                    label: "Drop".into(),
                },
                HotcueMetaDto::default(),
                HotcueMetaDto::default(),
            ]
        );
        let json = serde_json::to_value(&info).unwrap();
        assert_eq!(json["hotcueMeta"][0]["colour"], "#28e214");
        assert_eq!(json["hotcueMeta"][0]["label"], "Drop");
        assert_eq!(json["hotcueMeta"][1]["colour"], serde_json::Value::Null);
    }

    #[test]
    fn stored_black_is_a_colour_while_transparent_or_zero_is_none() {
        assert_eq!(stored_colour(0xFF00_0000).as_deref(), Some("#000000"));
        assert_eq!(stored_colour(0x00FF_0000), None, "alpha 0 is invisible");
        assert_eq!(stored_colour(0), None);
    }

    #[test]
    fn without_a_grid_the_track_bpm_is_used_and_unknowns_are_none() {
        let info = info_of(view(), None, Vec::new(), None, None, 48_000.0);
        assert_eq!(info.track_id, Some(7));
        assert_eq!((info.bpm, info.first_beat_frame), (Some(124.0), None));
        let empty = info_of(DeckView::default(), None, Vec::new(), None, None, 0.0);
        assert_eq!(
            (empty.track_id, empty.bpm, empty.key, empty.levels.len()),
            (None, None, None, 0)
        );
        assert!(!empty.spectral);
        assert!(empty.sections.is_empty(), "no structure, no hints");
        assert_eq!(empty.zoom.source, "seconds");
    }

    #[test]
    fn the_wire_names_are_camel_case() {
        let json = serde_json::to_string(&info_of(view(), None, vec![None], None, None, 48_000.0))
            .unwrap();
        for name in [
            "firstBeatFrame",
            "sampleRate",
            "numSamples",
            "samplesPerPoint",
            "hotcues",
            "mainCue",
            "hotcueMeta",
            "colour",
            "label",
            "sections",
            "vocalRegions",
            "zoom",
            "defaultStep",
            "peaksGeneration",
            "trackId",
            "waveformProgress",
            "fault",
        ] {
            assert!(json.contains(name), "{name} missing from {json}");
        }
    }

    #[test]
    fn low_confidence_grids_are_marked_and_meter_reaches_deck_info() {
        let mut view = view();
        view.grid_confidence = Some(0.2);
        let grid = FixedTempoGrid::with_beats_per_bar(120.0, 44_100.0, 0, 3);
        let info = info_of(view.clone(), Some(&grid), Vec::new(), None, None, 44_100.0);
        assert_eq!(info.beats_per_bar, 3);
        assert_eq!(info.grid_confidence, Some(0.2));
        assert!(info.grid_low_confidence);
        view.grid_confidence = Some(0.9);
        let trusted = info_of(view.clone(), Some(&grid), Vec::new(), None, None, 44_100.0);
        assert!(!trusted.grid_low_confidence);
        view.grid_confidence = None;
        let manual = info_of(view, Some(&grid), Vec::new(), None, None, 44_100.0);
        assert_eq!(manual.grid_confidence, None);
        assert!(!manual.grid_low_confidence);
    }

    #[test]
    fn waveform_progress_reports_state_and_camel_case_fields() {
        let mut view = view();
        view.waveform_progress = WaveformProgress {
            state: WaveformState::Partial,
            coverage: 0.5,
            version: 1,
            attempt: 9,
            revision: 3,
        };
        let info = info_of(view, None, Vec::new(), None, None, 48_000.0);
        assert_eq!(info.waveform_progress.state, WaveformStateDto::Partial);
        assert_eq!(info.waveform_progress.coverage, 0.5);
        let json = serde_json::to_string(&info.waveform_progress).unwrap();
        assert!(json.contains("\"state\":\"partial\""), "{json}");
        assert!(json.contains("\"coverage\":0.5"), "{json}");
        assert!(json.contains("\"version\":1"), "{json}");
        assert!(json.contains("\"attempt\":9"), "{json}");
        assert!(json.contains("\"revision\":3"), "{json}");
        let empty = info_of(DeckView::default(), None, Vec::new(), None, None, 0.0);
        assert_eq!(empty.waveform_progress.state, WaveformStateDto::None);
        assert_eq!(empty.waveform_progress.coverage, 0.0);
    }

    fn structure() -> Arc<StructureResult> {
        // 120 BPM at 44.1 kHz: a bar is 88_200 frames (2 s).
        Arc::new(StructureResult {
            sections: vec![
                om_analysis::Section {
                    start_seconds: 0.0,
                    end_seconds: 2.1,
                    energy: 0.3,
                    label: "intro".into(),
                },
                om_analysis::Section {
                    start_seconds: 2.1,
                    end_seconds: 4.0,
                    energy: 0.9,
                    label: "drop".into(),
                },
            ],
            ..StructureResult::default()
        })
    }

    #[test]
    fn vocal_regions_convert_to_frames_and_serialise_camel_case() {
        use om_analysis::{VocalActivitySource, VocalRegion as AnalysisVocalRegion};
        let region = |start, end, confidence| AnalysisVocalRegion {
            start_seconds: start,
            end_seconds: end,
            confidence,
        };
        let stem = VocalActivityResult {
            source: VocalActivitySource::SeparatedVocals,
            regions: vec![region(0.5, 1.5, 0.82)],
            stem_id: Some("stem-v1".into()),
        };
        let regions = vocal_regions_of(Some(&stem), 48_000.0);
        assert_eq!(
            regions,
            vec![VocalRegionDto {
                start_frame: 24_000,
                end_frame: 72_000,
                confidence: 0.82,
                fallback: false,
            }]
        );
        let json = serde_json::to_string(&regions).unwrap();
        for name in ["startFrame", "endFrame", "confidence", "fallback"] {
            assert!(json.contains(name), "{name} missing from {json}");
        }
        let fallback = VocalActivityResult {
            source: VocalActivitySource::FullMix,
            regions: vec![region(2.0, 3.0, 0.65)],
            stem_id: None,
        };
        let converted = vocal_regions_of(Some(&fallback), 48_000.0);
        assert!(converted[0].fallback);
        assert_eq!(converted[0].start_frame, 96_000);
        // No usable rate, no activity, or a zero-length span paints nothing.
        assert!(vocal_regions_of(Some(&stem), 0.0).is_empty());
        assert!(vocal_regions_of(None, 48_000.0).is_empty());
        let empty = VocalActivityResult {
            regions: vec![region(1.0, 1.0, 1.0)],
            ..stem
        };
        assert!(vocal_regions_of(Some(&empty), 48_000.0).is_empty());

        let mut view = view();
        view.vocal_activity = Some(Arc::new(VocalActivityResult {
            source: VocalActivitySource::SeparatedVocals,
            regions: vec![region(0.5, 1.5, 0.82)],
            stem_id: None,
        }));
        let info = info_of(view, None, Vec::new(), None, None, 48_000.0);
        assert_eq!(info.vocal_regions.len(), 1);
        assert_eq!(info.vocal_regions[0].start_frame, 24_000);
    }

    #[test]
    fn sections_align_to_the_grid_and_zoom_follows_the_phrase() {
        let grid = FixedTempoGrid::new(120.0, 44_100.0, 0);
        let mut view = view();
        view.structure = Some(structure());
        let phrase = PhraseGrid {
            first_beat: 0.0,
            beats: 32,
        };
        let info = info_of(view, Some(&grid), Vec::new(), None, Some(phrase), 44_100.0);
        assert_eq!(info.sections.len(), 2);
        assert_eq!(info.sections[0].label, "intro");
        assert_eq!(info.sections[0].start_frame, 0);
        assert_eq!(
            info.sections[0].end_frame, 88_200,
            "the 2.1 s change snaps to the 2 s bar"
        );
        assert_eq!(info.sections[1].start_frame, 88_200);
        assert_eq!(info.sections[1].end_frame, 176_400);
        assert_eq!(info.zoom.source, "phrase");
        assert_eq!(info.zoom.default_step, 1);
        assert_eq!(info.zoom.levels[1].label, "1 phrase");
        assert!(
            (info.zoom.levels[1].seconds - 16.0).abs() < 1e-9,
            "32 beats at 120 BPM"
        );
    }

    #[test]
    fn without_a_grid_sections_stay_as_analysed_and_zoom_uses_bars_or_seconds() {
        let mut view = view();
        view.structure = Some(structure());
        let gridless = info_of(view, None, Vec::new(), None, None, 44_100.0);
        assert_eq!(gridless.sections.len(), 2);
        assert_eq!(gridless.sections[0].end_frame, 92_610, "2.1 s as analysed");
        assert_eq!(gridless.zoom.source, "seconds", "no grid, no bar levels");
        assert_eq!(
            gridless.zoom.levels[gridless.zoom.default_step].seconds,
            8.0
        );

        let mut view = self::view();
        view.structure = Some(structure());
        let grid = FixedTempoGrid::new(120.0, 44_100.0, 0);
        let bars = info_of(view, Some(&grid), Vec::new(), None, None, 44_100.0);
        assert_eq!(bars.zoom.source, "bar");
        assert_eq!(bars.zoom.levels[bars.zoom.default_step].label, "4 bars");
    }

    #[test]
    fn extreme_section_times_are_skipped_before_the_i64_cast() {
        let extreme = StructureResult {
            sections: vec![
                om_analysis::Section {
                    start_seconds: 0.0,
                    end_seconds: f64::INFINITY,
                    energy: 0.3,
                    label: "infinite".into(),
                },
                om_analysis::Section {
                    start_seconds: 9.3e18,
                    end_seconds: 9.4e18,
                    energy: 0.3,
                    label: "overflow".into(),
                },
                om_analysis::Section {
                    start_seconds: -1.0e19,
                    end_seconds: 0.0,
                    energy: 0.3,
                    label: "negative overflow".into(),
                },
                om_analysis::Section {
                    start_seconds: 1.0,
                    end_seconds: 2.0,
                    energy: 0.3,
                    label: "valid".into(),
                },
            ],
            ..StructureResult::default()
        };
        let sections = sections_of(Some(&extreme), None, 1.0);
        assert_eq!(
            sections.len(),
            1,
            "only the finite in-range section survives"
        );
        assert_eq!(sections[0].label, "valid");
        assert_eq!((sections[0].start_frame, sections[0].end_frame), (1, 2));
        assert_eq!(frame_at_seconds(f64::NAN, 44_100.0), None);
        assert_eq!(frame_at_seconds(1.0, 0.0), Some(0));
        assert_eq!(frame_at_seconds(1.0, f64::MAX), None);
        assert_eq!(frame_at_seconds(i64::MAX as f64, 1.0), None);
    }

    #[test]
    fn grid_and_phrase_corrections_change_the_aligned_sections_and_zoom() {
        let engine = Arc::new(DjEngine::new(2).0);
        let decks = Decks::new(&engine);
        let loaded = PublishedDeck {
            track_id: Some(7),
            waveform: Some(waveform()),
            waveform_progress: WaveformProgress::default(),
            structure: Some(structure()),
            vocal_activity: None,
            grid_confidence: None,
            track: TrackInfo::default(),
            hotcue_meta: Arc::new(Vec::new()),
            cue_suggestions: Arc::default(),
        };
        decks.publish(&engine, vec![loaded, PublishedDeck::default()]);
        let grid = Arc::new(FixedTempoGrid::new(120.0, 44_100.0, 0));
        engine.set_grid(0, Some(grid));
        assert_eq!(decks.tick(&engine).len(), 1);
        let bars = deck_info(&decks, &engine, 0).unwrap();
        assert_eq!(bars.zoom.source, "bar");
        assert_eq!(bars.sections[0].end_frame, 88_200);
        assert!(decks.tick(&engine).is_empty());

        engine.set_phrase(
            0,
            Some(PhraseGrid {
                first_beat: 0.0,
                beats: 16,
            }),
        );
        assert_eq!(decks.tick(&engine).len(), 1);
        let phrase = deck_info(&decks, &engine, 0).unwrap();
        assert_eq!(phrase.zoom.source, "phrase");
        assert_eq!(phrase.zoom.levels[1].label, "1 phrase");
        assert!((phrase.zoom.levels[1].seconds - 8.0).abs() < 1e-9);
        assert!(decks.tick(&engine).is_empty(), "reported once");
    }

    #[test]
    fn an_out_of_range_deck_is_an_error_not_a_panic() {
        let engine = Arc::new(DjEngine::new(2).0);
        let decks = Decks::new(&engine);
        assert_eq!(deck_info(&decks, &engine, 2), Err("no deck 2".to_owned()));
        assert!(deck_peaks(&decks, &engine, usize::MAX).is_err());
        assert_eq!(
            deck_peaks(&decks, &engine, 0),
            Ok(vec![0; PEAKS_HEADER_LEN])
        );
        let cues = om_core::param_id::HOTCUES_PER_DECK as usize;
        assert_eq!(
            deck_info(&decks, &engine, 0).map(|i| i.hotcues.len()),
            Ok(cues)
        );
        assert_eq!(deck_info(&decks, &engine, 0).map(|i| i.main_cue), Ok(None));
        engine.deck(0).set_main_cue(12_345);
        assert_eq!(
            deck_info(&decks, &engine, 0).map(|i| i.main_cue),
            Ok(Some(12_345))
        );
    }

    #[test]
    fn peaks_carry_their_generation_first() {
        let out = tagged(0x0102, &[7, 8, 9, 10]);
        assert_eq!(out.len(), PEAKS_HEADER_LEN + 4);
        assert_eq!(u64::from_le_bytes(out[..8].try_into().unwrap()), 0x0102);
        assert_eq!(&out[8..], &[7, 8, 9, 10]);
    }

    #[test]
    fn the_header_words_are_gpui_s() {
        let engine = Arc::new(DjEngine::new(1).0);
        let (title, key) = header_words(&engine, 0, &view());
        assert_eq!((title.as_str(), key.as_str()), ("Loop", "8A"));
        let (empty, none) = header_words(&engine, 0, &DeckView::default());
        assert!(
            !empty.is_empty(),
            "an empty deck prints GPUI's words, not nothing"
        );
        assert_eq!(none, "--");
    }
}
