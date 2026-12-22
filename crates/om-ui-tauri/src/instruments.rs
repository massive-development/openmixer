//! The sampler pads, the deck stems and the FX racks as the front end sees them: wire forms for
//! the first two (the racks' are in `fx`), the commands' shared state, and the control thread's
//! step that works the stem actions and reports what changed. The models are
//! `om_ui::sampler_binding` and `om_ui::stem_binding`; nothing here runs on the audio thread.

use crate::fx::{FxRackDto, ReportedFx};
use crate::live_dto::LiveDeckDto;
use crate::lock;
use om_core::LiveStemState;
use om_engine::sampler::{PadMode, MAX_PAD_GAIN, MAX_PITCH_SEMITONES};
use om_ui::binding::MixerBinding;
use om_ui::library::hub::{LibraryHub, LibraryPanel};
use om_ui::sampler_binding::{mode_hint, mode_label, PadView, SamplerBinding};
use om_ui::stem_binding::{StemBinding, FILTER_DETENT, MAX_VOLUME, STEM_NAMES};
use om_ui::stem_queue::{PendingStemChanges, QueuedPad, StemChange, StemPads};
use om_ui::stems::{LiveStemsState, StemJob, StemLabel};
use serde::Serialize;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Velocity of a click or key press on a pad.
const PRESS_VELOCITY: f32 = 0.9;
/// Event carrying the sampler's [`SamplerDto`] whenever it changes.
pub const SAMPLER_EVENT: &str = "sampler-state";
/// Event carrying one deck's [`StemsDto`] whenever it changes.
pub const STEMS_EVENT: &str = "stems-state";

/// One pad as the front end draws it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PadDto {
    pub pad: usize,
    /// The key that presses it (`1` to `8`).
    pub key: String,
    pub name: String,
    pub loaded: bool,
    pub missing: bool,
    pub loading: bool,
    pub playing: bool,
    pub gain: f32,
    pub pitch: f32,
    /// `one-shot`, `gate` or `loop`.
    pub mode: &'static str,
    pub selected: bool,
}

/// The sampler strip: the pads, the selected pad's caption and the ranges its controls take.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SamplerDto {
    /// False when the app has no sample bank (a headless or failed start).
    pub available: bool,
    pub pads: Vec<PadDto>,
    pub selected: usize,
    /// One line about the selected pad, or a sentence when it is empty.
    pub caption: String,
    /// What the selected pad's mode does.
    pub mode_hint: &'static str,
    /// The last problem a sampler action had, until the next action.
    pub status: Option<String>,
    pub max_gain: f32,
    pub max_pitch: f32,
    /// The velocity a click or key press hits a pad with (a full-scale hit leaves headroom).
    pub press_velocity: f32,
}

/// One stem of a deck. Mute, solo, volume and filter are the values the stem will have: while
/// live stems separate, a change waits (see `queued`) and shows here already.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StemDto {
    pub name: &'static str,
    pub muted: bool,
    pub soloed: bool,
    pub volume: f32,
    /// -1 (low-pass) to +1 (high-pass), 0 off.
    pub filter: f32,
    /// How loud the stem sounds now, 0..1, for the activity fill.
    pub level: f32,
    /// What waits for the live stems to be ready.
    pub queued: QueuedDto,
}

/// What waits for one stem until the deck's live stems are ready.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedDto {
    /// The mute it will get; null when none is queued.
    pub mute: Option<bool>,
    /// A solo press: true when it will play alone, false when its solo will end; null for none.
    pub solo: Option<bool>,
    pub volume: bool,
    pub filter: bool,
    /// The all-on reset waits.
    pub all_on: bool,
}

impl From<QueuedPad> for QueuedDto {
    fn from(q: QueuedPad) -> Self {
        Self {
            mute: q.mute,
            solo: q.solo,
            volume: q.volume,
            filter: q.filter,
            all_on: q.all_on,
        }
    }
}

/// A deck's stems: whether it plays from them and what the track's stems are doing.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StemsDto {
    pub deck: usize,
    /// The deck plays from stems now: prepared files, or live stems (also while they separate).
    pub live: bool,
    /// The deck's live separation and the app's live stems state.
    pub live_stems: LiveDeckDto,
    /// The loaded track has a complete cached set to load.
    pub cached: bool,
    /// The deck has a track in the library, so its stems can be prepared.
    pub can_prepare: bool,
    /// The track's separation: `None`, `Preparing 42%`, `Ready` or `Failed`.
    pub label: String,
    /// Percent while a separation runs.
    pub preparing: Option<u32>,
    /// Why the last stems action did not happen, until the next one.
    pub note: Option<String>,
    /// Why the track's stems did not load with it (the track loader's note).
    pub loader_note: Option<String>,
    pub stems: Vec<StemDto>,
    pub max_volume: f64,
    /// A filter value within this of the centre snaps to off.
    pub filter_detent: f64,
}

/// An action for the control thread, which owns the library services.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StemAction {
    /// 'Load stems' / 'Stems off'.
    Toggle(usize),
    /// Separate the deck's track.
    Prepare(usize),
}

/// What the commands share: the sampler model, one stem model per deck, and the queued actions.
pub(crate) struct Instruments {
    pub(crate) sampler: Option<SamplerBinding>,
    pub(crate) stems: Vec<StemBinding>,
    /// The mixer the FX racks are read through; `None` reports none.
    fx: Option<MixerBinding>,
    sampler_status: Mutex<Option<String>>,
    actions: Mutex<Vec<StemAction>>,
    notes: Mutex<Vec<Option<String>>>,
    /// Each deck's stems as the control thread last reported them, for `stems_state`.
    latest: Mutex<Vec<StemsDto>>,
    /// Each deck's pad changes waiting for its live stems.
    pending: Mutex<Vec<PendingStemChanges>>,
    /// When each deck began separating, for the countdown.
    separating_since: Mutex<Vec<Option<Instant>>>,
}

impl Instruments {
    pub(crate) fn new(sampler: Option<SamplerBinding>, stems: Vec<StemBinding>) -> Self {
        let notes = vec![None; stems.len()];
        let pending = stems
            .iter()
            .map(|_| PendingStemChanges::default())
            .collect();
        let since = vec![None; stems.len()];
        Self {
            sampler,
            stems,
            fx: None,
            sampler_status: Mutex::new(None),
            actions: Mutex::new(Vec::new()),
            notes: Mutex::new(notes),
            latest: Mutex::new(Vec::new()),
            pending: Mutex::new(pending),
            separating_since: Mutex::new(since),
        }
    }

    /// Also reports the FX racks of `mixer`.
    pub(crate) fn with_fx(self, mixer: MixerBinding) -> Self {
        Self {
            fx: Some(mixer),
            ..self
        }
    }

    /// Every FX rack as the engine has it now.
    pub(crate) fn fx_dtos(&self) -> Vec<FxRackDto> {
        let views = self.fx.as_ref().map(om_ui_bridge::fx_racks);
        let views = views.unwrap_or_default();
        views.into_iter().map(FxRackDto::from).collect()
    }

    /// Runs one sampler action and keeps its failure for the strip's caption.
    pub(crate) fn sampler_action<T, E: std::fmt::Display>(
        &self,
        run: impl FnOnce(&SamplerBinding) -> Result<T, E>,
    ) -> Result<(), String> {
        let Some(sampler) = &self.sampler else {
            return Err("the sampler is not running".to_owned());
        };
        let result = run(sampler).map(|_| ()).map_err(|e| e.to_string());
        *lock(&self.sampler_status) = result.clone().err();
        result
    }

    pub(crate) fn load_pad(&self, pad: usize, path: &Path) -> Result<(), String> {
        let loaded = self.sampler_action(|s| s.load(pad, path));
        if loaded.is_ok() {
            *lock(&self.sampler_status) = None;
        }
        loaded
    }

    pub(crate) fn sampler_dto(&self) -> SamplerDto {
        let Some(sampler) = &self.sampler else {
            return SamplerDto::unavailable();
        };
        let pads: Vec<PadDto> = sampler.pads().into_iter().map(pad_dto).collect();
        let selected = sampler.selected();
        let mode = sampler.mode(selected).unwrap_or(PadMode::OneShot);
        let status = lock(&self.sampler_status).clone();
        SamplerDto {
            available: true,
            caption: sampler.caption(),
            mode_hint: mode_hint(mode),
            pads,
            selected,
            status,
            max_gain: MAX_PAD_GAIN,
            max_pitch: MAX_PITCH_SEMITONES,
            press_velocity: PRESS_VELOCITY,
        }
    }

    /// Queues a stems action for the control thread.
    pub(crate) fn queue(&self, action: StemAction) -> Result<(), String> {
        let deck = match action {
            StemAction::Toggle(d) | StemAction::Prepare(d) => d,
        };
        if deck >= self.stems.len() {
            return Err(format!("no deck {deck}"));
        }
        lock(&self.actions).push(action);
        Ok(())
    }

    fn set_note(&self, deck: usize, note: Option<String>) {
        if let Some(slot) = lock(&self.notes).get_mut(deck) {
            *slot = note;
        }
    }

    /// Deck `deck`'s stems from the engine, its queued changes and the facts the control thread
    /// holds.
    pub(crate) fn stems_dto(
        &self,
        deck: usize,
        facts: &StemFacts,
        live_stems: LiveDeckDto,
    ) -> Option<StemsDto> {
        let binding = self.stems.get(deck)?;
        let base = binding.view();
        let pending = lock(&self.pending);
        let queue = pending.get(deck)?;
        let shown = queue.overlay(base);
        let stems = (0..STEM_NAMES.len())
            .map(|i| StemDto {
                name: STEM_NAMES[i],
                muted: shown.muted[i],
                soloed: shown.solo.stem == Some(i),
                volume: shown.gain[i],
                filter: shown.filter[i],
                level: binding.level(i),
                queued: queue.queued(i, base).into(),
            })
            .collect();
        drop(pending);
        Some(StemsDto {
            deck,
            live: binding.has_stems(),
            live_stems,
            cached: facts.cached,
            can_prepare: facts.can_prepare,
            label: facts.label.clone(),
            preparing: facts.preparing,
            note: lock(&self.notes).get(deck).cloned().flatten(),
            loader_note: facts.loader_note.clone(),
            stems,
            max_volume: MAX_VOLUME,
            filter_detent: FILTER_DETENT,
        })
    }

    /// One press or move on deck `deck`'s stem pads: it waits while the deck's live stems
    /// separate (the fallback must keep its level), else reaches the engine at once.
    pub(crate) fn stem_change(&self, deck: usize, change: StemChange) -> Result<(), String> {
        let binding = self
            .stems
            .get(deck)
            .ok_or_else(|| format!("no deck {deck}"))?;
        let mut pending = lock(&self.pending);
        let queue = pending
            .get_mut(deck)
            .ok_or_else(|| format!("no deck {deck}"))?;
        if queue.route(binding.live_state(), change, binding) {
            Ok(())
        } else {
            Err("the engine did not take the stem change".to_owned())
        }
    }

    /// The control thread's step for each deck's live stems: hands queued changes over or drops
    /// them, and keeps when each deck began separating. The countdown of each deck, in order.
    fn observe_live(&self, registrations: &[Option<u64>]) -> Vec<Duration> {
        let now = Instant::now();
        let mut pending = lock(&self.pending);
        let mut since = lock(&self.separating_since);
        let mut out = Vec::with_capacity(self.stems.len());
        for (deck, binding) in self.stems.iter().enumerate() {
            let state = binding.live_state();
            let registration = registrations.get(deck).copied().flatten();
            if let Some(queue) = pending.get_mut(deck) {
                queue.observe(state, registration, binding);
            }
            let started = since.get_mut(deck);
            out.push(match (state, started) {
                (LiveStemState::Pending, Some(slot)) => now - *slot.get_or_insert(now),
                (_, Some(slot)) => {
                    *slot = None;
                    Duration::ZERO
                }
                (_, None) => Duration::ZERO,
            });
        }
        out
    }
}

impl SamplerDto {
    fn unavailable() -> Self {
        Self {
            available: false,
            pads: Vec::new(),
            selected: 0,
            caption: String::new(),
            mode_hint: "",
            status: Some("No sample bank is open.".to_owned()),
            max_gain: MAX_PAD_GAIN,
            max_pitch: MAX_PITCH_SEMITONES,
            press_velocity: PRESS_VELOCITY,
        }
    }
}

fn pad_dto(pad: PadView) -> PadDto {
    PadDto {
        pad: pad.pad,
        key: pad.key.to_string(),
        name: pad.name,
        loaded: pad.loaded,
        missing: pad.missing,
        loading: pad.loading,
        playing: pad.playing,
        gain: pad.gain,
        pitch: pad.pitch,
        mode: mode_label(pad.mode),
        selected: pad.selected,
    }
}

/// What the control thread knows about a deck's track and its stems.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct StemFacts {
    pub(crate) cached: bool,
    pub(crate) can_prepare: bool,
    pub(crate) label: String,
    pub(crate) preparing: Option<u32>,
    pub(crate) loader_note: Option<String>,
}

/// What the instruments report after a tick: the sampler and each deck's stems, when changed.
#[derive(Default)]
pub(crate) struct Reported {
    sampler: Option<SamplerDto>,
    stems: Vec<Option<StemsDto>>,
    fx: ReportedFx,
}

/// One event for the front end.
pub(crate) enum InstrumentEvent {
    Sampler(SamplerDto),
    Stems(StemsDto),
    Fx(FxRackDto),
}

impl Reported {
    /// The changes since the last call, given what the instruments are now.
    pub(crate) fn changes(
        &mut self,
        sampler: SamplerDto,
        stems: Vec<StemsDto>,
    ) -> Vec<InstrumentEvent> {
        let mut out = Vec::new();
        if self.sampler.as_ref() != Some(&sampler) {
            self.sampler = Some(sampler.clone());
            out.push(InstrumentEvent::Sampler(sampler));
        }
        self.stems.resize(stems.len(), None);
        for (slot, now) in self.stems.iter_mut().zip(stems) {
            if slot.as_ref() != Some(&now) {
                *slot = Some(now.clone());
                out.push(InstrumentEvent::Stems(now));
            }
        }
        out
    }
}

impl Instruments {
    /// The control thread's step: runs the queued stem actions, then reports what changed.
    pub(crate) fn tick(
        &self,
        mut panel: Option<&mut LibraryPanel>,
        reported: &mut Reported,
    ) -> Vec<InstrumentEvent> {
        let actions = std::mem::take(&mut *lock(&self.actions));
        for action in actions {
            let result = match (action, panel.as_deref_mut()) {
                (_, None) => Err("no library is open".to_owned()),
                (StemAction::Toggle(deck), Some(panel)) => toggle(panel, deck),
                (StemAction::Prepare(deck), Some(panel)) => prepare(panel, deck),
            };
            let (StemAction::Toggle(deck) | StemAction::Prepare(deck)) = action;
            self.set_note(deck, result.err());
        }
        for (deck, binding) in self.stems.iter().enumerate() {
            let track = panel.as_deref().and_then(|p| loaded_track(p, deck));
            binding.observe_track(track);
        }
        if let Some(sampler) = &self.sampler {
            sampler.prune_pending();
        }
        let registrations: Vec<Option<u64>> = (0..self.stems.len())
            .map(|deck| panel.as_deref().and_then(|p| live_id(p, deck)))
            .collect();
        let separating = self.observe_live(&registrations);
        let app = panel.as_deref().map_or(LiveStemsState::Off, app_live_state);
        let stems: Vec<StemsDto> = (0..self.stems.len())
            .filter_map(|deck| {
                let live = LiveDeckDto::new(
                    self.stems[deck].live_state(),
                    &app,
                    separating.get(deck).copied().unwrap_or_default(),
                );
                self.stems_dto(deck, &facts(deck, panel.as_deref()), live)
            })
            .collect();
        *lock(&self.latest) = stems.clone();
        let mut events = reported.changes(self.sampler_dto(), stems);
        let racks = reported.fx.changes(self.fx_dtos());
        events.extend(racks.into_iter().map(InstrumentEvent::Fx));
        events
    }
}

impl Instruments {
    /// Deck `deck`'s stems at the last tick.
    pub(crate) fn stems_latest(&self, deck: usize) -> Option<StemsDto> {
        lock(&self.latest).get(deck).cloned()
    }
}

fn loaded_track(panel: &LibraryPanel, deck: usize) -> Option<i64> {
    panel.hub().borrow().loader.loaded_track(deck).map(|t| t.id)
}

/// The deck's live registration: a new one means another track.
fn live_id(panel: &LibraryPanel, deck: usize) -> Option<u64> {
    panel.hub().borrow().loader.live_id(deck)
}

/// Where live stems stand for the whole app; off without a stem host.
fn app_live_state(panel: &LibraryPanel) -> LiveStemsState {
    panel
        .hub()
        .borrow()
        .stem_host
        .as_deref()
        .map_or(LiveStemsState::Off, |host| host.live_state())
}

fn toggle(panel: &mut LibraryPanel, deck: usize) -> Result<(), String> {
    panel
        .toggle_stems(deck)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

// Separates the deck's track through the hub's host and queue, as the library's Prepare does.
fn prepare(panel: &LibraryPanel, deck: usize) -> Result<(), String> {
    let mut hub = panel.hub().borrow_mut();
    let LibraryHub {
        services,
        loader,
        stems,
        stem_host,
        ..
    } = &mut *hub;
    let track = loader.loaded_track(deck).ok_or("no track is loaded")?;
    let job = StemJob {
        track_id: track.id,
        path: track.path.clone().into(),
        content_hash: track.content_hash.clone(),
    };
    let host = stem_host.as_deref_mut().ok_or(NO_SEPARATION)?;
    stems
        .prepare(host, services.library(), &[job])
        .map(|_| ())
        .map_err(|e| e.to_string())
}

const NO_SEPARATION: &str = "stem separation is not available";

fn facts(deck: usize, panel: Option<&LibraryPanel>) -> StemFacts {
    let Some(panel) = panel else {
        return StemFacts {
            label: "None".to_owned(),
            ..StemFacts::default()
        };
    };
    let hub = panel.hub().borrow();
    let loader_note = hub.loader.stem_note(deck).map(str::to_owned);
    let Some(track) = hub.loader.loaded_track(deck) else {
        return StemFacts {
            label: "None".to_owned(),
            loader_note,
            ..StemFacts::default()
        };
    };
    let label = match hub.stem_host.as_deref() {
        None => StemLabel::None,
        Some(host) => {
            let (sep, version) = host.separator();
            hub.stems
                .label(hub.services.library(), track.id, (&sep, version))
        }
    };
    let preparing = match label {
        StemLabel::Preparing(percent) => Some(percent),
        _ => None,
    };
    StemFacts {
        cached: hub
            .loader
            .cached_stems(hub.services.library(), track.id)
            .is_some(),
        can_prepare: hub.stem_host.is_some(),
        label: label.text(),
        preparing,
        loader_note,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unchanged_state_reports_nothing() {
        let mut reported = Reported::default();
        let sampler = SamplerDto::unavailable();
        assert_eq!(reported.changes(sampler.clone(), Vec::new()).len(), 1);
        assert!(reported.changes(sampler, Vec::new()).is_empty());
    }

    #[test]
    fn a_missing_bank_says_so_and_refuses_actions() {
        let instruments = Instruments::new(None, Vec::new());
        let dto = instruments.sampler_dto();
        assert!(!dto.available);
        assert!(instruments.sampler_action(|s| s.clear(0)).is_err());
        assert!(instruments.queue(StemAction::Toggle(0)).is_err());
    }

    #[test]
    fn a_queued_stem_reads_in_camel_case_with_null_for_nothing() {
        let queued = QueuedDto::from(QueuedPad {
            mute: Some(true),
            all_on: true,
            ..QueuedPad::default()
        });
        let json = serde_json::to_string(&queued).unwrap();
        assert_eq!(
            json,
            r#"{"mute":true,"solo":null,"volume":false,"filter":false,"allOn":true}"#
        );
        let live = LiveDeckDto::new(LiveStemState::Off, &LiveStemsState::Off, Duration::ZERO);
        let json = serde_json::to_string(&live).unwrap();
        assert_eq!(
            json,
            r#"{"state":"off","reason":null,"readyInMs":null,"gapMs":null}"#
        );
    }

    #[test]
    fn the_pad_wire_form_is_camel_case_with_the_mode_name() {
        let pad = PadDto {
            pad: 0,
            key: "1".into(),
            name: "Kick".into(),
            loaded: true,
            missing: false,
            loading: false,
            playing: false,
            gain: 1.0,
            pitch: 0.0,
            mode: "loop",
            selected: true,
        };
        let json = serde_json::to_string(&pad).unwrap();
        assert!(json.contains("\"mode\":\"loop\""));
        assert!(!json.contains('_'));
    }
}
