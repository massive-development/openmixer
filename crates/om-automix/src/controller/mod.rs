//! [`AutomixController`]: the state machine that turns "the playing deck is nearly over" into a
//! finished transition, on the control thread.
//!
//! ```text
//! Idle -> Loading -> Armed -> Transitioning -> Cleanup -> Idle
//!   ^        |         |           |
//!   +--------+---------+-----------+   (cancel, user input, failure, disabled)
//! ```
//! - **Idle**: one deck plays and automix is on. When that deck has `arm_beats` left (or
//!   `automix.start` was pressed) the queue's next track is loaded on a free deck. A free deck that
//!   already holds a track the user cued is used as is.
//! - **Loading**: waiting for the host's load. A failed load is reported in `last_error` and the
//!   next track is tried on a later tick; after `max_load_failures` in a row automix turns off.
//! - **Armed**: the incoming deck is cued at its mix-in point and the plan is made. The transition
//!   begins when the outgoing deck's beat (from its snapshot position) reaches the plan's start.
//! - **Transitioning**: each tick the plan's values at the outgoing deck's current beat are sent as
//!   `Command::Param` (only values that changed). Because values are a pure function of the beat,
//!   a stalled tick just jumps to the right value and the last tick lands every control exactly.
//!   A loop does not stretch a transition: the plan counts the beats played, loops included.
//! - **Cleanup**: the outgoing deck stops, the incoming one takes the sync lead, outgoing EQ/FX
//!   moves go back. Then idle again; the stopped deck is "stale" and is loaded over next time.
//!
//! **Cancel rules.** The user always wins. While armed or transitioning, a cancel happens when
//! - a watched control no longer has the value automix last set (crossfader, either channel fader,
//!   EQ/filter/sync/play ids the plan drives), compared with `eps`, or the binding layer reports
//!   input on an involved id with [`AutomixController::notify_user_input`];
//! - either deck is paused, unloaded, loaded over or seeked (playhead movement that neither the
//!   clock nor an active loop explains);
//! - one of the two decks drops out repeatedly ([`AutomixHost::underruns`] rose
//!   [`AutomixConfig::max_dropouts`] times): the transition is cancelled and automix turns off;
//! - `automix.cancel` is pressed or `automix.enable` goes off.
//!
//! The crossfader assignments a transition changed go back on a finish and on a cancel, but only
//! when neither channel's level changes with it: otherwise the pair keeps its new sides.
//!
//! On a cancel the user's value stays (nothing is sent to the control that was moved, and the
//! crossfader, faders, play and seek are never put back). EQ, filter and FX moves go back to their
//! plan-time values when `restore_on_cancel` is on, and stem moves follow `stem_cancel`. The track
//! is not retried by itself: automix waits for the next track on that deck, or for the user to press
//! `automix.start`, switch automix on or choose a track.
//!
//! The controller only calls the [`CommandSink`] and the [`AutomixHost`]; it holds no lock and
//! never waits. Threads: control thread only.

mod cancel;
mod history;
mod host;
mod readiness;
mod state;
mod steps;
#[cfg(test)]
mod tests;

use cancel::{involves, quiet_restores, CancelReason};
pub use host::{AutomixConfig, AutomixControl, AutomixHost, LoadPoll, NextTrack};

use crate::plan::{PlanOptions, Route, Style, TransitionPlan};
use crate::planner::{DefaultPlanner, TransitionPlanner};
use crate::readback::read_param;
use crate::stem_fade::StemFadeRunner;
use crate::types::DeckInfo;
use om_core::param_id::{ChannelParam, DeckParam, MixerParam};
use om_core::{
    AutomixGate, AutomixQueueReport, AutomixSnapshot, AutomixState, Command, CommandError,
    CommandSink, DeckSnapshot, EngineSnapshot, ParamId, XfaderAssign,
};
use std::sync::Arc;

/// A control automix set, with the value before that, so one tick of lag (a sink that applies
/// later) does not look like input.
#[derive(Debug, Clone)]
struct Watch {
    id: ParamId,
    cur: f64,
    prev: f64,
    /// The run's tick count when `cur` was set.
    set_at: u64,
}

/// The deck pair and the plan of one automix run.
struct Run {
    out: u8,
    inc: u8,
    out_info: DeckInfo,
    inc_info: Option<DeckInfo>,
    title: String,
    plan: Option<TransitionPlan>,
    /// The crossfader routing the plan was made for.
    route: Route,
    stems: Option<StemFadeRunner>,
    watches: Vec<Watch>,
    out_len: i64,
    inc_len: i64,
    cue_frame: i64,
    /// When the run was armed (control clock seconds); the cue grace is measured from here.
    armed_at: f64,
    last_beat: f64,
    last_in_beat: Option<f64>,
    last_now: f64,
    load_started: f64,
    underruns: u64,
    /// Separate dropouts of the two decks during this transition, and when the last one began.
    dropouts: u32,
    last_dropout: f64,
    /// Beats the outgoing deck has replayed in loops during this transition.
    looped: f64,
    /// Last value sent to each id that has no watch (FX, which the snapshot does not carry).
    unwatched: Vec<(ParamId, f64)>,
    /// The engine when the run began, to tell a control that moved from one that repeats itself.
    before: Box<EngineSnapshot>,
    /// Every id automix has sent a plan value to.
    sent: Vec<ParamId>,
    /// Ticks run in `Transitioning`.
    ticks: u64,
    /// Automix loaded the incoming track itself (not the user's cue): only then may it re-pick.
    auto_loaded: bool,
    /// Re-picks made after the planner refused the pair.
    plan_tries: u32,
    /// The queue track automix loaded itself (`auto_loaded`).
    pick: Option<i64>,
}

pub struct AutomixController {
    cfg: AutomixConfig,
    control: Arc<AutomixControl>,
    planner: Box<dyn TransitionPlanner + Send>,
    state: AutomixState,
    run: Option<Run>,
    /// The deck whose current track already got its turn (planned, cancelled or failed): automix
    /// does not retry it by itself (see `allow_another_turn`).
    suppressed: Option<(u8, i64)>,
    /// A deck automix stopped, with the length and the track id it stopped on. The deck is loaded
    /// over only while it still holds that track: a different id (or, without ids, a different
    /// length) means the user loaded it.
    stale_deck: Option<(u8, i64, Option<i64>)>,
    /// Which decks the user already mixed out of.
    history: history::History,
    out_cache: Option<(u8, i64, DeckInfo)>,
    /// A negative lookup of the playing deck's analysis: (deck, length, until, control seconds).
    no_analysis: Option<(u8, i64, f64)>,
    /// The track whose missing analysis was already reported in `last_error`.
    no_analysis_told: Option<(u8, i64)>,
    /// A track automix stepped aside from: (deck, length, until). Not armed again before `until`.
    hold: Option<(u8, i64, f64)>,
    force_start: bool,
    /// An `automix.skip` press that lands on a running transition (set and spent in one tick).
    skip_requested: bool,
    /// An `automix.skip` press while a pick loads: it is abandoned once the track is loaded.
    skip_pending: bool,
    /// Tracks skipped as picks for the outgoing track (deck, length, track id): not picked again
    /// for that track.
    skipped: Vec<(u8, i64, i64)>,
    pending_input: Option<String>,
    load_failures: u32,
    cleanup_left: u32,
    last_error: String,
    gates: Vec<AutomixGate>,
    /// Whether the last missing lookup of the playing track found its analysis still running.
    out_pending: bool,
    /// While the incoming deck's analysis is pending: when to look again (control seconds).
    wait_until: f64,
    queue: AutomixQueueReport,
    next_title: String,
    next_bpm: Option<f64>,
    next_key: String,
    progress: f64,
    remaining_beats: Option<f64>,
    plan_style: Option<Style>,
}

impl AutomixController {
    pub fn new(cfg: AutomixConfig, control: Arc<AutomixControl>) -> Self {
        Self::with_planner(cfg, control, Box::new(DefaultPlanner))
    }

    pub fn with_planner(
        cfg: AutomixConfig,
        control: Arc<AutomixControl>,
        planner: Box<dyn TransitionPlanner + Send>,
    ) -> Self {
        Self {
            cfg,
            control,
            planner,
            state: AutomixState::Idle,
            run: None,
            suppressed: None,
            stale_deck: None,
            history: Default::default(),
            out_cache: None,
            no_analysis: None,
            no_analysis_told: None,
            hold: None,
            force_start: false,
            skip_requested: false,
            skip_pending: false,
            skipped: Vec::new(),
            pending_input: None,
            load_failures: 0,
            cleanup_left: 0,
            last_error: String::new(),
            gates: Vec::new(),
            out_pending: false,
            wait_until: 0.0,
            queue: AutomixQueueReport::default(),
            next_title: String::new(),
            next_bpm: None,
            next_key: String::new(),
            progress: 0.0,
            remaining_beats: None,
            plan_style: None,
        }
    }

    pub fn state(&self) -> AutomixState {
        self.state
    }

    /// Replaces the settings. A running plan keeps the length and tempo gap it was planned with;
    /// the next plan reads the new ones.
    pub fn set_config(&mut self, cfg: AutomixConfig) {
        self.cfg = cfg;
    }

    /// The user chose `track_id` to play next: it is offered again even if skipped before, and
    /// a different pick that is loading or armed is abandoned for it.
    pub fn prefer(&mut self, track_id: i64) {
        self.allow_another_turn();
        self.skipped.retain(|(_, _, id)| *id != track_id);
        let other_pick = self
            .run
            .as_ref()
            .is_some_and(|r| r.auto_loaded && r.pick != Some(track_id));
        if other_pick && matches!(self.state, AutomixState::Loading | AutomixState::Armed) {
            self.control.request_skip();
        }
    }

    /// The user asks for a transition: a playing track automix gave up on, or stepped aside from,
    /// may be tried again.
    fn allow_another_turn(&mut self) {
        self.suppressed = None;
        self.hold = None;
    }

    /// The plan in flight or armed.
    pub fn plan(&self) -> Option<&TransitionPlan> {
        self.run.as_ref().and_then(|r| r.plan.as_ref())
    }

    /// The controller as readers see it (overlay it on the engine snapshot).
    pub fn snapshot(&self) -> AutomixSnapshot {
        AutomixSnapshot {
            enabled: self.control.is_enabled(),
            state: self.state,
            style: self.control.style(),
            plan_style: self.plan_style,
            progress: self.progress,
            next_track_title: self.next_title.clone(),
            next_track_bpm: self.next_bpm,
            next_track_key: self.next_key.clone(),
            remaining_beats: self.remaining_beats,
            last_error: self.last_error.clone(),
            gates: self.gates.clone(),
            queue: self.queue.clone(),
            plan: self.plan().map(|p| p.info),
        }
    }

    /// The binding layer (MIDI, UI) reports that the user set `id` to `value`. If that changes an
    /// involved control the plan is cancelled on the next tick. Do not call it for automix's own
    /// commands.
    pub fn notify_user_input(&mut self, id: &ParamId, value: f64) {
        if matches!(id, ParamId::Automix(_)) {
            return;
        }
        if let Some(run) = &self.run {
            // Before the mix, the next deck's fader is the user's to set: automix may have asked for
            // it. Pulling it down is seen by `waits_for_fader`.
            let preparing = self.state != AutomixState::Transitioning && *id == fader(run.inc);
            if involves(run, id) && !preparing && !self.unchanged(run, id, value) {
                self.pending_input = Some(id.to_string());
            }
        }
    }

    /// Watches the decks. [`Self::tick`] does it itself; the host calls this on the steps it leaves
    /// out while automix is off, so a mix made by hand is known when it is switched on.
    pub fn observe(&mut self, now: f64, decks: &[DeckSnapshot]) {
        self.history.observe(now, decks, self.cfg.cue_grace_s);
    }

    /// One control tick. `now` is seconds on any monotonic clock; `snap` is this tick's engine
    /// snapshot.
    pub fn tick(
        &mut self,
        now: f64,
        snap: &EngineSnapshot,
        sink: &dyn CommandSink,
        host: &mut dyn AutomixHost,
    ) {
        self.observe(now, &snap.decks);
        if self.control.take_cancel() {
            self.force_start = false;
            self.abort(CancelReason::UserCancel, snap, sink);
        }
        self.skip_requested = false;
        let skip = self.control.take_skip();
        if self.control.take_switched_on() {
            self.allow_another_turn();
        }
        if self.control.take_start() && self.state != AutomixState::Transitioning {
            self.force_start = true;
            self.allow_another_turn();
        }
        if !self.control.is_enabled() {
            self.force_start = false;
            self.abort(CancelReason::Disabled, snap, sink);
            self.remaining_beats = None;
            return;
        }
        self.queue = host.queue_report();
        if skip {
            match self.state {
                AutomixState::Transitioning => self.skip_requested = true,
                AutomixState::Loading => self.skip_pending = true,
                AutomixState::Armed => self.skip_pick(snap),
                AutomixState::Idle | AutomixState::Cleanup => {
                    self.last_error = "nothing to skip".to_owned();
                }
            }
        }
        if let Some(id) = self.pending_input.take() {
            if self.state == AutomixState::Transitioning {
                self.abort(CancelReason::UserInput(id), snap, sink);
                return;
            } else if matches!(self.state, AutomixState::Loading | AutomixState::Armed) {
                // The user is handling the pair: this track gets no automatic transition.
                if let Some(run) = &self.run {
                    self.suppressed = Some((run.out, run.out_len));
                }
                self.last_error = format!("stepped aside: {id} moved");
                self.drop_run(AutomixState::Idle);
                return;
            }
        }
        match self.state {
            AutomixState::Idle => self.tick_idle(now, snap, sink, host),
            AutomixState::Loading => self.tick_loading(now, snap, sink, host),
            AutomixState::Armed => self.tick_armed(now, snap, sink, host),
            AutomixState::Transitioning => self.tick_transition(now, snap, sink, host),
            AutomixState::Cleanup => {
                self.cleanup_left = self.cleanup_left.saturating_sub(1);
                if self.cleanup_left == 0 {
                    self.drop_run(AutomixState::Idle);
                }
            }
        }
    }
}

impl Run {
    fn record(&mut self, id: ParamId, value: f64) {
        if let Some(w) = self.watches.iter_mut().find(|w| w.id == id) {
            w.prev = w.cur;
            w.cur = value;
            w.set_at = self.ticks;
        } else {
            self.unwatched.retain(|(i, _)| i != &id);
            self.unwatched.push((id.clone(), value));
        }
        if !self.sent.contains(&id) {
            self.sent.push(id);
        }
    }

    fn last_sent(&self, id: &ParamId) -> Option<f64> {
        self.unwatched
            .iter()
            .find(|(i, _)| i == id)
            .map(|(_, v)| *v)
    }

    fn was_sent(&self, id: &ParamId) -> bool {
        self.sent.contains(id)
    }
}

fn send(sink: &dyn CommandSink, id: &ParamId, value: f64) -> Result<(), CommandError> {
    sink.send(Command::Param {
        id: id.clone(),
        value,
    })
}

/// A tempo leader switch (`deck.<d>.sync.master`).
fn is_leader_id(id: &ParamId) -> bool {
    matches!(
        id,
        ParamId::Deck {
            p: DeckParam::SyncMaster,
            ..
        }
    )
}

fn fader(deck: u8) -> ParamId {
    ParamId::Mixer(MixerParam::Channel {
        ch: deck,
        p: ChannelParam::Fader,
    })
}

fn play_id(deck: u8) -> ParamId {
    ParamId::Deck {
        deck,
        p: DeckParam::Play,
    }
}

/// The beat a deck is at on its own grid, when it has a track and a grid.
fn beat_of(info: &DeckInfo, deck: &DeckSnapshot) -> Option<f64> {
    let grid = info.grid.as_ref()?;
    deck.loaded
        .then(|| grid.beat_at_frame(deck.position_frames))
}

/// The beats loop wraps took `deck` back by since the last tick: 0 unless an active loop around
/// the playhead explains them. `expected` is what the clock played in that time.
fn wrapped_beats(
    info: &DeckInfo,
    deck: &DeckSnapshot,
    last: f64,
    now: f64,
    expected: f64,
    slack: f64,
) -> f64 {
    let Some(grid) = info.grid.as_ref().filter(|_| deck.looping) else {
        return 0.0;
    };
    let start = grid.beat_at_frame(deck.loop_start);
    let end = grid.beat_at_frame(deck.loop_end);
    let length = end - start;
    // The loop may have been set a moment before its start was reached.
    let inside = (start - slack..=end + slack).contains(&now)
        && (start - expected - slack..=end + slack).contains(&last);
    if length <= 0.0 || !inside {
        return 0.0;
    }
    ((expected - (now - last)) / length).round().max(0.0) * length
}

/// The one deck that plays, when exactly one does. Two playing decks mean the user is mixing.
fn playing_deck(snap: &EngineSnapshot) -> Option<u8> {
    let mut playing = snap
        .decks
        .iter()
        .enumerate()
        .filter(|(_, d)| d.loaded && d.playing)
        .map(|(i, _)| i);
    let first = playing.next()?;
    playing.next().is_none().then(|| u8::try_from(first).ok())?
}

/// Seconds a missing analysis is remembered before the host is asked again.
const NO_ANALYSIS_TTL_S: f64 = 2.0;

/// Seconds a track is held back after automix stepped aside from it.
const RETRY_HOLD_S: f64 = 10.0;

/// Re-picks after the planner refuses a pair (on top of the first pick).
const MAX_PLAN_RETRIES: u32 = 3;

/// Queue asks for one pick when the queue keeps offering skipped or refused tracks.
const MAX_PICK_TRIES: u32 = 8;

/// The refusal when the two decks cannot be put on opposite crossfader sides.
const NOT_OPPOSITE: &str = "decks are not on opposite crossfader sides";

/// The side a crossfader assignment routes to: `Some(true)` left, `Some(false)` right, `None` thru.
fn assigned_left(assign: XfaderAssign) -> Option<bool> {
    match assign {
        XfaderAssign::Left => Some(true),
        XfaderAssign::Right => Some(false),
        XfaderAssign::Thru => None,
    }
}

/// Whether the outgoing deck is on the left. A deck on thru is treated as left: the transition
/// routes it there.
fn out_on_left(snap: &EngineSnapshot, out: u8) -> bool {
    snap.mixer
        .channels
        .get(usize::from(out))
        .and_then(|c| assigned_left(c.assign))
        .unwrap_or(true)
}

/// How the pair sits on the crossfader for a transition, from the channel assignments in the
/// snapshot. Opposite sides need nothing changed. Otherwise the outgoing deck goes to its own side
/// (left when it is on thru) and the incoming deck to the other one; only the assignments that
/// differ are changed. Refused when either deck has no channel to route.
fn crossfader_route(snap: &EngineSnapshot, out: u8, inc: u8) -> Result<Route, &'static str> {
    let assign = |deck: u8| {
        snap.mixer
            .channels
            .get(usize::from(deck))
            .map(|c| c.assign)
            .ok_or(NOT_OPPOSITE)
    };
    let (a_out, a_in) = (assign(out)?, assign(inc)?);
    if let (Some(left_out), Some(left_in)) = (assigned_left(a_out), assigned_left(a_in)) {
        if left_out != left_in {
            return Ok(Route {
                out_left: left_out,
                reassign: Vec::new(),
            });
        }
    }
    let out_left = out_on_left(snap, out);
    let mut reassign = Vec::new();
    for (deck, current, left) in [(out, a_out, out_left), (inc, a_in, !out_left)] {
        let target = if left {
            XfaderAssign::Left
        } else {
            XfaderAssign::Right
        };
        if current != target {
            reassign.push((deck, f64::from(current.index()), f64::from(target.index())));
        }
    }
    Ok(Route { out_left, reassign })
}

/// The deck the next track goes to. A free deck (not playing) on the crossfader side opposite the
/// outgoing deck's wins; then a loaded one, then the other half of the pair.
fn partner_deck(snap: &EngineSnapshot, out: u8) -> Option<u8> {
    let pair = usize::from(out ^ 1);
    let out_left = out_on_left(snap, out);
    (0..snap.decks.len())
        .filter(|i| *i != usize::from(out) && !snap.decks[*i].playing)
        .min_by_key(|i| {
            let opposite = snap
                .mixer
                .channels
                .get(*i)
                .and_then(|c| assigned_left(c.assign))
                == Some(!out_left);
            (!opposite, !snap.decks[*i].loaded, *i != pair)
        })
        .and_then(|i| u8::try_from(i).ok())
}

/// The deck still holds the track it had (same length) and is in the expected play state.
fn deck_ok(snap: &EngineSnapshot, deck: u8, len: i64, playing: bool) -> bool {
    snap.decks
        .get(usize::from(deck))
        .is_some_and(|d| d.loaded && d.length_frames == len && d.playing == playing)
}
