use super::*;
use crate::plan::LENGTHS;
use om_core::{AutomixGateKind as Kind, AutomixGateLevel as Level, AutomixStyle};
use readiness::plan_gate;

impl AutomixController {
    // ----- Idle -----

    pub(super) fn tick_idle(
        &mut self,
        now: f64,
        snap: &EngineSnapshot,
        sink: &dyn CommandSink,
        host: &mut dyn AutomixHost,
    ) {
        self.progress = 0.0;
        self.plan_style = None;
        self.next_title.clear();
        self.next_bpm = None;
        self.next_key.clear();
        // A `automix.start` press is for this tick only: whatever happens below, it is spent.
        let force = std::mem::take(&mut self.force_start);
        let Some(out) = playing_deck(snap) else {
            self.gates.clear();
            self.remaining_beats = None;
            if force && snap.decks.iter().any(|d| d.playing) {
                // As after a cancelled fade: automix cannot tell which deck to mix out of.
                self.last_error = "two decks are playing: stop one, then press Start".to_owned();
            }
            return;
        };
        let out_len = snap.decks[usize::from(out)].length_frames;
        if self
            .suppressed
            .is_some_and(|(d, l)| d == out && l == out_len)
            || self
                .hold
                .is_some_and(|(d, l, until)| d == out && l == out_len && now < until)
        {
            self.remaining_beats = None;
            return;
        }
        if self.stale_deck.is_some_and(|(d, _, _)| d == out) {
            self.stale_deck = None;
        }
        self.gates.clear();
        let Some(info) = self.out_info(out, out_len, now, host) else {
            self.no_analysis_yet(out, out_len);
            self.remaining_beats = None;
            return;
        };
        let Some(out_beat) = beat_of(&info, &snap.decks[usize::from(out)]) else {
            self.no_analysis_yet(out, out_len);
            return;
        };
        let remaining = info.length_beats - out_beat;
        self.remaining_beats = Some(remaining.max(0.0));
        if (remaining > self.cfg.arm_beats || !self.cfg.autostart) && !force {
            return;
        }
        if !self.outgoing_ready(&info, out_beat) {
            self.suppressed = Some((out, out_len));
            return;
        }
        let Some(inc) = partner_deck(snap, out) else {
            self.fail_run(
                out,
                out_len,
                Kind::FreeDeck,
                "no free deck for the next track",
            );
            return;
        };
        let route = match crossfader_route(snap, out, inc) {
            Ok(route) => route,
            Err(error) => {
                self.fail_run(out, out_len, Kind::Routing, error);
                return;
            }
        };
        if self.waits_for_fader(snap, inc, force) {
            return;
        }
        let mut run = Run {
            out,
            inc,
            out_info: info,
            inc_info: None,
            title: String::new(),
            plan: None,
            route,
            stems: None,
            watches: Vec::new(),
            out_len,
            inc_len: 0,
            cue_frame: 0,
            armed_at: now,
            last_beat: out_beat,
            last_in_beat: None,
            last_now: now,
            load_started: now,
            underruns: 0,
            dropouts: 0,
            last_dropout: f64::NEG_INFINITY,
            looped: 0.0,
            unwatched: Vec::new(),
            before: Box::new(snap.clone()),
            sent: Vec::new(),
            ticks: 0,
            auto_loaded: false,
            plan_tries: 0,
            pick: None,
        };
        let partner = &snap.decks[usize::from(inc)];
        let stale = self.is_stale(inc, partner.length_frames, host)
            || self.history.played_out(inc, out)
            || self.nearly_over(inc, partner, host);
        if partner.loaded && !stale {
            // The user cued a track on the free deck: mix into it as it is.
            run.title = host.deck_title(inc);
            self.next_title.clone_from(&run.title);
            self.run = Some(run);
            self.state = AutomixState::Loading;
            self.tick_loading_ready(now, snap, sink, host, force);
            return;
        }
        let Some(track) = self.next_pick(out, out_len, host) else {
            let queue = &self.queue.error;
            let message = if queue.is_empty() {
                "no track in the queue".to_owned()
            } else {
                format!("no track in the queue: {queue}")
            };
            self.fail_run(out, out_len, Kind::Queue, &message);
            return;
        };
        match host.start_load(inc, &track) {
            Ok(()) => {
                run.auto_loaded = true;
                run.pick = Some(track.id);
                run.title = track.title.clone();
                self.next_title = track.title;
                self.next_bpm = track.bpm;
                self.next_key = track.key;
                self.last_error.clear();
                self.run = Some(run);
                self.force_start = force;
                self.state = AutomixState::Loading;
            }
            Err(error) => self.load_failed(&track.title, &error),
        }
    }

    /// Whether the user left `deck` so near the end of its track that it would run out before the
    /// mix after the next one. A track still at its start is wanted however short it is.
    fn nearly_over(&self, deck: u8, at: &DeckSnapshot, host: &mut dyn AutomixHost) -> bool {
        let longest = LENGTHS.into_iter().fold(0.0, f64::max);
        let needed = self.cfg.length_beats.unwrap_or(longest)
            + self.cfg.lead_beats
            + self.cfg.min_length_beats;
        at.position_frames > 0
            && host.deck_info(deck).is_some_and(|info| {
                beat_of(&info, at).is_some_and(|beat| info.length_beats - beat < needed)
            })
    }

    /// Whether `deck` still holds the track automix stopped on. The track id decides when both
    /// sides know it; otherwise the length does.
    fn is_stale(&self, deck: u8, len: i64, host: &mut dyn AutomixHost) -> bool {
        let Some((d, stale_len, stale_id)) = self.stale_deck else {
            return false;
        };
        if d != deck || stale_len != len {
            return false;
        }
        match (
            stale_id,
            host.deck_info(deck).and_then(|i| i.loaded_track_id),
        ) {
            (Some(was), Some(now)) => was == now,
            _ => true,
        }
    }

    /// The queue's next track for the outgoing track on `out`. Picks skipped for that track are
    /// asked for again, a few times, and passed over.
    pub(super) fn next_pick(
        &mut self,
        out: u8,
        out_len: i64,
        host: &mut dyn AutomixHost,
    ) -> Option<NextTrack> {
        let gate = self.tempo_gate();
        let skipped: Vec<i64> = self
            .skipped
            .iter()
            .filter(|(d, l, _)| *d == out && *l == out_len)
            .map(|(_, _, id)| *id)
            .collect();
        let mut pick = None;
        for _ in 0..MAX_PICK_TRIES {
            let Some(track) = host.next_track(out, gate) else {
                break;
            };
            if !skipped.contains(&track.id) {
                pick = Some(track);
                break;
            }
        }
        self.queue = host.queue_report();
        pick
    }

    /// `automix.skip` while a pick is loading or armed. An automix pick is abandoned: the track
    /// is not mixed in and is not picked again for this outgoing track, and the next pick comes
    /// from the queue once the outgoing track is near its end. A track the user cued is left
    /// alone, and this outgoing track gets no automatic transition.
    pub(super) fn skip_pick(&mut self, snap: &EngineSnapshot) {
        let Some(run) = self.run.take() else {
            self.state = AutomixState::Idle;
            return;
        };
        let title = if run.title.is_empty() {
            "the next track".to_owned()
        } else {
            run.title.clone()
        };
        match (run.auto_loaded, run.pick) {
            (true, Some(id)) => {
                self.skipped
                    .retain(|(d, l, _)| *d == run.out && *l == run.out_len);
                self.skipped.push((run.out, run.out_len, id));
                // The incoming deck holds the pick now (it is armed or just loaded): it is not a cue.
                let len = snap.decks[usize::from(run.inc)].length_frames;
                self.stale_deck = Some((run.inc, len, Some(id)));
                self.last_error = format!("skipped {title}");
            }
            _ => {
                self.suppressed = Some((run.out, run.out_len));
                self.last_error = format!("skipped {title}; the cued track stays on its deck");
            }
        }
        self.drop_run(AutomixState::Idle);
    }

    /// Reports a playing track with no analysis: the gate every tick, `last_error` once a track.
    fn no_analysis_yet(&mut self, deck: u8, len: i64) {
        let (level, message) = if self.out_pending {
            (Level::Waiting, "waiting for the playing track's analysis")
        } else {
            (Level::Blocked, "no analysis for the playing track yet")
        };
        self.gate(Kind::Grid, level, Some(deck), message);
        if self.no_analysis_told != Some((deck, len)) {
            self.no_analysis_told = Some((deck, len));
            self.last_error = "no analysis for the playing track yet".to_owned();
        }
    }

    pub(super) fn out_info(
        &mut self,
        deck: u8,
        len: i64,
        now: f64,
        host: &mut dyn AutomixHost,
    ) -> Option<DeckInfo> {
        if let Some((d, l, info)) = &self.out_cache {
            if *d == deck && *l == len {
                return Some(info.clone());
            }
        }
        if let Some((d, l, until)) = self.no_analysis {
            if d == deck && l == len && now < until {
                return None;
            }
        }
        let info = host.deck_info(deck).filter(|i| i.grid.is_some());
        match info {
            Some(info) => {
                // Only an analysed deck is worth caching: a track loaded before its analysis
                // finished has no grid yet, and it is read again once the lookup has expired.
                self.out_cache = Some((deck, len, info.clone()));
                self.no_analysis = None;
                Some(info)
            }
            None => {
                self.out_pending = host.analysis_pending(deck);
                self.no_analysis = Some((deck, len, now + NO_ANALYSIS_TTL_S));
                None
            }
        }
    }

    // ----- Loading -----

    pub(super) fn tick_loading(
        &mut self,
        now: f64,
        snap: &EngineSnapshot,
        sink: &dyn CommandSink,
        host: &mut dyn AutomixHost,
    ) {
        let Some(run) = &self.run else {
            self.state = AutomixState::Idle;
            return;
        };
        let (out, inc, started) = (run.out, run.inc, run.load_started);
        let (auto, out_len) = (run.auto_loaded, run.out_len);
        if !deck_ok(snap, out, out_len, true) {
            self.drop_run(AutomixState::Idle);
            return;
        }
        if snap.decks[usize::from(inc)].playing {
            // The user started the incoming deck while automix waited: it is theirs now.
            self.hold = Some((out, out_len, now + RETRY_HOLD_S));
            self.gate(
                Kind::Cue,
                Level::Blocked,
                Some(inc),
                "the deck was started by hand",
            );
            self.drop_run(AutomixState::Idle);
            return;
        }
        if !self.skip_pending && now < self.wait_until {
            return;
        }
        // A cued track is already there: there is no load to poll.
        let poll = if auto {
            host.poll_load(inc)
        } else {
            LoadPoll::Ready
        };
        match poll {
            LoadPoll::Pending => {
                if now - started > self.cfg.load_timeout_s {
                    let title = self.next_title.clone();
                    self.load_failed(&title, "timed out");
                }
            }
            LoadPoll::Failed(error) => {
                let title = self.next_title.clone();
                self.load_failed(&title, &error);
            }
            LoadPoll::Ready => {
                let force = std::mem::take(&mut self.force_start);
                self.tick_loading_ready(now, snap, sink, host, force);
            }
        }
    }

    pub(super) fn load_failed(&mut self, title: &str, error: &str) {
        self.load_failures += 1;
        self.last_error = format!("could not load {title}: {error}");
        self.drop_run(AutomixState::Idle);
        if self.load_failures >= self.cfg.max_load_failures {
            self.control.set_enabled(false);
            self.last_error
                .push_str("; automix is off after repeated failures");
            self.load_failures = 0;
        }
    }

    /// The incoming deck holds its track: cue it, plan, arm.
    pub(super) fn tick_loading_ready(
        &mut self,
        now: f64,
        snap: &EngineSnapshot,
        sink: &dyn CommandSink,
        host: &mut dyn AutomixHost,
        asap: bool,
    ) {
        let Some(mut run) = self.run.take() else {
            return;
        };
        if std::mem::take(&mut self.skip_pending) {
            // `automix.skip` came while the pick was loading: it is abandoned now that it is loaded.
            self.run = Some(run);
            self.skip_pick(snap);
            return;
        }
        self.gates.clear();
        // The routing is made again now: the user may have moved an assignment while loading.
        match crossfader_route(snap, run.out, run.inc) {
            Ok(route) => run.route = route,
            Err(error) => {
                self.fail_run(run.out, run.out_len, Kind::Routing, error);
                self.drop_run(AutomixState::Idle);
                return;
            }
        }
        let inc_snap = snap.decks[usize::from(run.inc)];
        let found = host.deck_info(run.inc).filter(|_| inc_snap.loaded);
        let has_grid = found.as_ref().is_some_and(|i| i.grid.is_some());
        if inc_snap.loaded && !has_grid && host.analysis_pending(run.inc) {
            // Not a failure: the grid is on its way, and the deck is waited for.
            self.gate(
                Kind::PendingAnalysis,
                Level::Waiting,
                Some(run.inc),
                format!("waiting for the analysis of {}", run.title),
            );
            self.force_start = asap;
            self.wait_until = now + NO_ANALYSIS_TTL_S;
            self.run = Some(run);
            self.state = AutomixState::Loading;
            return;
        }
        self.wait_until = 0.0;
        let Some(mut inc_info) = found else {
            let title = run.title.clone();
            self.run = None;
            self.state = AutomixState::Idle;
            if run.auto_loaded {
                self.load_failed(&title, "no analysis for the track");
                self.gate(
                    Kind::Load,
                    Level::Blocked,
                    Some(run.inc),
                    "no analysis for the track",
                );
            } else {
                // The user's cue cannot be mixed: leave it, and count no load failure.
                let message = format!("no analysis for {title}");
                self.fail_run(run.out, run.out_len, Kind::Grid, &message);
            }
            return;
        };
        // A track the user left at a cue point keeps it; a fresh one is cued at its mix-in.
        if inc_snap.position_frames > 0 {
            if let Some(grid) = &inc_info.grid {
                inc_info.user_cue = Some(grid.beat_at_frame(inc_snap.position_frames));
            }
        }
        let out_snap = snap.decks[usize::from(run.out)];
        let out_beat = beat_of(&run.out_info, &out_snap).unwrap_or(run.last_beat);
        let plan = {
            let opts = self.plan_options(snap, &run, &out_snap, out_beat, asap);
            self.planner
                .plan(&run.out_info, &inc_info, self.control.style(), &opts)
        };
        // A style the pair cannot take falls back to a cut, so the outgoing deck does not run on
        // into dead air. Only a pair that cannot be cut either is dropped.
        let plan = match plan {
            Err(error) if self.control.style() != AutomixStyle::Cut => {
                let opts = self.plan_options(snap, &run, &out_snap, out_beat, asap);
                match self
                    .planner
                    .plan(&run.out_info, &inc_info, AutomixStyle::Cut, &opts)
                {
                    Ok(plan) => Ok(plan),
                    Err(_) => Err(error),
                }
            }
            other => other,
        };
        let plan = match plan {
            Ok(plan) => plan,
            Err(error) => {
                if run.auto_loaded && run.plan_tries < MAX_PLAN_RETRIES {
                    run.plan_tries += 1;
                    if let Some(id) = run.pick {
                        // The refused track is not offered again for this outgoing track.
                        self.skipped.push((run.out, run.out_len, id));
                    }
                    if let Some(track) = self.next_pick(run.out, run.out_len, host) {
                        if host.start_load(run.inc, &track).is_ok() {
                            // Another track goes to the incoming deck; the load is polled next tick.
                            run.pick = Some(track.id);
                            run.title = track.title.clone();
                            self.next_title.clone_from(&track.title);
                            self.next_bpm = track.bpm;
                            self.next_key = track.key;
                            self.last_error =
                                format!("no transition: {error}; trying another track");
                            let (kind, deck) = plan_gate(&error);
                            self.gate(kind, Level::Waiting, deck, self.last_error.clone());
                            run.load_started = now;
                            self.force_start = asap;
                            self.run = Some(run);
                            self.state = AutomixState::Loading;
                            return;
                        }
                    }
                }
                if run.auto_loaded {
                    // The refused track stays on the incoming deck: it is not a cue to mix into.
                    let len = snap.decks[usize::from(run.inc)].length_frames;
                    self.stale_deck = Some((run.inc, len, run.pick));
                }
                let (kind, deck) = plan_gate(&error);
                self.block(kind, deck, format!("no transition: {error}"));
                self.suppressed = Some((run.out, run.out_len));
                self.state = AutomixState::Idle;
                self.next_title.clear();
                self.force_start = false;
                return;
            }
        };
        run.cue_frame = if inc_snap.position_frames > 0 {
            inc_snap.position_frames
        } else {
            inc_info
                .grid
                .as_ref()
                .map_or(0, |g| g.frame_at_beat(plan.in_cue_beat))
        };
        if inc_snap.position_frames <= 0 && inc_snap.length_frames > 0 && run.cue_frame > 0 {
            let fraction = run.cue_frame as f64 / inc_snap.length_frames as f64;
            let seek = ParamId::Deck {
                deck: run.inc,
                p: DeckParam::Seek,
            };
            if let Err(error) = send(sink, &seek, fraction.clamp(0.0, 1.0)) {
                self.last_error = format!("could not cue the next track: {error}");
                self.state = AutomixState::Idle;
                return;
            }
        }
        run.inc_len = inc_snap.length_frames;
        run.inc_info = Some(inc_info);
        run.last_now = now;
        run.armed_at = now;
        self.plan_style = Some(plan.style);
        let (asked, used) = (self.control.style(), plan.style);
        if asked != AutomixStyle::Auto && asked != used {
            let message = format!(
                "{} is not possible here: using {}",
                asked.label(),
                used.label()
            );
            self.gate(Kind::Style, Level::Fallback, None, message);
        }
        run.plan = Some(plan);
        self.load_failures = 0;
        self.last_error.clear();
        self.run = Some(run);
        self.state = AutomixState::Armed;
    }

    /// The tempo gate for the queue: an explicit beat-matched style needs its tempo window. `Auto`
    /// picks any tempo (a wide gap becomes a cut) and a cut needs no tempo at all.
    pub(super) fn tempo_gate(&self) -> Option<f64> {
        match self.control.style() {
            AutomixStyle::Auto | AutomixStyle::Cut => None,
            _ => Some(self.cfg.max_bpm_ratio),
        }
    }

    pub(super) fn plan_options<'a>(
        &self,
        snap: &'a EngineSnapshot,
        run: &Run,
        out_snap: &DeckSnapshot,
        out_beat: f64,
        asap: bool,
    ) -> PlanOptions<'a> {
        PlanOptions {
            max_bpm_ratio: self.cfg.max_bpm_ratio,
            min_length_beats: self.cfg.min_length_beats,
            length_beats: self.cfg.length_beats,
            out_position_beat: out_beat,
            lead_beats: self.cfg.lead_beats,
            start_asap: asap,
            out_rate: if out_snap.effective_rate > 0.0 {
                out_snap.effective_rate
            } else {
                1.0
            },
            route: run.route.clone(),
            echo_unit: self.cfg.echo_unit,
            snapshot: Some(snap),
            policy: self.cfg.policy,
        }
    }

    // ----- Armed -----

    pub(super) fn tick_armed(
        &mut self,
        now: f64,
        snap: &EngineSnapshot,
        sink: &dyn CommandSink,
        host: &mut dyn AutomixHost,
    ) {
        let force = std::mem::take(&mut self.force_start);
        let Some(mut run) = self.run.take() else {
            self.state = AutomixState::Idle;
            return;
        };
        let out_snap = snap.decks[usize::from(run.out)];
        let inc_snap = snap.decks[usize::from(run.inc)];
        let grace = now - run.armed_at <= self.cfg.cue_grace_s;
        let cue_tolerance = (inc_snap.file_sample_rate.max(8000.0) * 0.25) as i64;
        let cue_moved = !grace && (inc_snap.position_frames - run.cue_frame).abs() > cue_tolerance;
        // The routing the plan was made for must still hold: a moved assignment is user input.
        let routed = crossfader_route(snap, run.out, run.inc).ok().as_ref() == Some(&run.route);
        if !deck_ok(snap, run.out, run.out_len, true)
            || !deck_ok(snap, run.inc, run.inc_len, false)
            || cue_moved
            || !routed
        {
            // The user took over one of the decks: step aside, and hold the outgoing track back for a
            // while so the same pair is not armed again on the next tick.
            self.hold = Some((run.out, run.out_len, now + RETRY_HOLD_S));
            self.gates.clear();
            self.gate(
                Kind::Cue,
                Level::Blocked,
                Some(run.inc),
                "a deck was taken over: automix stepped aside",
            );
            self.next_title.clear();
            self.plan_style = None;
            self.state = AutomixState::Idle;
            return;
        }
        let Some(out_beat) = beat_of(&run.out_info, &out_snap) else {
            self.run = Some(run);
            return;
        };
        self.remaining_beats = Some((run.out_info.length_beats - out_beat).max(0.0));
        if self.waits_for_fader(snap, run.inc, true) {
            // Pulled down since: idle picks the pair up again once the fader is back.
            self.drop_run(AutomixState::Idle);
            return;
        }
        if force {
            // `automix.start`: replan to begin at the first bar the lead allows.
            if let Some(inc_info) = run.inc_info.clone() {
                let opts = self.plan_options(snap, &run, &out_snap, out_beat, true);
                match self
                    .planner
                    .plan(&run.out_info, &inc_info, self.control.style(), &opts)
                {
                    Ok(plan) => {
                        self.plan_style = Some(plan.style);
                        run.plan = Some(plan);
                    }
                    Err(error) => {
                        let (kind, deck) = plan_gate(&error);
                        self.gates.clear();
                        self.block(kind, deck, format!("no transition: {error}"));
                        self.suppressed = Some((run.out, run.out_len));
                        self.next_title.clear();
                        self.plan_style = None;
                        self.state = AutomixState::Idle;
                        return;
                    }
                }
            }
        }
        self.slide_to_outgoing(&mut run, snap, out_beat, sink);
        run.last_beat = out_beat;
        let start = run.plan.as_ref().map(|p| p.start_beat);
        if start.is_some_and(|s| out_beat >= s) {
            let underruns = host.underruns(run.out) + host.underruns(run.inc);
            self.begin(now, snap, underruns, run);
        } else {
            self.run = Some(run);
        }
    }

    /// Brings the crossfader to the outgoing deck's side over the lead before a mix, so the fade
    /// starts there with no step in level. A reassigned pair moves with its assignments instead,
    /// and a cut has nothing to fade.
    fn slide_to_outgoing(
        &self,
        run: &mut Run,
        snap: &EngineSnapshot,
        out_beat: f64,
        sink: &dyn CommandSink,
    ) {
        let Some(plan) = run.plan.as_ref() else {
            return;
        };
        let left = plan.start_beat - out_beat;
        let fades = plan.length_beats > 0.0 && run.route.reassign.is_empty();
        if !fades || left <= 0.0 || left > self.cfg.lead_beats {
            return;
        }
        let edge = if run.route.out_left { 0.0 } else { 1.0 };
        let at = f64::from(snap.mixer.crossfader);
        // The share of the way this tick takes is its share of the beats still to go.
        let moved = (out_beat - run.last_beat).max(0.0);
        let next = at + (edge - at) * moved / (moved + left);
        if next != at {
            // A full queue costs one step: the next tick aims for the same place.
            let id = ParamId::Mixer(MixerParam::Crossfader);
            if send(sink, &id, next).is_ok() {
                run.record(id, next);
            }
        }
    }

    pub(super) fn begin(&mut self, now: f64, snap: &EngineSnapshot, underruns: u64, mut run: Run) {
        run.dropouts = 0;
        run.last_dropout = f64::NEG_INFINITY;
        run.looped = 0.0;
        let Some(plan) = run.plan.as_ref() else {
            return;
        };
        // Watch what the user could move: the crossfader, both channel faders, the play flags and
        // every readable id the plan drives. The baseline is what they are now.
        let mut ids: Vec<ParamId> = vec![
            ParamId::Mixer(MixerParam::Crossfader),
            fader(run.out),
            fader(run.inc),
            play_id(run.out),
            play_id(run.inc),
        ];
        for id in plan.step_ids() {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        run.watches = ids
            .into_iter()
            .filter_map(|id| {
                read_param(snap, &id).map(|v| Watch {
                    id,
                    cur: v,
                    prev: v,
                    set_at: 0,
                })
            })
            .collect();
        run.stems = plan.stem_plan.clone().map(StemFadeRunner::new);
        run.last_now = now;
        run.underruns = underruns;
        self.run = Some(run);
        self.state = AutomixState::Transitioning;
    }
}
