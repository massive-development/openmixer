use super::*;
use om_core::param_id::SyncParam;
use std::fmt;

/// Why a plan stopped early. Shown in `last_error`.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum CancelReason {
    UserInput(String),
    Seek(u8),
    Unloaded(u8),
    Underrun,
    UserCancel,
    Disabled,
    SinkClosed,
}

impl fmt::Display for CancelReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UserInput(id) => write!(f, "cancelled: {id} moved"),
            Self::Seek(d) => write!(f, "cancelled: deck {d} seeked"),
            Self::Unloaded(d) => write!(f, "cancelled: deck {d} stopped or reloaded"),
            Self::Underrun => f.write_str("cancelled: repeated audio dropouts, automix is off"),
            Self::UserCancel => f.write_str("cancelled"),
            Self::Disabled => f.write_str("cancelled: automix turned off"),
            Self::SinkClosed => f.write_str("cancelled: engine closed"),
        }
    }
}

impl AutomixController {
    /// Why the plan has to stop, or else the beats loop wraps took the outgoing deck back by.
    pub(super) fn detect_input(
        &self,
        run: &Run,
        snap: &EngineSnapshot,
        now: f64,
        beat: f64,
        ended: bool,
    ) -> Result<f64, CancelReason> {
        let out = snap.decks[usize::from(run.out)];
        let inc = snap.decks[usize::from(run.inc)];
        if !out.loaded || out.length_frames != run.out_len || (!out.playing && !ended) {
            return Err(CancelReason::Unloaded(run.out));
        }
        if !inc.loaded || inc.length_frames != run.inc_len {
            return Err(CancelReason::Unloaded(run.inc));
        }
        let dt = (now - run.last_now).max(0.0);
        let slack = self.cfg.seek_slack_beats;
        let expected = dt * run.out_info.bpm * out.effective_rate.abs() / 60.0;
        let wrapped = wrapped_beats(&run.out_info, &out, run.last_beat, beat, expected, slack);
        let moved = beat - run.last_beat + wrapped;
        if !ended && (moved < -0.5 || moved > expected * 1.5 + slack) {
            return Err(CancelReason::Seek(run.out));
        }
        if let (Some(prev), Some(info)) = (run.last_in_beat, &run.inc_info) {
            if let Some(now_beat) = beat_of(info, &inc).filter(|_| inc.playing) {
                let expected = dt * info.bpm * inc.effective_rate.abs() / 60.0;
                let moved =
                    now_beat - prev + wrapped_beats(info, &inc, prev, now_beat, expected, slack);
                if moved < -0.5 || moved > expected * 1.5 + slack {
                    return Err(CancelReason::Seek(run.inc));
                }
            }
        }
        for w in &run.watches {
            // The outgoing deck stopping at its last frame is the end of the track, not a pause.
            if ended && w.id == play_id(run.out) {
                continue;
            }
            // Until automix claims the leader, sync may change it: that is not the user.
            if is_leader_id(&w.id) && !run.was_sent(&w.id) {
                continue;
            }
            let Some(v) = read_param(snap, &w.id) else {
                continue;
            };
            let tolerance = self.tolerance(&w.id);
            let lagging =
                run.ticks.saturating_sub(w.set_at) <= 1 && (v - w.prev).abs() <= tolerance;
            if (v - w.cur).abs() > tolerance && !lagging {
                return Err(CancelReason::UserInput(w.id.to_string()));
            }
        }
        Ok(wrapped)
    }

    /// The plan ran to its end: every control is at its final value. Apply the end moves.
    /// Stops a running plan and leaves the user in charge. See the module docs.
    pub(super) fn cancel_transition(
        &mut self,
        run: &mut Run,
        plan: &TransitionPlan,
        reason: CancelReason,
        snap: &EngineSnapshot,
        sink: &dyn CommandSink,
    ) {
        if let Some(stems) = run.stems.as_mut() {
            let _ = stems.cancel(self.cfg.stem_cancel, sink);
        }
        if self.cfg.restore_on_cancel {
            self.put_back(run, &plan.restore_on_cancel, &reason, snap, sink);
        }
        // The crossfader routing is not a musical move, so `restore_on_cancel` has no say in it.
        let routes = quiet_restores(plan, snap.mixer.crossfader);
        self.put_back(run, routes, &reason, snap, sink);
        self.last_error = reason.to_string();
        self.gates.clear();
        if reason == CancelReason::Underrun {
            self.gate(
                om_core::AutomixGateKind::Underrun,
                om_core::AutomixGateLevel::Blocked,
                None,
                reason.to_string(),
            );
        }
        self.suppressed = Some((run.out, run.out_len));
        self.progress = 0.0;
        self.plan_style = None;
        self.next_title.clear();
        self.run = None;
        self.state = AutomixState::Idle;
    }

    // ----- helpers -----

    /// How far `id` may be from its value without counting as moved: `eps` of its travel.
    fn tolerance(&self, id: &ParamId) -> f64 {
        let travel = match id {
            ParamId::Mixer(MixerParam::Channel { p, .. }) => match p {
                ChannelParam::Eq(_) => 54.0, // -48 to +6 dB
                ChannelParam::Trim => 4.0,
                ChannelParam::Filter => 2.0, // -1 to 1
                _ => 1.0,
            },
            // The narrowest tempo range, 8 % each way.
            ParamId::Deck {
                p: DeckParam::Rate, ..
            } => 0.16,
            _ => 1.0,
        };
        self.cfg.eps * travel
    }

    /// True when `value` leaves `id` where it is: controllers repeat themselves, and a resting
    /// fader flickers by a step. A control whose value cannot be read always counts as moved.
    pub(super) fn unchanged(&self, run: &Run, id: &ParamId, value: f64) -> bool {
        // Sync moves the leader and the stem fades move the stems without the run's knowledge.
        let stem_fade = run.stems.is_some() && matches!(id, ParamId::Stem { .. });
        if is_leader_id(id) || stem_fade {
            return false;
        }
        let watched = run.watches.iter().find(|w| &w.id == id).map(|w| w.cur);
        let known = watched
            .or_else(|| run.last_sent(id))
            .or_else(|| read_param(&run.before, id));
        known.is_some_and(|known| (value - known).abs() <= self.tolerance(id))
    }

    /// Sends each `(id, value)` the transition changed back to its value before. The control that
    /// caused the cancel and any control the user has moved keep what the user set.
    fn put_back(
        &self,
        run: &Run,
        restore: &[(ParamId, f64)],
        reason: &CancelReason,
        snap: &EngineSnapshot,
        sink: &dyn CommandSink,
    ) {
        let trigger = match reason {
            CancelReason::UserInput(id) => Some(id.as_str()),
            _ => None,
        };
        for (id, value) in restore {
            if !run.was_sent(id) || trigger == Some(id.to_string().as_str()) {
                continue;
            }
            let moved = run.watches.iter().find(|w| &w.id == id).is_some_and(|w| {
                read_param(snap, id).is_some_and(|v| (v - w.cur).abs() > self.tolerance(id))
            });
            if !moved {
                let _ = send(sink, id, *value);
            }
        }
    }

    /// Drops whatever is in flight without sending anything and goes to `state`.
    pub(super) fn drop_run(&mut self, state: AutomixState) {
        self.run = None;
        self.skip_pending = false;
        self.wait_until = 0.0;
        self.state = state;
        self.progress = 0.0;
        self.plan_style = None;
        self.next_title.clear();
    }

    /// The current track on `out` had its turn (failed or skipped): do not try it again.
    pub(super) fn fail_run(
        &mut self,
        out: u8,
        out_len: i64,
        kind: om_core::AutomixGateKind,
        message: &str,
    ) {
        self.block(kind, None, message);
        self.suppressed = Some((out, out_len));
        self.force_start = false;
    }

    /// Stops whatever runs, for a user cancel or `enable` going off.
    pub(super) fn abort(
        &mut self,
        reason: CancelReason,
        snap: &EngineSnapshot,
        sink: &dyn CommandSink,
    ) {
        match self.state {
            AutomixState::Transitioning => {
                if let Some(mut run) = self.run.take() {
                    if let Some(plan) = run.plan.take() {
                        self.cancel_transition(&mut run, &plan, reason, snap, sink);
                        return;
                    }
                }
                self.drop_run(AutomixState::Idle);
            }
            AutomixState::Idle => {
                if reason == CancelReason::UserCancel {
                    // Skip the transition that would come for the track playing now.
                    if let Some(out) = playing_deck(snap) {
                        let len = snap.decks[usize::from(out)].length_frames;
                        self.suppressed = Some((out, len));
                        self.last_error = reason.to_string();
                    }
                }
            }
            _ => {
                if reason == CancelReason::UserCancel {
                    if let Some(run) = &self.run {
                        self.suppressed = Some((run.out, run.out_len));
                    }
                    self.last_error = reason.to_string();
                }
                self.drop_run(AutomixState::Idle);
            }
        }
    }
}

/// The assignments to put back with the crossfader at `position`: all of them, or none when that
/// would change the level of either channel. The new deck would jump to full level or fall silent,
/// and so would the echo still ringing on the channel of the deck that stopped.
pub(super) fn quiet_restores(plan: &TransitionPlan, position: f32) -> &[(ParamId, f64)] {
    let given = plan.values_at(plan.end_beat());
    let quiet = |(id, was): &(ParamId, f64)| {
        let now = given
            .iter()
            .find(|(i, _)| i == id)
            .map_or(*was, |(_, v)| *v);
        (side_level(*was, position) - side_level(now, position)).abs() <= SAME_LEVEL
    };
    if plan.route_restore.iter().all(quiet) {
        &plan.route_restore
    } else {
        &[]
    }
}

/// Two levels this close sound the same.
const SAME_LEVEL: f32 = 0.02;

/// How loud the crossfader at `position` leaves a channel with assignment value `assign` (0 thru,
/// 1 left, 2 right). The linear law will do for a comparison: both curves have two sides equally
/// loud at the same positions.
fn side_level(assign: f64, position: f32) -> f32 {
    match assign.round() as u8 {
        1 => 1.0 - position,
        2 => position,
        _ => 1.0,
    }
}

/// True when input on `id` could affect the pair of decks automix is mixing.
pub(super) fn involves(run: &Run, id: &ParamId) -> bool {
    let decks = [run.out, run.inc];
    match id {
        // Listening in the headphones changes nothing the room hears.
        ParamId::Mixer(MixerParam::Channel {
            p: ChannelParam::Pfl,
            ..
        }) => false,
        ParamId::Mixer(MixerParam::Channel { ch, .. }) => decks.contains(ch),
        ParamId::Mixer(MixerParam::Crossfader | MixerParam::CrossfaderCurve) => true,
        ParamId::Deck { deck, .. } | ParamId::Stem { deck, .. } => decks.contains(deck),
        ParamId::Fx {
            rack: om_core::param_id::FxRack::Channel(ch),
            ..
        } => decks.contains(ch),
        // The keep-sync settings do not move a deck.
        ParamId::Sync(p) => !matches!(
            p,
            SyncParam::KeepOnPause | SyncParam::KeepOnJump | SyncParam::KeepOnLoad
        ),
        _ => false,
    }
}
