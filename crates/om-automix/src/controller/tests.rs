use super::*;
use crate::fixtures::{info, LENGTH_BEATS};
use crate::readback::blank_snapshot;
use crate::stem_fade::CancelMode;
use om_core::param_id::{AutomixParam, EqBand, FxParam, FxRack, StemParam};
use om_core::{AutomixGateLevel, AutomixStyle, ParamTarget, XfaderAssign};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

const DT: f64 = 1.0 / 30.0;
const RATE: f64 = 44_100.0;
const BPM: f64 = 120.0;
const FRAMES_PER_BEAT: f64 = RATE * 60.0 / BPM;

#[derive(Default)]
struct Log {
    cmds: Mutex<Vec<Command>>,
    closed: AtomicBool,
}

impl CommandSink for Log {
    fn send(&self, cmd: Command) -> Result<(), CommandError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(CommandError::Closed);
        }
        self.cmds.lock().unwrap().push(cmd);
        Ok(())
    }
}

#[derive(Default)]
struct FakeHost {
    queue: Vec<NextTrack>,
    tracks: HashMap<i64, DeckInfo>,
    infos: HashMap<u8, DeckInfo>,
    starts: Vec<(u8, i64)>,
    pending: Option<(u8, u32)>,
    ready: Vec<u8>,
    fail: Option<String>,
    never_ready: bool,
    underruns: [u64; 2],
    /// The tempo gate each pick was asked with.
    gates: Vec<Option<f64>>,
    /// How many times the controller asked for a deck's info.
    info_calls: u32,
    /// Decks whose analysis is still running.
    analysing: Vec<u8>,
    report: om_core::AutomixQueueReport,
}

impl AutomixHost for FakeHost {
    fn next_track(&mut self, _playing: u8, tempo_gate: Option<f64>) -> Option<NextTrack> {
        self.gates.push(tempo_gate);
        (!self.queue.is_empty()).then(|| self.queue.remove(0))
    }

    fn start_load(&mut self, deck: u8, track: &NextTrack) -> Result<(), String> {
        self.starts.push((deck, track.id));
        let mut info = self.tracks.get(&track.id).cloned().ok_or("unknown track")?;
        info.deck = deck;
        info.loaded_track_id = Some(track.id);
        self.infos.insert(deck, info);
        self.pending = Some((deck, 3));
        Ok(())
    }

    fn poll_load(&mut self, deck: u8) -> LoadPoll {
        if let Some(error) = &self.fail {
            return LoadPoll::Failed(error.clone());
        }
        if self.ready.contains(&deck) {
            LoadPoll::Ready
        } else {
            LoadPoll::Pending
        }
    }

    fn deck_info(&mut self, deck: u8) -> Option<DeckInfo> {
        self.info_calls += 1;
        self.infos.get(&deck).cloned()
    }

    fn analysis_pending(&mut self, deck: u8) -> bool {
        self.analysing.contains(&deck)
    }

    fn queue_report(&mut self) -> om_core::AutomixQueueReport {
        self.report.clone()
    }

    fn deck_title(&mut self, _deck: u8) -> String {
        "cued by hand".to_owned()
    }

    fn underruns(&self, deck: u8) -> u64 {
        self.underruns.get(usize::from(deck)).copied().unwrap_or(0)
    }
}

struct Sim {
    ctrl: AutomixController,
    control: Arc<AutomixControl>,
    snap: EngineSnapshot,
    sink: Log,
    host: FakeHost,
    now: f64,
    n: u32,
    dt: f64,
    #[allow(dead_code)]
    fx: Vec<(String, f64)>,
    states: Vec<AutomixState>,
}

fn beat(b: f64) -> i64 {
    (b * FRAMES_PER_BEAT) as i64
}

impl Sim {
    /// Deck 0 plays at `at_beat`, deck 1 is empty, one track queued.
    fn new(at_beat: f64, stems: bool) -> Self {
        Self::with(
            AutomixConfig::default(),
            at_beat,
            stems,
            info(1, BPM, "8A", stems),
        )
    }

    fn with(cfg: AutomixConfig, at_beat: f64, stems: bool, next: DeckInfo) -> Self {
        let control = Arc::new(AutomixControl::new());
        control.set_enabled(true);
        control.set_style(AutomixStyle::Crossfade);
        let mut snap = blank_snapshot(2);
        for d in &mut snap.decks {
            d.length_frames = beat(LENGTH_BEATS);
        }
        snap.decks[0].playing = true;
        snap.decks[0].position_frames = beat(at_beat);
        snap.decks[1].loaded = false;
        snap.decks[1].length_frames = 0;
        if stems {
            snap.stems[0] = [om_core::StemSnapshot {
                available: true,
                ..Default::default()
            }; 4];
        }
        let mut host = FakeHost::default();
        let mut outgoing = info(0, BPM, "8A", stems);
        outgoing.loaded_track_id = Some(6);
        host.infos.insert(0, outgoing);
        host.tracks.insert(7, next);
        host.queue.push(NextTrack {
            id: 7,
            title: "Next One".into(),
            bpm: None,
            key: String::new(),
        });
        Self {
            ctrl: AutomixController::new(cfg, Arc::clone(&control)),
            control,
            snap,
            sink: Log::default(),
            host,
            now: 0.0,
            n: 0,
            dt: DT,
            fx: Vec::new(),
            states: Vec::new(),
        }
    }

    fn cmds(&self) -> Vec<Command> {
        self.sink.cmds.lock().unwrap().clone()
    }

    fn sent(&self, id: &str) -> Vec<f64> {
        self.cmds()
            .iter()
            .filter_map(|c| match c {
                Command::Param { id: i, value } if i.to_string() == id => Some(*value),
                _ => None,
            })
            .collect()
    }

    /// The world moves one tick, then the controller runs and its commands take effect.
    fn tick(&mut self) {
        self.now += self.dt;
        self.n += 1;
        for d in &mut self.snap.decks {
            if d.playing && d.loaded {
                d.position_frames += (self.dt * RATE * d.effective_rate) as i64;
                let length = d.loop_end - d.loop_start;
                while d.looping && length > 0 && d.position_frames >= d.loop_end {
                    d.position_frames -= length;
                }
            }
        }
        if let Some((deck, after)) = self.host.pending {
            if self.host.fail.is_some() {
                self.host.pending = None;
            } else if self.n >= after {
                let d = &mut self.snap.decks[usize::from(deck)];
                d.loaded = true;
                d.position_frames = 0;
                d.length_frames = beat(LENGTH_BEATS);
                if let Some(i) = self.host.infos.get(&deck) {
                    if i.has_stems {
                        self.snap.stems[usize::from(deck)] = [om_core::StemSnapshot {
                            available: true,
                            ..Default::default()
                        }; 4];
                    }
                }
                if !self.host.never_ready {
                    self.host.ready.push(deck);
                }
                self.host.pending = None;
            }
        }
        self.snap.ticks += 1;
        let before = self.sink.cmds.lock().unwrap().len();
        self.ctrl
            .tick(self.now, &self.snap, &self.sink, &mut self.host);
        let new: Vec<Command> = self.sink.cmds.lock().unwrap()[before..].to_vec();
        for c in &new {
            self.apply(c);
        }
        let state = self.ctrl.state();
        if self.states.last() != Some(&state) {
            self.states.push(state);
        }
    }

    fn run(&mut self, ticks: u32) {
        for _ in 0..ticks {
            self.tick();
        }
    }

    fn run_until(&mut self, what: &str, max: u32, done: impl Fn(&Sim) -> bool) {
        for _ in 0..max {
            if done(self) {
                return;
            }
            self.tick();
        }
        panic!(
            "never reached: {what} (state {:?}, error {:?})",
            self.ctrl.state(),
            self.ctrl.snapshot().last_error
        );
    }

    fn apply(&mut self, cmd: &Command) {
        let Command::Param { id, value } = cmd else {
            return;
        };
        let v = *value;
        match id {
            ParamId::Mixer(MixerParam::Crossfader) => self.snap.mixer.crossfader = v as f32,
            ParamId::Mixer(MixerParam::Channel { ch, p }) => {
                let c = &mut self.snap.mixer.channels[usize::from(*ch)];
                match p {
                    ChannelParam::Fader => c.fader = v as f32,
                    ChannelParam::Trim => c.trim = v as f32,
                    ChannelParam::Filter => c.filter = v as f32,
                    ChannelParam::Xfader => {
                        c.assign = match v.round() as u8 {
                            1 => XfaderAssign::Left,
                            2 => XfaderAssign::Right,
                            _ => XfaderAssign::Thru,
                        }
                    }
                    ChannelParam::Eq(b) => {
                        c.eq[match b {
                            EqBand::Low => 0,
                            EqBand::Mid => 1,
                            EqBand::High => 2,
                        }] = v as f32
                    }
                    _ => {}
                }
            }
            ParamId::Deck { deck, p } => {
                let len = self.snap.decks[usize::from(*deck)].length_frames;
                match p {
                    DeckParam::Play => self.snap.decks[usize::from(*deck)].playing = v >= 0.5,
                    DeckParam::Sync => self.snap.decks[usize::from(*deck)].sync = v >= 0.5,
                    DeckParam::SyncMaster => {
                        for d in &mut self.snap.decks {
                            d.sync_master = false;
                        }
                        self.snap.decks[usize::from(*deck)].sync_master = v >= 0.5;
                    }
                    DeckParam::Seek => {
                        self.snap.decks[usize::from(*deck)].position_frames =
                            (v * len as f64) as i64
                    }
                    _ => {}
                }
            }
            ParamId::Stem { deck, stem, p } => {
                let s = &mut self.snap.stems[usize::from(*deck)][usize::from(*stem)];
                match p {
                    StemParam::Volume => s.gain = v as f32,
                    StemParam::Mute => s.muted = v >= 0.5,
                    StemParam::Filter => s.filter = v as f32,
                }
            }
            other => self.fx.push((other.to_string(), v)),
        }
    }

    fn state(&self) -> AutomixState {
        self.ctrl.state()
    }

    fn xfader(&self) -> f32 {
        self.snap.mixer.crossfader
    }

    /// Runs until the transition is some way in.
    fn run_into_transition(&mut self) {
        self.run_until("transitioning", 3000, |s| {
            s.state() == AutomixState::Transitioning
        });
        self.run(60);
        assert_eq!(self.state(), AutomixState::Transitioning);
        assert!(
            self.xfader() > 0.05 && self.xfader() < 0.9,
            "{}",
            self.xfader()
        );
    }
}

fn eq_low(ch: u8) -> ParamId {
    ParamId::Mixer(MixerParam::Channel {
        ch,
        p: ChannelParam::Eq(EqBand::Low),
    })
}

/// Planning uses the outgoing deck's sounded (effective) rate, not the tempo fader's rate.
#[test]
fn planning_uses_the_effective_rate_not_the_fader_rate() {
    let mut sim = Sim::with(
        AutomixConfig::default(),
        380.0,
        false,
        info(1, 132.0, "8A", false),
    );
    sim.snap.decks[0].rate = 1.0;
    sim.snap.decks[0].effective_rate = 1.1; // sounding 132 BPM; fader says 120 BPM
    sim.run_into_transition();
    assert!(
        sim.ctrl.snapshot().last_error.is_empty(),
        "{}",
        sim.ctrl.snapshot().last_error
    );
    assert_eq!(sim.state(), AutomixState::Transitioning);
}

/// A seek watchdog measures position against the sounded (effective) rate, not the fader.
#[test]
fn seek_detection_uses_the_effective_rate_not_the_fader_rate() {
    let cfg = AutomixConfig {
        seek_slack_beats: 0.0,
        ..AutomixConfig::default()
    };
    let mut sim = Sim::with(cfg, 380.0, false, info(1, BPM, "8A", false));
    sim.run_into_transition();
    assert!(sim.snap.decks[0].playing && sim.snap.decks[1].playing);
    // Sync correction makes both sound at twice the fader rate; their positions advance
    // accordingly and must not read as user seeks.
    sim.snap.decks[0].rate = 1.0;
    sim.snap.decks[0].effective_rate = 2.0;
    sim.snap.decks[1].rate = 1.0;
    sim.snap.decks[1].effective_rate = 2.0;
    sim.run(5);
    assert_eq!(sim.state(), AutomixState::Transitioning);
    assert!(
        sim.ctrl.snapshot().last_error.is_empty(),
        "{}",
        sim.ctrl.snapshot().last_error
    );
}

#[test]
fn happy_path_lands_the_crossfader_and_hands_over_the_decks() {
    let mut sim = Sim::new(380.0, false);
    sim.run_until("idle after the transition", 4000, |s| {
        s.states.contains(&AutomixState::Cleanup) && s.state() == AutomixState::Idle
    });
    assert_eq!(
        sim.states,
        vec![
            AutomixState::Idle,
            AutomixState::Loading,
            AutomixState::Armed,
            AutomixState::Transitioning,
            AutomixState::Cleanup,
            AutomixState::Idle
        ]
    );
    assert_eq!(sim.xfader(), 1.0, "the crossfader lands exactly");
    assert!(!sim.snap.decks[0].playing, "outgoing deck stopped");
    assert!(sim.snap.decks[1].playing, "incoming deck plays");
    assert!(sim.snap.decks[1].sync, "in sync with the leader");
    assert!(sim.snap.decks[1].sync_master && !sim.snap.decks[0].sync_master);
    assert!(!sim.snap.decks[0].sync);
    // The bass EQs are neutral again on both channels.
    assert_eq!(sim.snap.mixer.channels[0].eq[0], 0.0);
    assert_eq!(sim.snap.mixer.channels[1].eq[0], 0.0);
    // The incoming deck started on the bar, at the plan's start beat, on the outgoing grid.
    let play_at = sim.sent("deck.1.play");
    assert_eq!(play_at, vec![1.0]);
    assert_eq!(sim.host.starts, vec![(1, 7)]);
    assert!(sim.ctrl.snapshot().last_error.is_empty());
}

#[test]
fn the_incoming_deck_is_cued_at_its_mix_in_point_before_the_transition() {
    let mut next = info(1, BPM, "8A", false);
    next.mix_in = Some(32.0);
    let mut sim = Sim::with(AutomixConfig::default(), 380.0, false, next);
    sim.run_until("armed", 600, |s| s.state() == AutomixState::Armed);
    let seeks = sim.sent("deck.1.seek");
    assert_eq!(seeks.len(), 1);
    assert!((seeks[0] - 32.0 / LENGTH_BEATS).abs() < 1e-6, "{seeks:?}");
    assert!((sim.snap.decks[1].position_frames - beat(32.0)).abs() < 2000);
    // Nothing else is sent while armed, and the deck stays cued.
    let sent = sim.cmds().len();
    sim.run(50);
    assert_eq!(sim.cmds().len(), sent);
    assert_eq!(sim.state(), AutomixState::Armed);
}

#[test]
fn the_snapshot_reports_progress_and_the_next_track() {
    let mut sim = Sim::new(380.0, false);
    sim.run_until("loading", 600, |s| s.state() == AutomixState::Loading);
    let s = sim.ctrl.snapshot();
    assert_eq!(s.next_track_title, "Next One");
    assert!(s.enabled);
    assert_eq!(s.style, AutomixStyle::Crossfade);
    assert!(s.remaining_beats.unwrap() <= 96.0);
    sim.run_until("armed", 100, |s| s.state() == AutomixState::Armed);
    assert_eq!(sim.ctrl.snapshot().plan_style, Some(Style::Crossfade));
    sim.run_into_transition();
    let s = sim.ctrl.snapshot();
    assert!(s.progress > 0.0 && s.progress < 1.0);
    assert_eq!(s.state, AutomixState::Transitioning);
}

#[test]
fn nothing_is_sent_while_idle_or_far_from_the_end() {
    let mut sim = Sim::new(100.0, false);
    sim.run(300);
    assert_eq!(sim.state(), AutomixState::Idle);
    assert!(sim.cmds().is_empty());
    assert!(sim.host.starts.is_empty());
    // Disabled: even at the end of the track nothing happens.
    let mut sim = Sim::new(390.0, false);
    sim.control.set_enabled(false);
    sim.run(600);
    assert!(sim.cmds().is_empty() && sim.host.starts.is_empty());
    assert_eq!(sim.state(), AutomixState::Idle);
    assert!(!sim.ctrl.snapshot().enabled);
    // Two playing decks mean the user is mixing: automix stays out.
    let mut sim = Sim::new(390.0, false);
    sim.snap.decks[1].playing = true;
    sim.run(300);
    assert!(sim.cmds().is_empty() && sim.host.starts.is_empty());
}

#[test]
fn disabling_mid_transition_cancels_and_stays_quiet() {
    let mut sim = Sim::new(380.0, false);
    sim.run_into_transition();
    sim.control.set_enabled(false);
    sim.tick();
    assert_eq!(sim.state(), AutomixState::Idle);
    let at = sim.cmds().len();
    sim.run(100);
    assert_eq!(sim.cmds().len(), at, "no commands after the cancel");
    // The crossfader stays where it was.
    assert!(sim.xfader() > 0.05 && sim.xfader() < 0.9);
}

fn assert_cancelled(sim: &mut Sim, expect: &str) -> usize {
    sim.tick();
    assert_eq!(sim.state(), AutomixState::Idle, "{:?}", sim.ctrl.snapshot());
    let error = sim.ctrl.snapshot().last_error;
    assert!(
        error.contains(expect),
        "{error:?} should mention {expect:?}"
    );
    let at = sim.cmds().len();
    sim.run(120);
    assert_eq!(sim.cmds().len(), at, "nothing is sent after a cancel");
    assert_eq!(sim.state(), AutomixState::Idle, "the track is not retried");
    at
}

#[test]
fn a_manual_crossfader_move_cancels_without_snapping_back() {
    let mut sim = Sim::new(380.0, false);
    sim.run_into_transition();
    sim.snap.mixer.crossfader = 0.9;
    let before = sim.cmds().len();
    assert_cancelled(&mut sim, "mixer.crossfader");
    let after = sim.cmds()[before..].to_vec();
    assert!(
        after.iter().all(|c| !matches!(c, Command::Param { id, .. } if *id == ParamId::Mixer(MixerParam::Crossfader))),
        "{after:?}"
    );
    assert_eq!(sim.xfader(), 0.9, "the user's value stays");
    // The bass EQ kill is undone (the user did not touch it).
    assert_eq!(sim.snap.mixer.channels[1].eq[0], 0.0);
}

#[test]
fn every_manual_input_on_the_pair_cancels() {
    type Poke = fn(&mut Sim);
    let cases: Vec<(&str, Poke, &str)> = vec![
        (
            "fader out",
            |s| s.snap.mixer.channels[0].fader = 0.4,
            "mixer.ch0.fader",
        ),
        (
            "fader in",
            |s| s.snap.mixer.channels[1].fader = 0.4,
            "mixer.ch1.fader",
        ),
        ("pause out", |s| s.snap.decks[0].playing = false, "deck 0"),
        (
            "pause in",
            |s| s.snap.decks[1].playing = false,
            "deck.1.play",
        ),
        (
            "seek out forward",
            |s| s.snap.decks[0].position_frames += beat(20.0),
            "deck 0 seeked",
        ),
        (
            "seek out back",
            |s| s.snap.decks[0].position_frames -= beat(20.0),
            "deck 0 seeked",
        ),
        (
            "seek in",
            |s| s.snap.decks[1].position_frames += beat(30.0),
            "deck 1 seeked",
        ),
        (
            "load over out",
            |s| s.snap.decks[0].length_frames += 5000,
            "deck 0",
        ),
        (
            "load over in",
            |s| s.snap.decks[1].length_frames += 5000,
            "deck 1",
        ),
        ("unload in", |s| s.snap.decks[1].loaded = false, "deck 1"),
        (
            "eq in",
            |s| s.snap.mixer.channels[1].eq[0] = -20.0,
            "mixer.ch1.eq.low",
        ),
        ("sync off", |s| s.snap.decks[1].sync = false, "deck.1.sync"),
    ];
    for (name, poke, expect) in cases {
        let mut sim = Sim::new(380.0, false);
        sim.run_into_transition();
        poke(&mut sim);
        assert_cancelled(&mut sim, expect);
        eprintln!("ok: {name}");
    }
}

#[test]
fn input_reported_by_the_binding_layer_cancels() {
    let mut sim = Sim::new(380.0, false);
    sim.run_into_transition();
    sim.ctrl
        .notify_user_input(&ParamId::Mixer(MixerParam::Crossfader), 0.9);
    assert_cancelled(&mut sim, "mixer.crossfader");

    // Input on an uninvolved channel or on automix itself is ignored.
    let mut sim = Sim::new(380.0, false);
    sim.run_into_transition();
    sim.ctrl.notify_user_input(&fader(3), 0.2);
    sim.ctrl
        .notify_user_input(&ParamId::Automix(AutomixParam::Style), 2.0);
    sim.run(5);
    assert_eq!(sim.state(), AutomixState::Transitioning);

    // A deck button on the involved decks cancels, even before the transition begins.
    let mut sim = Sim::new(380.0, false);
    sim.run_until("armed", 600, |s| s.state() == AutomixState::Armed);
    sim.ctrl.notify_user_input(&play_id(1), 1.0);
    sim.tick();
    assert_eq!(sim.state(), AutomixState::Idle);
}

fn channel_id(ch: u8, p: ChannelParam) -> ParamId {
    ParamId::Mixer(MixerParam::Channel { ch, p })
}

/// A DJ listens to the next track in the headphones while it is armed and while it fades in.
#[test]
fn headphone_cue_never_disturbs_a_mix() {
    let mut sim = Sim::new(380.0, false);
    sim.run_until("armed", 600, |s| s.state() == AutomixState::Armed);
    for on in [true, false, true] {
        for ch in [0, 1] {
            sim.snap.mixer.channels[usize::from(ch)].pfl = on;
            let cue = channel_id(ch, ChannelParam::Pfl);
            sim.ctrl.notify_user_input(&cue, f64::from(u8::from(on)));
            sim.tick();
        }
    }
    assert_eq!(sim.state(), AutomixState::Armed);
    sim.run_into_transition();
    sim.snap.mixer.channels[1].pfl = false;
    sim.ctrl
        .notify_user_input(&channel_id(1, ChannelParam::Pfl), 0.0);
    sim.run_until("done", 3000, |s| s.states.contains(&AutomixState::Cleanup));
    assert!(sim.ctrl.snapshot().last_error.is_empty());
}

/// Controllers repeat a value and a resting fader flickers by one MIDI step. Both reach the engine
/// like any input, and neither is a move.
#[test]
fn a_resting_controls_jitter_is_not_a_move() {
    let step = 1.0 / 127.0;
    let resting = [
        (fader(0), 1.0 - step),
        (fader(1), 1.0 - step),
        (channel_id(0, ChannelParam::Trim), 1.0 + 4.0 * step),
        (channel_id(0, ChannelParam::Eq(EqBand::High)), 54.0 * step),
        (channel_id(1, ChannelParam::Filter), 2.0 * step),
    ];
    for state in [AutomixState::Armed, AutomixState::Transitioning] {
        let mut sim = Sim::new(380.0, false);
        sim.run_until("the state", 3000, |s| s.state() == state);
        for (id, value) in &resting {
            sim.apply(&Command::Param {
                id: id.clone(),
                value: *value,
            });
            sim.ctrl.notify_user_input(id, *value);
            sim.tick();
            assert_eq!(sim.state(), state, "{id} during {state:?}");
        }
    }
}

/// A slow hand moves a control by less than the tolerance at a time: it still counts.
#[test]
fn a_slow_move_adds_up_to_input() {
    for state in [AutomixState::Armed, AutomixState::Transitioning] {
        let mut sim = Sim::new(380.0, false);
        sim.run_until("the state", 3000, |s| s.state() == state);
        for step in 1..=6 {
            let value = 1.0 - 0.01 * f64::from(step);
            sim.snap.mixer.channels[0].fader = value as f32;
            sim.ctrl.notify_user_input(&fader(0), value);
            sim.tick();
        }
        assert_eq!(sim.state(), AutomixState::Idle, "{state:?}");
        let error = sim.ctrl.snapshot().last_error;
        assert!(error.contains("mixer.ch0.fader"), "{state:?}: {error:?}");
    }
}

#[test]
fn automix_cancel_stops_the_plan_and_skips_the_track() {
    let mut sim = Sim::new(380.0, false);
    sim.run_into_transition();
    assert!(sim
        .control
        .set_param(&ParamId::Automix(AutomixParam::Cancel), 1.0));
    assert_cancelled(&mut sim, "cancelled");
    assert_eq!(sim.host.starts.len(), 1);
}

fn skip_press() -> ParamId {
    ParamId::Automix(AutomixParam::Skip)
}

/// `automix.skip` during a transition lands it at the plan's end: the incoming deck is in, the
/// outgoing one is stopped, and the user's input is still respected (checked in the next test).
#[test]
fn automix_skip_lands_a_running_transition_at_its_end() {
    let mut sim = Sim::new(380.0, false);
    sim.run_into_transition();
    assert!(sim.control.set_param(&skip_press(), 1.0));
    sim.run_until("cleanup after the skip", 200, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    sim.run_until("idle after the skip", 200, |s| {
        s.state() == AutomixState::Idle
    });
    assert_eq!(sim.xfader(), 1.0, "the ramp lands on the incoming side");
    assert!(sim.snap.decks[1].playing && !sim.snap.decks[0].playing);
    assert_eq!(sim.ctrl.snapshot().last_error, "transition skipped");
    assert_eq!(sim.host.starts.len(), 1, "no second track is picked");
}

/// A skip while a pick is armed abandons it, and the queue's next track is mixed in instead. The
/// queue offers the skipped track again first; it is passed over.
#[test]
fn automix_skip_while_armed_abandons_the_pick_and_passes_over_it_again() {
    let mut sim = Sim::new(380.0, false);
    sim.host.tracks.insert(8, info(1, BPM, "8A", false));
    sim.host.queue.push(NextTrack {
        id: 7,
        title: "Next One".into(),
        bpm: None,
        key: String::new(),
    });
    sim.host.queue.push(NextTrack {
        id: 8,
        title: "Good One".into(),
        bpm: None,
        key: String::new(),
    });
    sim.run_until("armed", 3000, |s| s.state() == AutomixState::Armed);
    assert!(sim.control.set_param(&skip_press(), 1.0));
    sim.run_until("the next track is loading", 3000, |s| {
        s.host.starts.len() == 2
    });
    assert_eq!(sim.host.starts, vec![(1, 7), (1, 8)]);
    assert!(
        sim.sent("mixer.crossfader").is_empty(),
        "nothing moved for the skipped pick"
    );
    sim.run_until("cleanup of the next transition", 4000, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    assert_eq!(sim.xfader(), 1.0);
    assert!(sim.snap.decks[1].playing && !sim.snap.decks[0].playing);
}

/// A skip pressed while the pick is still loading waits for the load, then abandons the pick the
/// same way.
#[test]
fn automix_skip_while_loading_abandons_the_pick_once_it_is_loaded() {
    let mut sim = Sim::new(380.0, false);
    sim.host.tracks.insert(8, info(1, BPM, "8A", false));
    sim.host.queue.push(NextTrack {
        id: 8,
        title: "Good One".into(),
        bpm: None,
        key: String::new(),
    });
    sim.run_until("loading", 3000, |s| s.state() == AutomixState::Loading);
    assert!(sim.control.set_param(&skip_press(), 1.0));
    sim.run_until("the next track is loading", 3000, |s| {
        s.host.starts.len() == 2
    });
    assert_eq!(sim.host.starts, vec![(1, 7), (1, 8)]);
    sim.run_until("cleanup of the next transition", 4000, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    assert!(sim.snap.decks[1].playing && !sim.snap.decks[0].playing);
}

#[test]
fn automix_skip_with_nothing_to_skip_says_so() {
    let mut sim = Sim::new(10.0, false);
    assert!(sim.control.set_param(&skip_press(), 1.0));
    sim.tick();
    assert_eq!(sim.state(), AutomixState::Idle);
    assert_eq!(sim.ctrl.snapshot().last_error, "nothing to skip");
    assert!(sim.cmds().is_empty());
}

#[test]
fn repeated_dropouts_cancel_and_turn_automix_off() {
    let mut sim = Sim::new(380.0, false);
    sim.run_into_transition();
    // One dropout, however many blocks it spans, and a second one are ridden out.
    for _ in 0..2 {
        for _ in 0..5 {
            sim.host.underruns[0] += 1;
            sim.tick();
        }
        sim.run(60);
    }
    assert_eq!(sim.state(), AutomixState::Transitioning);
    assert!(sim.control.is_enabled());
    sim.host.underruns[1] += 1;
    assert_cancelled(&mut sim, "dropouts");
    assert!(!sim.control.is_enabled());
    assert!(!sim.ctrl.snapshot().enabled);
}

/// Loops `deck` over `beats` beats around where it is now.
fn loop_here(sim: &mut Sim, deck: usize, beats: f64) {
    let d = &mut sim.snap.decks[deck];
    let at = d.position_frames;
    d.looping = true;
    d.loop_start = at - beat(beats / 2.0);
    d.loop_end = d.loop_start + beat(beats);
}

#[test]
fn a_loop_on_either_deck_does_not_cancel_and_the_transition_ends_on_time() {
    let ticks_to_finish = |looped: Option<(usize, f64)>| {
        let mut sim = Sim::new(380.0, false);
        sim.run_into_transition();
        if let Some((deck, beats)) = looped {
            loop_here(&mut sim, deck, beats);
        }
        let start = sim.n;
        sim.run_until("done", 6000, |s| s.state() != AutomixState::Transitioning);
        assert_eq!(sim.ctrl.snapshot().last_error, "", "{looped:?}");
        assert!(
            !sim.snap.decks[0].playing,
            "{looped:?}: finished, not cancelled"
        );
        assert!(sim.snap.decks[1].playing);
        sim.n - start
    };
    let plain = ticks_to_finish(None);
    for looped in [(0, 4.0), (0, 0.25), (1, 4.0), (1, 1.0)] {
        let ticks = ticks_to_finish(Some(looped));
        assert!(ticks.abs_diff(plain) <= 3, "{looped:?}: {ticks} vs {plain}");
    }
}

#[test]
fn a_backward_seek_out_of_a_loop_still_cancels() {
    let mut sim = Sim::new(380.0, false);
    sim.run_into_transition();
    loop_here(&mut sim, 0, 4.0);
    sim.tick();
    sim.snap.decks[0].position_frames -= beat(16.0);
    assert_cancelled(&mut sim, "seeked");
}

#[test]
fn a_closed_sink_cancels() {
    let mut sim = Sim::new(380.0, false);
    sim.run_into_transition();
    sim.sink.closed.store(true, Ordering::Relaxed);
    sim.tick();
    assert_eq!(sim.state(), AutomixState::Idle);
    assert!(sim.ctrl.snapshot().last_error.contains("engine closed"));
}

#[test]
fn cancel_leave_mode_keeps_stem_moves_and_restore_off_keeps_eq() {
    let cfg = AutomixConfig {
        restore_on_cancel: false,
        stem_cancel: CancelMode::Leave,
        ..AutomixConfig::default()
    };
    let mut sim = Sim::with(cfg, 380.0, false, info(1, BPM, "8A", false));
    sim.run_into_transition();
    sim.snap.mixer.crossfader = 0.9;
    sim.tick();
    assert_eq!(
        sim.snap.mixer.channels[1].eq[0], -48.0,
        "left as the plan had it"
    );
}

#[test]
fn a_cancel_before_the_midpoint_restores_the_killed_bass() {
    let mut sim = Sim::new(380.0, false);
    sim.run_into_transition();
    assert_eq!(
        sim.snap.mixer.channels[1].eq[0], -48.0,
        "incoming bass is cut at first"
    );
    sim.control.set_enabled(false);
    sim.tick();
    assert_eq!(sim.snap.mixer.channels[1].eq[0], 0.0);
}

#[test]
fn a_failed_load_is_reported_and_retried_then_automix_gives_up() {
    let mut sim = Sim::new(380.0, false);
    sim.host.fail = Some("bad file".into());
    for id in 8..12 {
        sim.host.tracks.insert(id, info(1, BPM, "8A", false));
        sim.host.queue.push(NextTrack {
            id,
            title: format!("t{id}"),
            bpm: None,
            key: String::new(),
        });
    }
    sim.run_until("first failure", 600, |s| {
        s.ctrl.snapshot().last_error.contains("could not load")
    });
    assert!(sim.ctrl.snapshot().last_error.contains("bad file"));
    assert_eq!(sim.state(), AutomixState::Idle);
    sim.run(300);
    assert!(sim.host.starts.len() >= 3, "{:?}", sim.host.starts);
    assert!(!sim.control.is_enabled(), "off after repeated failures");
    assert!(sim.ctrl.snapshot().last_error.contains("off"));
    assert!(sim.cmds().is_empty(), "a failed load sends no commands");
}

#[test]
fn a_load_that_never_finishes_times_out() {
    let mut sim = Sim::new(380.0, false);
    sim.host.never_ready = true;
    sim.run_until("loading", 600, |s| s.state() == AutomixState::Loading);
    sim.run_until("timeout", 1200, |s| s.state() == AutomixState::Idle);
    assert!(sim.ctrl.snapshot().last_error.contains("timed out"));
}

#[test]
fn an_empty_queue_is_reported_once_and_not_retried() {
    let mut sim = Sim::new(380.0, false);
    sim.host.queue.clear();
    sim.run(200);
    assert_eq!(sim.state(), AutomixState::Idle);
    assert!(sim.ctrl.snapshot().last_error.contains("queue"));
    assert!(sim.host.starts.is_empty());
}

#[test]
fn an_unplannable_pair_is_dropped_and_not_retried() {
    // No grid on the incoming track: no style, not even a cut, can be planned.
    let mut next = info(1, BPM, "8A", false);
    next.grid = None;
    let mut sim = Sim::with(AutomixConfig::default(), 380.0, false, next);
    sim.run(600);
    assert_eq!(sim.state(), AutomixState::Idle);
    let error = sim.ctrl.snapshot().last_error;
    assert!(error.starts_with("no transition"), "{error}");
    assert_eq!(sim.host.starts.len(), 1, "the track had its turn");
    assert!(sim.sent("deck.1.play").is_empty());
}

fn ungridded(bpm: f64) -> DeckInfo {
    let mut next = info(1, bpm, "8A", false);
    next.grid = None;
    next
}

/// The planner refuses the first pick (no grid). Automix re-picks and loads the next track
/// instead of giving up on the pair.
#[test]
fn a_rejected_pair_is_retried_with_another_track() {
    let mut sim = Sim::with(AutomixConfig::default(), 380.0, false, ungridded(BPM));
    sim.host.tracks.insert(8, info(1, BPM, "8A", false));
    sim.host.queue.push(NextTrack {
        id: 8,
        title: "Good One".into(),
        bpm: None,
        key: String::new(),
    });
    sim.run_until("cleanup", 3000, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    assert_eq!(sim.host.starts, vec![(1, 7), (1, 8)]);
    assert_eq!(sim.xfader(), 1.0);
    assert!(sim.snap.decks[1].playing);
}

/// Three retries after the first refusal, then the pair is suppressed with the planner's error.
#[test]
fn a_pair_refused_four_times_is_suppressed_with_the_planner_error() {
    let mut sim = Sim::with(AutomixConfig::default(), 380.0, false, ungridded(BPM));
    for id in 8..12 {
        sim.host.tracks.insert(id, ungridded(BPM));
        sim.host.queue.push(NextTrack {
            id,
            title: format!("t{id}"),
            bpm: None,
            key: String::new(),
        });
    }
    sim.run(900);
    assert_eq!(sim.host.starts.len(), 4, "{:?}", sim.host.starts);
    assert_eq!(sim.state(), AutomixState::Idle);
    let error = sim.ctrl.snapshot().last_error;
    assert!(error.starts_with("no transition"), "{error}");
    // The last refused track stays on the incoming deck, but it is not a cue to mix into.
    assert_eq!(
        sim.ctrl.stale_deck.map(|(d, _, id)| (d, id)),
        Some((1, Some(10)))
    );
}

/// Echo-out switches its unit on and raises the send. Both go back to off and zero when the
/// transition finishes and when it is cancelled, so the unit is left the way automix found it.
#[test]
fn echo_out_puts_its_unit_back_off_on_finish_and_on_cancel() {
    let fx_id = |p| {
        ParamId::Fx {
            rack: FxRack::Channel(0),
            unit: Some(0),
            p,
        }
        .to_string()
    };
    let (enable, mix) = (fx_id(FxParam::Enable), fx_id(FxParam::Mix));
    let last = |sim: &Sim, id: &str| sim.fx.iter().rev().find(|(n, _)| n == id).map(|(_, v)| *v);

    let mut sim = Sim::new(380.0, false);
    sim.control.set_style(AutomixStyle::EchoOut);
    sim.run_until("cleanup", 3000, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    assert_eq!(last(&sim, &mix), Some(0.0));
    assert_eq!(last(&sim, &enable), Some(0.0));

    let mut sim = Sim::new(380.0, false);
    sim.control.set_style(AutomixStyle::EchoOut);
    sim.run_until("echo on", 3000, |s| last(s, &mix) == Some(0.5));
    assert_eq!(last(&sim, &enable), Some(1.0));
    sim.snap.mixer.crossfader = 0.9;
    assert_cancelled(&mut sim, "mixer.crossfader");
    assert_eq!(last(&sim, &mix), Some(0.0));
    assert_eq!(last(&sim, &enable), Some(0.0));
}

/// Channel 0's rack for the FX readback tests: the given `(effect, enabled, mix)` units.
fn rack_with(units: &[(&'static str, bool, f32)]) -> om_core::FxSnapshot {
    let channel = units
        .iter()
        .map(|&(effect, enabled, mix)| om_core::FxUnitSnapshot {
            effect,
            enabled,
            mix,
        })
        .collect();
    om_core::FxSnapshot {
        channels: vec![channel, Vec::new()],
    }
}

fn unit_ids(unit: u16) -> (String, String) {
    let id = |p| {
        ParamId::Fx {
            rack: FxRack::Channel(0),
            unit: Some(unit),
            p,
        }
        .to_string()
    };
    (id(FxParam::Enable), id(FxParam::Mix))
}

fn last_sent(sim: &Sim, id: &str) -> Option<f64> {
    sim.fx.iter().rev().find(|(n, _)| n == id).map(|(_, v)| *v)
}

/// The configured unit (0) is in use by the user, so echo-out takes the next free echo unit and
/// puts that unit back to the switch and send it had, on finish and on cancel.
#[test]
fn echo_out_picks_a_free_unit_and_restores_its_previous_state() {
    let rack = rack_with(&[("echo", true, 0.8), ("echo", false, 0.3)]);
    let (busy_enable, busy_mix) = unit_ids(0);
    let (enable, mix) = unit_ids(1);

    // Finish.
    let mut sim = Sim::new(380.0, false);
    sim.snap.fx = rack.clone();
    sim.control.set_style(AutomixStyle::EchoOut);
    sim.run_until("cleanup", 3000, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    assert_eq!(last_sent(&sim, &enable), Some(0.0));
    assert!((last_sent(&sim, &mix).unwrap() - 0.3).abs() < 1e-6);
    assert_eq!(
        last_sent(&sim, &busy_enable),
        None,
        "the busy unit is untouched"
    );
    assert_eq!(last_sent(&sim, &busy_mix), None);
    assert!(
        sim.fx.iter().any(|(n, v)| *n == enable && *v == 1.0),
        "echo was on"
    );

    // Cancel.
    let mut sim = Sim::new(380.0, false);
    sim.snap.fx = rack;
    sim.control.set_style(AutomixStyle::EchoOut);
    sim.run_until("echo on", 3000, |s| last_sent(s, &mix) == Some(0.5));
    assert_eq!(last_sent(&sim, &enable), Some(1.0));
    sim.snap.mixer.crossfader = 0.9;
    assert_cancelled(&mut sim, "mixer.crossfader");
    assert_eq!(last_sent(&sim, &enable), Some(0.0));
    assert!((last_sent(&sim, &mix).unwrap() - 0.3).abs() < 1e-6);
    assert_eq!(last_sent(&sim, &busy_enable), None);
}

/// Every echo unit is on: the transition falls back to a crossfade and no FX id is sent.
#[test]
fn echo_out_with_no_free_unit_falls_back_to_a_crossfade() {
    let mut sim = Sim::new(380.0, false);
    sim.snap.fx = rack_with(&[("echo", true, 0.8)]);
    sim.control.set_style(AutomixStyle::EchoOut);
    sim.run_until("cleanup", 3000, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    assert!(sim.fx.is_empty(), "{:?}", sim.fx);
    assert_eq!(sim.xfader(), 1.0);
}

/// A centred crossfader and a channel that has to be reassigned: the outgoing channel is moved to
/// its full level first, so the ramp starts there instead of dipping through the centre.
#[test]
fn a_centred_crossfader_is_moved_to_the_outgoing_side_when_a_channel_is_reassigned() {
    let mut sim = Sim::new(380.0, false);
    sim.snap.mixer.crossfader = 0.5;
    sim.run_until("transitioning", 3000, |s| {
        s.state() == AutomixState::Transitioning
    });
    sim.run_until("idle after the transition", 4000, |s| {
        s.states.contains(&AutomixState::Cleanup) && s.state() == AutomixState::Idle
    });
    let xfader = sim.sent("mixer.crossfader");
    // The first value sent is the outgoing side's edge (one tick into the ramp), not the centre.
    assert!(xfader.first().is_some_and(|v| *v < 0.01), "{xfader:?}");
    assert_eq!(sim.sent("mixer.ch0.xfader"), vec![1.0]);
    assert_eq!(sim.xfader(), 1.0);
    assert!(sim.snap.decks[1].playing);
}

/// The mixer as it starts: A left, B right, the crossfader centred. The fader goes to the outgoing
/// side before the mix, so the new deck fades in from nothing and no level steps.
#[test]
fn from_a_centred_crossfader_the_new_deck_fades_in_from_silence() {
    let mut sim = Sim::new(380.0, false);
    set_assign(&mut sim, 0, XfaderAssign::Left);
    set_assign(&mut sim, 1, XfaderAssign::Right);
    sim.snap.mixer.crossfader = 0.5;
    sim.run_until("armed", 600, |s| s.state() == AutomixState::Armed);
    assert_eq!(sim.xfader(), 0.5, "not before it is time");
    let mut last = level(&sim, 0);
    while !sim.snap.decks[1].playing {
        sim.tick();
        assert!(
            (level(&sim, 0) - last).abs() < 0.03,
            "a step to {}",
            level(&sim, 0)
        );
        last = level(&sim, 0);
    }
    assert!(level(&sim, 1) < 0.05, "{}", level(&sim, 1));
    sim.run_until("idle after the transition", 4000, |s| {
        s.states.contains(&AutomixState::Cleanup) && s.state() == AutomixState::Idle
    });
    assert_eq!(level(&sim, 1), 1.0);
    assert!(sim.ctrl.snapshot().last_error.is_empty());
}

/// The tempo gate goes to the queue for explicit beat-matched styles only.
#[test]
fn explicit_styles_ask_the_queue_for_a_tempo_window() {
    let mut sim = Sim::new(380.0, false);
    sim.control.set_style(AutomixStyle::Crossfade);
    sim.run_until("cleanup", 3000, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    assert_eq!(sim.host.gates.first(), Some(&Some(0.06)));

    let mut auto = Sim::new(380.0, false);
    auto.control.set_style(AutomixStyle::Auto);
    auto.run_until("cleanup", 3000, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    assert_eq!(auto.host.gates.first(), Some(&None));
}

/// The user loads a different track of the same length on the stopped deck. The track id says it
/// is theirs, so automix does not load over it, even though the length matches.
#[test]
fn a_same_length_track_the_user_loads_over_the_stopped_deck_is_not_loaded_over() {
    let mut sim = Sim::new(380.0, false);
    sim.run_until("cleanup", 3000, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    sim.run_until("idle", 10, |s| s.state() == AutomixState::Idle);
    // Nobody loads within the instant a stopping deck takes to settle.
    sim.run(10);
    sim.host.queue.push(NextTrack {
        id: 8,
        title: "Third".into(),
        bpm: None,
        key: String::new(),
    });
    sim.host.tracks.insert(8, info(0, BPM, "8A", false));
    let mut theirs = info(0, BPM, "8A", false);
    theirs.loaded_track_id = Some(99);
    sim.host.infos.insert(0, theirs);
    sim.snap.decks[0].loaded = true;
    sim.snap.decks[0].position_frames = 0;
    sim.snap.decks[1].position_frames = beat(390.0);
    sim.run(100);
    assert!(
        sim.host.starts.iter().all(|(deck, _)| *deck != 0),
        "{:?}",
        sim.host.starts
    );
}

/// A playing deck whose track has no analysis yet says so once, and the lookup is not repeated on
/// every tick (the host reads the database).
#[test]
fn a_playing_deck_without_analysis_says_so_once_and_is_not_looked_up_every_tick() {
    let mut sim = Sim::new(100.0, false);
    sim.host.infos.remove(&0);
    sim.run(60);
    assert_eq!(
        sim.ctrl.snapshot().last_error,
        "no analysis for the playing track yet"
    );
    assert!(
        sim.host.info_calls <= 3,
        "{} lookups in 2 s",
        sim.host.info_calls
    );
}

/// The user takes over a cued deck during the run (presses play on it). Once the run has stepped
/// aside, automix does not re-arm the same pair at once.
#[test]
fn a_pair_the_user_takes_over_is_held_back_before_it_is_armed_again() {
    let mut sim = Sim::new(380.0, false);
    sim.run_until("armed", 600, |s| s.state() == AutomixState::Armed);
    sim.snap.decks[1].playing = true;
    sim.run_until("stepped aside", 10, |s| s.state() == AutomixState::Idle);
    sim.snap.decks[1].playing = false;
    sim.run(90);
    assert_eq!(sim.state(), AutomixState::Idle, "held back for a while");
}

/// An explicit beat-matched style refuses a tempo gap it cannot take. The planner's rejection must
/// not leave dead air: a cut goes instead.
#[test]
fn a_rejected_style_falls_back_to_a_cut() {
    let mut sim = Sim::with(
        AutomixConfig::default(),
        380.0,
        false,
        info(1, 140.0, "8A", false),
    );
    sim.run_until("cleanup", 3000, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    assert_eq!(sim.ctrl.snapshot().last_error, "");
    assert_eq!(sim.xfader(), 1.0);
    assert!(sim.snap.decks[1].playing);
}

#[test]
fn auto_style_cuts_when_the_tempo_gap_is_too_wide() {
    let mut sim = Sim::with(
        AutomixConfig::default(),
        380.0,
        false,
        info(1, 140.0, "8A", false),
    );
    sim.control.set_style(AutomixStyle::Auto);
    sim.run_until("done", 3000, |s| s.states.contains(&AutomixState::Cleanup));
    assert_eq!(sim.xfader(), 1.0);
    assert!(sim.snap.decks[1].playing);
}

#[test]
fn stems_on_both_decks_swap_the_bass_with_stems() {
    let mut sim = Sim::with(
        AutomixConfig::default(),
        380.0,
        true,
        info(1, BPM, "9A", true),
    );
    sim.control.set_style(AutomixStyle::Auto);
    sim.run_until("transition", 3000, |s| {
        s.state() == AutomixState::Transitioning
    });
    assert_eq!(sim.ctrl.snapshot().plan_style, Some(Style::BassSwap));
    sim.run_until("cleanup", 3000, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    assert_eq!(sim.snap.stems[1][1].gain, 1.0, "incoming bass fully in");
    assert!(!sim.sent("stem.1.1.volume").is_empty());
    assert_eq!(
        sim.sent("stem.0.1.volume").last(),
        Some(&1.0),
        "outgoing bass put back after the stop"
    );
    assert!(
        sim.sent("stem.0.1.volume").contains(&0.0),
        "and swapped out before"
    );
    // No EQ moves with stems.
    assert!(sim.sent(&eq_low(0).to_string()).is_empty());
    assert_eq!(sim.xfader(), 1.0);
}

#[test]
fn the_stem_swap_brings_the_incoming_bass_to_the_level_the_dj_had() {
    let mut sim = Sim::with(
        AutomixConfig::default(),
        380.0,
        true,
        info(1, BPM, "9A", true),
    );
    sim.control.set_style(AutomixStyle::Auto);
    // Held back from "ready" until the level is set, so the plan reads it.
    sim.host.never_ready = true;
    sim.run_until("loaded", 3000, |s| s.snap.stems[1][1].available);
    sim.snap.stems[1][1].gain = 0.4;
    sim.host.ready.push(1);
    sim.run_until("cleanup", 6000, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    let sent = sim.sent("stem.1.1.volume");
    assert!(sent.contains(&0.0), "silent before the swap: {sent:?}");
    // The engine's gain is `f32`.
    assert!((sent.last().unwrap() - 0.4).abs() < 1e-6, "{sent:?}");
}

#[test]
fn without_stems_the_swap_falls_back_to_the_eqs() {
    let mut sim = Sim::new(380.0, false);
    sim.control.set_style(AutomixStyle::BassSwap);
    sim.run_until("cleanup", 3000, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    assert!(sim.sent("stem.0.1.volume").is_empty() && sim.sent("stem.1.1.volume").is_empty());
    assert!(sim.sent(&eq_low(1).to_string()).contains(&-48.0));
}

#[test]
fn a_stalled_control_clock_still_converges() {
    // The UI froze: ticks arrive 1.5 s apart (3 beats), so ramps are crossed in big jumps.
    let mut sim = Sim::new(380.0, false);
    sim.dt = 1.5;
    sim.run_until("idle after the transition", 400, |s| {
        s.states.contains(&AutomixState::Cleanup) && s.state() == AutomixState::Idle
    });
    assert_eq!(sim.xfader(), 1.0);
    assert!(!sim.snap.decks[0].playing && sim.snap.decks[1].playing);
    assert_eq!(sim.snap.mixer.channels[0].eq[0], 0.0);
    assert_eq!(sim.snap.mixer.channels[1].eq[0], 0.0);
}

#[test]
fn the_load_may_finish_after_the_planned_start() {
    // Only 20 beats left when the controller first sees the deck, and the load takes a while.
    let mut sim = Sim::new(462.0, false);
    sim.host.tracks.get_mut(&7).unwrap().length_beats = LENGTH_BEATS;
    sim.run_until("transition or error", 2000, |s| {
        s.state() == AutomixState::Transitioning
            || s.state() == AutomixState::Idle && !s.cmds().is_empty()
    });
    // Either it found room for a short mix, or it said why not; it never overran the track.
    if sim.state() == AutomixState::Transitioning {
        assert!(sim.ctrl.plan().unwrap().end_beat() <= LENGTH_BEATS);
    }
}

/// The DJ mixes from deck 0 to deck 1 with automix off, then stops deck 0 `stop` beats in.
fn mixed_by_hand(stop: f64) -> Sim {
    let mut sim = Sim::new(stop - 4.0, false);
    sim.control.set_enabled(false);
    sim.run(10);
    sim.snap.decks[1].loaded = true;
    sim.snap.decks[1].length_frames = beat(LENGTH_BEATS);
    sim.snap.decks[1].playing = true;
    sim.host.infos.insert(1, info(1, BPM, "8A", false));
    sim.run(50);
    sim.snap.decks[0].playing = false;
    sim.run(30);
    sim.host.tracks.insert(7, info(0, BPM, "8A", false));
    sim
}

/// Switches automix on with deck 1 due for its mix.
fn switch_on_near_the_end(sim: &mut Sim) {
    sim.control.set_enabled(true);
    sim.snap.decks[1].position_frames = beat(390.0);
}

#[test]
fn a_deck_mixed_out_of_by_hand_gets_the_next_track_from_the_queue() {
    // Stopped in the middle, with plenty of track left.
    let mut sim = mixed_by_hand(200.0);
    switch_on_near_the_end(&mut sim);
    sim.run_until("a load", 60, |s| !s.host.starts.is_empty());
    assert_eq!(sim.host.starts, vec![(0, 7)]);
}

/// CUE stops the old deck and sends it back to its cue point: that is no new cue.
#[test]
fn a_deck_stopped_with_cue_after_a_mix_by_hand_is_not_mixed_into_again() {
    let mut sim = mixed_by_hand(200.0);
    sim.snap.decks[0].playing = true;
    sim.run(10);
    sim.snap.decks[0].playing = false;
    sim.snap.decks[0].position_frames = beat(16.0);
    sim.run(30);
    switch_on_near_the_end(&mut sim);
    sim.run_until("a load", 60, |s| !s.host.starts.is_empty());
    assert_eq!(sim.host.starts, vec![(0, 7)]);
}

#[test]
fn a_played_track_the_user_cues_again_is_mixed_into() {
    let mut sim = mixed_by_hand(200.0);
    sim.snap.decks[0].position_frames = beat(32.0);
    sim.run(10);
    switch_on_near_the_end(&mut sim);
    sim.run_until("armed", 60, |s| s.state() == AutomixState::Armed);
    assert!(sim.host.starts.is_empty(), "no load over the user's track");
    assert_eq!(sim.ctrl.plan().unwrap().in_cue_beat, 32.0);
}

/// Listening to the next track while another plays, then leaving it at a point, is a cue.
#[test]
fn a_track_previewed_while_another_plays_is_mixed_into() {
    let mut sim = Sim::new(200.0, false);
    sim.control.set_enabled(false);
    sim.run(10);
    sim.snap.decks[1].loaded = true;
    sim.snap.decks[1].length_frames = beat(LENGTH_BEATS);
    sim.snap.decks[1].position_frames = beat(60.0);
    sim.snap.decks[1].playing = true;
    sim.host.infos.insert(1, info(1, BPM, "8A", false));
    sim.run(60);
    sim.snap.decks[1].playing = false;
    sim.run(10);
    sim.control.set_enabled(true);
    sim.snap.decks[0].position_frames = beat(390.0);
    sim.run_until("armed", 60, |s| s.state() == AutomixState::Armed);
    assert!(sim.host.starts.is_empty(), "no load over the user's track");
}

/// Automix never saw this deck play: only the little that is left tells.
#[test]
fn a_deck_left_near_the_end_of_its_track_gets_the_next_one() {
    let left_at = |at: f64| {
        let mut sim = Sim::new(380.0, false);
        sim.snap.decks[1].loaded = true;
        sim.snap.decks[1].length_frames = beat(LENGTH_BEATS);
        sim.snap.decks[1].position_frames = beat(at);
        sim.host.infos.insert(1, info(1, BPM, "8A", false));
        sim.run_until("a run", 600, |s| s.state() != AutomixState::Idle);
        sim.run(2);
        sim.host.starts.len()
    };
    assert_eq!(left_at(LENGTH_BEATS - 20.0), 1, "20 beats left");
    assert_eq!(left_at(LENGTH_BEATS - 0.5), 1, "played out");
    assert_eq!(left_at(LENGTH_BEATS - 100.0), 0, "a late cue is a cue");
}

#[test]
fn a_track_cued_by_hand_on_the_free_deck_is_used_as_it_is() {
    let mut sim = Sim::new(380.0, false);
    sim.snap.decks[1].loaded = true;
    sim.snap.decks[1].length_frames = beat(LENGTH_BEATS);
    sim.snap.decks[1].position_frames = beat(64.0);
    sim.host.infos.insert(1, info(1, BPM, "8A", false));
    sim.run_until("armed", 600, |s| s.state() == AutomixState::Armed);
    assert!(sim.host.starts.is_empty(), "no load over the user's track");
    assert!(
        sim.sent("deck.1.seek").is_empty(),
        "their cue point is kept"
    );
    assert_eq!(sim.ctrl.plan().unwrap().in_cue_beat, 64.0);
    sim.run_until("done", 3000, |s| s.states.contains(&AutomixState::Cleanup));
    assert_eq!(sim.xfader(), 1.0);
}

#[test]
fn the_user_playing_the_cued_deck_disarms() {
    let mut sim = Sim::new(380.0, false);
    sim.run_until("armed", 600, |s| s.state() == AutomixState::Armed);
    sim.snap.decks[1].playing = true;
    sim.tick();
    assert_eq!(sim.state(), AutomixState::Idle);
    sim.run(100);
    assert!(sim.sent("mixer.crossfader").is_empty());
}

#[test]
fn seeking_the_cued_deck_disarms() {
    let mut sim = Sim::new(380.0, false);
    sim.run_until("armed", 600, |s| s.state() == AutomixState::Armed);
    sim.run(10);
    sim.snap.decks[1].position_frames += beat(40.0);
    sim.tick();
    assert_eq!(sim.state(), AutomixState::Idle);
}

#[test]
fn start_begins_the_transition_early_at_the_next_bar() {
    let mut sim = Sim::new(100.0, false);
    sim.run(30);
    assert!(sim.cmds().is_empty());
    sim.control
        .set_param(&ParamId::Automix(AutomixParam::Start), 1.0);
    sim.run_until("transition", 400, |s| {
        s.state() == AutomixState::Transitioning
    });
    let start = sim.ctrl.plan().unwrap().start_beat;
    assert!((100.0..120.0).contains(&start), "{start}");
    sim.run_until("done", 3000, |s| s.states.contains(&AutomixState::Cleanup));
    assert_eq!(sim.xfader(), 1.0);
}

fn press_start(sim: &Sim) {
    sim.control
        .set_param(&ParamId::Automix(AutomixParam::Start), 1.0);
}

/// Runs a mix and cancels it, then stops the incoming deck: the first track plays on alone, and
/// automix leaves it alone.
fn cancelled_mix() -> Sim {
    let mut sim = Sim::new(380.0, false);
    sim.run_into_transition();
    sim.control
        .set_param(&ParamId::Automix(AutomixParam::Cancel), 1.0);
    assert_cancelled(&mut sim, "cancelled");
    sim.snap.decks[1].playing = false;
    sim.snap.decks[1].position_frames = 0;
    sim.snap.decks[0].position_frames = beat(384.0);
    sim.run(30);
    assert_eq!(sim.state(), AutomixState::Idle);
    sim
}

#[test]
fn start_mixes_out_of_a_track_whose_transition_was_cancelled() {
    let mut sim = cancelled_mix();
    press_start(&sim);
    sim.run_until("a second transition", 300, |s| {
        s.state() == AutomixState::Transitioning
    });
}

#[test]
fn switching_automix_off_and_on_gives_the_playing_track_another_turn() {
    let mut sim = cancelled_mix();
    // Both presses land between two ticks.
    for on in [0.0, 1.0] {
        sim.control
            .set_param(&ParamId::Automix(AutomixParam::Enable), on);
    }
    sim.run_until("a second transition", 300, |s| {
        s.state() == AutomixState::Transitioning
    });
}

#[test]
fn choosing_a_track_after_the_queue_ran_dry_gets_it_mixed_in() {
    let mut sim = Sim::new(380.0, false);
    let queued = std::mem::take(&mut sim.host.queue);
    sim.run_until("giving up", 300, |s| {
        !s.ctrl.snapshot().last_error.is_empty()
    });
    assert!(sim
        .ctrl
        .snapshot()
        .last_error
        .contains("no track in the queue"));
    sim.host.queue = queued;
    sim.run(30);
    assert!(sim.host.starts.is_empty(), "not tried again by itself");
    sim.ctrl.prefer(7);
    sim.run_until("the chosen track loads", 10, |s| s.host.starts == [(1, 7)]);
}

/// Pausing the incoming deck by hand holds automix back for some seconds; Start does not wait.
#[test]
fn start_does_not_wait_out_the_hold_after_a_takeover() {
    let mut sim = Sim::new(380.0, false);
    sim.run_until("armed", 600, |s| s.state() == AutomixState::Armed);
    sim.run(10);
    sim.snap.decks[1].position_frames += beat(40.0);
    sim.run(10);
    assert_eq!(sim.state(), AutomixState::Idle);
    press_start(&sim);
    sim.run(2);
    assert_eq!(sim.state(), AutomixState::Armed);
}

#[test]
fn start_with_both_decks_playing_says_why_nothing_happens() {
    let mut sim = Sim::new(380.0, false);
    sim.snap.decks[1].loaded = true;
    sim.snap.decks[1].playing = true;
    sim.run(5);
    assert!(sim.ctrl.snapshot().last_error.is_empty());
    press_start(&sim);
    sim.run(5);
    let error = sim.ctrl.snapshot().last_error;
    assert!(error.contains("two decks are playing"), "{error:?}");
}

fn wait_message(sim: &Sim) -> String {
    let gates = sim.ctrl.snapshot().gates;
    let waits = gates.iter().find(|g| g.level == AutomixGateLevel::Waiting);
    waits.map(|g| g.message.clone()).unwrap_or_default()
}

/// The next deck's fader is down: nothing is touched and the wait is named. Raising it, step by
/// step as a hand does, lets the mix go on.
#[test]
fn a_mix_waits_for_the_next_decks_channel_fader() {
    let mut sim = Sim::new(380.0, false);
    sim.snap.mixer.channels[1].fader = 0.0;
    sim.run_until("a wait", 600, |s| !wait_message(s).is_empty());
    sim.run(30);
    let message = wait_message(&sim);
    assert!(
        message.contains("deck B's channel fader is down"),
        "{message}"
    );
    assert!(
        sim.ctrl.snapshot().last_error.is_empty(),
        "nothing hides it"
    );
    assert!(sim.cmds().is_empty() && sim.host.starts.is_empty());
    for step in 1..=20 {
        sim.snap.mixer.channels[1].fader = step as f32 / 20.0;
        sim.ctrl
            .notify_user_input(&fader(1), f64::from(step) / 20.0);
        sim.tick();
    }
    sim.run_until("done", 3000, |s| s.states.contains(&AutomixState::Cleanup));
    assert_eq!(level(&sim, 1), 1.0);
}

/// Pulled down once the next track is ready: the playing deck plays on, untouched.
#[test]
fn pulling_the_next_decks_fader_down_while_armed_holds_the_mix() {
    let mut sim = Sim::new(380.0, false);
    sim.run_until("armed", 600, |s| s.state() == AutomixState::Armed);
    let sent = sim.cmds().len();
    sim.snap.mixer.channels[1].fader = 0.0;
    sim.ctrl.notify_user_input(&fader(1), 0.0);
    sim.run(200);
    assert_eq!(sim.cmds().len(), sent, "nothing was touched");
    assert!(sim.snap.decks[0].playing && !sim.snap.decks[1].playing);
    assert!(wait_message(&sim).contains("deck B"));
    sim.snap.mixer.channels[1].fader = 1.0;
    sim.run_until("a transition", 900, |s| {
        s.state() == AutomixState::Transitioning
    });
    assert_eq!(sim.host.starts.len(), 1, "the loaded track is used");
}

/// Start with the fader down is refused aloud, and does not fire when the fader comes up later.
#[test]
fn start_with_the_next_fader_down_is_refused() {
    let mut sim = Sim::new(100.0, false);
    sim.snap.mixer.channels[1].fader = 0.0;
    press_start(&sim);
    sim.run(30);
    let error = sim.ctrl.snapshot().last_error;
    assert!(
        error.contains("deck B's channel fader is down"),
        "{error:?}"
    );
    sim.snap.mixer.channels[1].fader = 1.0;
    sim.run(60);
    assert_eq!(sim.state(), AutomixState::Idle);
    press_start(&sim);
    sim.run_until("a transition", 900, |s| {
        s.state() == AutomixState::Transitioning
    });
    assert!(sim.ctrl.snapshot().last_error.is_empty());
}

#[test]
fn after_a_transition_the_stopped_deck_gets_the_next_track() {
    let mut sim = Sim::new(380.0, false);
    sim.run_until("cleanup", 3000, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    sim.run(5);
    sim.host.tracks.insert(8, info(0, BPM, "8A", false));
    sim.host.queue.push(NextTrack {
        id: 8,
        title: "Third".into(),
        bpm: None,
        key: String::new(),
    });
    // The new leader (deck 1) nears its own end.
    sim.snap.decks[1].position_frames = beat(390.0);
    sim.run_until("load on deck 0", 600, |s| s.host.starts.len() == 2);
    assert_eq!(sim.host.starts[1], (0, 8));
}

#[test]
fn control_target_maps_the_automix_ids() {
    let c = AutomixControl::new();
    assert!(!c.is_enabled());
    assert!(c.set_param(&ParamId::Automix(AutomixParam::Enable), 1.0));
    assert!(c.is_enabled());
    assert!(c.set_param(&ParamId::Automix(AutomixParam::Enable), 0.0));
    assert!(!c.is_enabled());
    for style in AutomixStyle::ALL {
        c.set_param(
            &ParamId::Automix(AutomixParam::Style),
            f64::from(style.as_u8()),
        );
        assert_eq!(c.style(), style);
    }
    c.set_param(&ParamId::Automix(AutomixParam::Style), 99.0);
    assert_eq!(c.style(), AutomixStyle::Auto);
    assert!(c.set_param(&ParamId::Automix(AutomixParam::Start), 0.0));
    assert!(!c.take_start(), "release is not a press");
    c.set_param(&ParamId::Automix(AutomixParam::Start), 1.0);
    assert!(c.take_start() && !c.take_start());
    c.set_param(&ParamId::Automix(AutomixParam::Cancel), 1.0);
    assert!(c.take_cancel() && !c.take_cancel());
    c.set_param(&ParamId::Automix(AutomixParam::Skip), 0.0);
    assert!(!c.take_skip(), "release is not a press");
    c.set_param(&ParamId::Automix(AutomixParam::Skip), 1.0);
    assert!(c.take_skip() && !c.take_skip());
    assert!(!c.set_param(&"deck.0.play".parse().unwrap(), 1.0));
}

/// A track loaded before its analysis finishes has no grid yet. The controller must not keep that
/// grid-less copy: once the grid lands, the next ticks arm the transition.
#[test]
fn a_grid_that_lands_after_the_load_is_read_on_a_later_tick() {
    let mut sim = Sim::new(380.0, false);
    let mut analysing = sim.host.infos[&0].clone();
    analysing.grid = None;
    sim.host.infos.insert(0, analysing);
    sim.run(20);
    assert_eq!(sim.state(), AutomixState::Idle, "no grid, no transition");
    sim.host.infos.insert(0, info(0, BPM, "8A", false));
    sim.run_until("armed", 600, |s| s.state() == AutomixState::Armed);
}

/// The transition runs to the end of the outgoing track. The engine stops that deck at its last
/// frame, which the controller must read as the end, not as the user pausing the deck.
#[test]
fn natural_end_of_the_outgoing_track_completes_the_transition() {
    let cfg = AutomixConfig {
        length_beats: Some(32.0),
        ..AutomixConfig::default()
    };
    let mut sim = Sim::with(cfg, 380.0, false, info(1, BPM, "8A", false));
    sim.host.infos.get_mut(&0).unwrap().length_beats = 432.0;
    sim.snap.decks[0].length_frames = beat(432.0);
    sim.run_until("transitioning", 3000, |s| {
        s.state() == AutomixState::Transitioning
    });
    assert_eq!(sim.ctrl.plan().unwrap().end_beat(), 432.0);
    sim.run_until("the track is at its last beat", 3000, |s| {
        s.snap.decks[0].position_frames >= beat(431.5)
    });
    // The engine reaches the end of the track: the deck stops on its last frame.
    sim.snap.decks[0].playing = false;
    sim.snap.decks[0].position_frames = beat(432.0);
    sim.run_until("cleanup", 10, |s| s.states.contains(&AutomixState::Cleanup));
    assert!(
        sim.ctrl.snapshot().last_error.is_empty(),
        "{:?}",
        sim.ctrl.snapshot().last_error
    );
    sim.run_until("idle", 10, |s| s.state() == AutomixState::Idle);
    assert_eq!(
        sim.xfader(),
        1.0,
        "the crossfader lands on the incoming deck"
    );
    assert!(sim.snap.decks[1].playing && sim.snap.decks[1].sync_master);
    assert!(!sim.snap.decks[0].playing);
}

/// `automix.start` pressed when nothing plays must not wait for the next deck to start playing and
/// then fire a transition the user did not ask for.
#[test]
fn start_pressed_with_nothing_playing_does_not_fire_later() {
    let mut sim = Sim::new(100.0, false);
    sim.snap.decks[0].playing = false;
    sim.control
        .set_param(&ParamId::Automix(AutomixParam::Start), 1.0);
    sim.run(5);
    assert!(sim.host.starts.is_empty());
    // Much later the user starts a track from its beginning.
    sim.snap.decks[0].playing = true;
    sim.snap.decks[0].position_frames = beat(10.0);
    sim.run(200);
    assert!(sim.host.starts.is_empty(), "{:?}", sim.host.starts);
    assert_eq!(sim.state(), AutomixState::Idle);
}

/// A press during a transition is for that transition only: it must not start the track after it.
#[test]
fn start_pressed_during_a_transition_does_not_chain_into_the_next_one() {
    let mut sim = Sim::new(380.0, false);
    sim.host.queue.push(NextTrack {
        id: 8,
        title: "Third".into(),
        bpm: None,
        key: String::new(),
    });
    sim.host.tracks.insert(8, info(0, BPM, "8A", false));
    sim.run_into_transition();
    sim.control
        .set_param(&ParamId::Automix(AutomixParam::Start), 1.0);
    sim.run_until("cleanup", 3000, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    sim.run_until("idle", 10, |s| s.state() == AutomixState::Idle);
    sim.run(200);
    assert_eq!(sim.host.starts.len(), 1, "{:?}", sim.host.starts);
}

/// After automix stops a deck, the user loads a different track on it. That track is theirs: it
/// must not be loaded over, and it is mixed into as it is.
#[test]
fn a_track_the_user_loads_over_the_stopped_deck_is_not_loaded_over() {
    let mut sim = Sim::new(380.0, false);
    sim.run_until("cleanup", 3000, |s| {
        s.states.contains(&AutomixState::Cleanup)
    });
    sim.run_until("idle", 10, |s| s.state() == AutomixState::Idle);
    sim.host.queue.push(NextTrack {
        id: 8,
        title: "Third".into(),
        bpm: None,
        key: String::new(),
    });
    sim.host.tracks.insert(8, info(0, BPM, "8A", false));
    // The user loads a shorter track on the stopped deck 0 and starts the deck 1 leader near its end.
    sim.snap.decks[0].length_frames = beat(LENGTH_BEATS - 50.0);
    sim.snap.decks[0].position_frames = 0;
    sim.snap.decks[0].loaded = true;
    sim.snap.decks[1].position_frames = beat(390.0);
    sim.run(100);
    assert!(
        sim.host.starts.iter().all(|(deck, _)| *deck != 0),
        "{:?}",
        sim.host.starts
    );
}

fn set_assign(sim: &mut Sim, ch: usize, assign: XfaderAssign) {
    sim.snap.mixer.channels[ch].assign = assign;
}

fn assign_of(sim: &Sim, ch: usize) -> XfaderAssign {
    sim.snap.mixer.channels[ch].assign
}

#[test]
fn deck_zero_on_the_right_and_deck_one_on_the_left_mix_without_reassigning() {
    let mut sim = Sim::new(380.0, false);
    set_assign(&mut sim, 0, XfaderAssign::Right);
    set_assign(&mut sim, 1, XfaderAssign::Left);
    sim.snap.mixer.crossfader = 1.0;
    sim.run_until("transitioning", 3000, |s| {
        s.state() == AutomixState::Transitioning
    });
    sim.run(60);
    assert!(sim.xfader() > 0.0 && sim.xfader() < 1.0, "{}", sim.xfader());
    sim.run_until("idle after the transition", 4000, |s| {
        s.states.contains(&AutomixState::Cleanup) && s.state() == AutomixState::Idle
    });
    assert_eq!(sim.xfader(), 0.0, "the ramp lands on the incoming side");
    assert!(sim.sent("mixer.ch0.xfader").is_empty());
    assert!(sim.sent("mixer.ch1.xfader").is_empty());
    assert!(!sim.snap.decks[0].playing && sim.snap.decks[1].playing);
    assert!(sim.ctrl.snapshot().last_error.is_empty());
}

#[test]
fn thru_decks_are_routed_for_the_transition_and_keep_their_sides() {
    let mut sim = Sim::new(380.0, false);
    sim.run_until("idle after the transition", 4000, |s| {
        s.states.contains(&AutomixState::Cleanup) && s.state() == AutomixState::Idle
    });
    assert_eq!(
        sim.xfader(),
        1.0,
        "outgoing on the left, incoming on the right"
    );
    assert_eq!(sim.sent("mixer.ch0.xfader"), vec![1.0]);
    assert_eq!(sim.sent("mixer.ch1.xfader"), vec![2.0]);
    assert!(sim.snap.decks[1].playing);
}

#[test]
fn decks_on_the_same_side_reassign_the_incoming_deck_and_leave_it_there() {
    let mut sim = Sim::new(380.0, false);
    set_assign(&mut sim, 0, XfaderAssign::Left);
    set_assign(&mut sim, 1, XfaderAssign::Left);
    sim.run_until("idle after the transition", 4000, |s| {
        s.states.contains(&AutomixState::Cleanup) && s.state() == AutomixState::Idle
    });
    assert_eq!(sim.xfader(), 1.0);
    assert!(sim.sent("mixer.ch0.xfader").is_empty());
    assert_eq!(assign_of(&sim, 1), XfaderAssign::Right, "it stays heard");
    assert_eq!(level(&sim, 1), 1.0);
}

/// How loud channel `ch` is: its fader times its side of the constant-power crossfader.
fn level(sim: &Sim, ch: usize) -> f32 {
    let c = &sim.snap.mixer.channels[ch];
    let angle = sim.xfader() * std::f32::consts::FRAC_PI_2;
    let side = match c.assign {
        XfaderAssign::Thru => 1.0,
        XfaderAssign::Left => angle.cos().max(0.0),
        XfaderAssign::Right => angle.sin(),
    };
    c.fader * side
}

const SIDES: [XfaderAssign; 3] = [XfaderAssign::Thru, XfaderAssign::Left, XfaderAssign::Right];

/// Every pair of assignments: once the transition is over the new deck is at full level, and the
/// old one's channel stays shut, because its echo may still ring.
#[test]
fn the_new_deck_is_at_full_level_after_a_transition_from_any_assignment() {
    for (out, inc) in SIDES.into_iter().flat_map(|a| SIDES.map(|b| (a, b))) {
        let mut sim = Sim::new(380.0, false);
        set_assign(&mut sim, 0, out);
        set_assign(&mut sim, 1, inc);
        // Where the outgoing deck is heard.
        sim.snap.mixer.crossfader = if out == XfaderAssign::Right { 1.0 } else { 0.0 };
        sim.run_until("idle after the transition", 4000, |s| {
            s.states.contains(&AutomixState::Cleanup) && s.state() == AutomixState::Idle
        });
        assert!(level(&sim, 1) > 0.99, "{out:?}/{inc:?}: {}", level(&sim, 1));
        assert!(level(&sim, 0) < 0.01, "{out:?}/{inc:?}: {}", level(&sim, 0));
    }
}

/// Every pair of assignments: a cancel leaves both playing decks as loud as they were.
#[test]
fn a_cancel_does_not_change_the_level_of_either_deck() {
    for (out, inc) in SIDES.into_iter().flat_map(|a| SIDES.map(|b| (a, b))) {
        let mut sim = Sim::new(380.0, false);
        set_assign(&mut sim, 0, out);
        set_assign(&mut sim, 1, inc);
        sim.snap.mixer.crossfader = if out == XfaderAssign::Right { 1.0 } else { 0.0 };
        sim.run_until("transitioning", 3000, |s| {
            s.state() == AutomixState::Transitioning
        });
        sim.run(30);
        let before = [level(&sim, 0), level(&sim, 1)];
        assert!(before[0] > 0.9 && before[1] < 0.5, "{before:?}");
        sim.control
            .set_param(&ParamId::Automix(AutomixParam::Cancel), 1.0);
        assert_cancelled(&mut sim, "cancelled");
        assert!(sim.snap.decks[0].playing && sim.snap.decks[1].playing);
        for (ch, was) in before.into_iter().enumerate() {
            let now = level(&sim, ch);
            assert!(
                (now - was).abs() < 0.03,
                "{out:?}/{inc:?} ch{ch}: {was} -> {now}"
            );
        }
    }
}

#[test]
fn a_cancel_puts_the_assignment_back_where_both_sides_are_equally_loud() {
    let mut sim = Sim::new(380.0, false);
    set_assign(&mut sim, 0, XfaderAssign::Left);
    set_assign(&mut sim, 1, XfaderAssign::Left);
    sim.run_into_transition();
    assert_eq!(sim.sent("mixer.ch1.xfader"), vec![2.0]);
    sim.snap.mixer.crossfader = 0.5;
    assert_cancelled(&mut sim, "mixer.crossfader");
    assert_eq!(assign_of(&sim, 1), XfaderAssign::Left);
    assert_eq!(assign_of(&sim, 0), XfaderAssign::Left);
}

#[test]
fn a_user_move_of_an_assignment_mid_transition_wins_over_the_restore() {
    let mut sim = Sim::new(380.0, false);
    set_assign(&mut sim, 0, XfaderAssign::Left);
    set_assign(&mut sim, 1, XfaderAssign::Left);
    sim.run_into_transition();
    set_assign(&mut sim, 1, XfaderAssign::Thru);
    assert_cancelled(&mut sim, "mixer.ch1.xfader");
    assert_eq!(sim.sent("mixer.ch1.xfader"), vec![2.0], "not put back");
    assert_eq!(assign_of(&sim, 1), XfaderAssign::Thru);
}

#[test]
fn a_pair_that_cannot_be_routed_is_refused_before_any_load() {
    let mut sim = Sim::new(380.0, false);
    sim.snap.mixer.channels.truncate(1);
    sim.run_until("refused", 3000, |s| {
        !s.ctrl.snapshot().last_error.is_empty()
    });
    assert_eq!(
        sim.ctrl.snapshot().last_error,
        "decks are not on opposite crossfader sides"
    );
    assert!(sim.host.starts.is_empty(), "no load was started");
    assert_eq!(sim.state(), AutomixState::Idle);
}

#[test]
fn with_three_decks_the_partner_is_on_the_opposite_side() {
    let mut snap = blank_snapshot(3);
    snap.decks[0].playing = true;
    snap.mixer.channels[0].assign = XfaderAssign::Left;
    snap.mixer.channels[1].assign = XfaderAssign::Left;
    snap.mixer.channels[2].assign = XfaderAssign::Right;
    assert_eq!(
        partner_deck(&snap, 0),
        Some(2),
        "the right side wins over the pair"
    );
    snap.mixer.channels[2].assign = XfaderAssign::Left;
    assert_eq!(
        partner_deck(&snap, 0),
        Some(1),
        "no opposite side: the pair"
    );
    snap.decks[2].playing = true;
    snap.mixer.channels[2].assign = XfaderAssign::Right;
    snap.decks[1].playing = true;
    assert_eq!(partner_deck(&snap, 0), None, "playing decks are not free");
}

/// Sync may already lead from the outgoing deck by its own choice. Automix still has to claim it, or
/// sync could move the leader away in the middle of the transition.
#[test]
fn automix_claims_the_leader_even_when_the_deck_already_leads() {
    let mut sim = Sim::new(380.0, false);
    sim.snap.decks[0].sync_master = true;
    sim.run_into_transition();
    assert_eq!(sim.sent("deck.0.sync.master"), vec![1.0]);
}

/// A leader that sync chose or changed before the claim is not a move by the user.
#[test]
fn a_leader_change_by_sync_before_the_claim_does_not_cancel() {
    let mut sim = Sim::new(380.0, false);
    sim.snap.decks[0].sync_master = true;
    sim.run_until("armed", 600, |s| s.state() == AutomixState::Armed);
    sim.snap.decks[0].sync_master = false;
    sim.run_into_transition();
    assert!(sim.ctrl.snapshot().last_error.is_empty());
}

// ----- Readiness gates -----

fn gate_of(sim: &Sim, kind: om_core::AutomixGateKind) -> Option<om_core::AutomixGate> {
    sim.ctrl
        .snapshot()
        .gates
        .into_iter()
        .find(|g| g.kind == kind)
}

fn unanalysed(deck: u8) -> DeckInfo {
    let mut i = info(deck, BPM, "8A", false);
    i.grid = None;
    i
}

/// The track is near its end: nothing can be mixed, so no pick is used up on it.
#[test]
fn a_track_with_no_room_left_is_refused_before_a_pick_is_consumed() {
    let mut sim = Sim::new(LENGTH_BEATS - 1.0, false);
    sim.run(5);
    assert_eq!(sim.host.queue.len(), 1, "the pick is still queued");
    assert!(sim.host.starts.is_empty());
    let gate = gate_of(&sim, om_core::AutomixGateKind::Room).expect("room gate");
    assert_eq!(gate.level, om_core::AutomixGateLevel::Blocked);
    assert!(sim.ctrl.snapshot().last_error.contains("no room"));
}

/// A pick without a grid waits for its analysis: no failed load, no suppressed turn.
#[test]
fn a_pending_incoming_analysis_is_waited_for() {
    let mut sim = Sim::with(AutomixConfig::default(), 400.0, false, unanalysed(1));
    sim.host.analysing.push(1);
    sim.run_until("waiting", 60, |s| {
        gate_of(s, om_core::AutomixGateKind::PendingAnalysis).is_some()
    });
    // Far longer than a load would be allowed and several failures' worth of ticks.
    sim.run(90);
    assert_eq!(sim.state(), AutomixState::Loading);
    assert_eq!(sim.host.starts.len(), 1);
    assert!(sim.control.is_enabled());
    assert!(sim.ctrl.snapshot().last_error.is_empty());
    let gate = gate_of(&sim, om_core::AutomixGateKind::PendingAnalysis).unwrap();
    assert_eq!(gate.level, om_core::AutomixGateLevel::Waiting);

    // The analysis lands: the plan is made and the gate goes.
    sim.host.analysing.clear();
    let mut done = info(1, BPM, "8A", false);
    done.loaded_track_id = Some(7);
    sim.host.infos.insert(1, done);
    sim.run_until("armed", 90, |s| s.state() == AutomixState::Armed);
    assert!(gate_of(&sim, om_core::AutomixGateKind::PendingAnalysis).is_none());
}

/// A track the user cued is waited for too, however long, and never turns automix off.
#[test]
fn a_user_cued_unanalysed_track_does_not_suppress_the_turn_or_turn_automix_off() {
    let cfg = AutomixConfig {
        max_load_failures: 1,
        ..AutomixConfig::default()
    };
    let mut sim = Sim::with(cfg, 400.0, false, info(1, BPM, "8A", false));
    sim.snap.decks[1].loaded = true;
    sim.snap.decks[1].length_frames = beat(LENGTH_BEATS);
    sim.host.infos.insert(1, unanalysed(1));
    sim.host.analysing.push(1);
    sim.run(150);
    assert_eq!(sim.state(), AutomixState::Loading);
    assert!(sim.control.is_enabled());
    assert!(sim.host.starts.is_empty(), "the cue is not replaced");
    sim.host.analysing.clear();
    sim.host.infos.insert(1, info(1, BPM, "8A", false));
    sim.run_until("armed", 90, |s| s.state() == AutomixState::Armed);
}

/// Playing the cued deck while automix waits is the user taking over.
#[test]
fn starting_the_waited_for_deck_steps_aside() {
    let mut sim = Sim::with(AutomixConfig::default(), 400.0, false, unanalysed(1));
    sim.host.analysing.push(1);
    sim.run_until("waiting", 60, |s| {
        gate_of(s, om_core::AutomixGateKind::PendingAnalysis).is_some()
    });
    sim.snap.decks[1].playing = true;
    sim.tick();
    assert_eq!(sim.state(), AutomixState::Idle);
    assert!(gate_of(&sim, om_core::AutomixGateKind::Cue).is_some());
}

/// A cued track that can never be mixed is left alone and counts as no load failure.
#[test]
fn a_cued_track_with_no_analysis_coming_counts_no_load_failure() {
    let cfg = AutomixConfig {
        max_load_failures: 1,
        ..AutomixConfig::default()
    };
    let mut sim = Sim::with(cfg, 400.0, false, info(1, BPM, "8A", false));
    sim.snap.decks[1].loaded = true;
    sim.snap.decks[1].length_frames = beat(LENGTH_BEATS);
    sim.run(10);
    assert!(sim.control.is_enabled());
    assert!(sim.ctrl.snapshot().last_error.contains("no analysis"));
}

#[test]
fn a_playing_track_waiting_for_its_analysis_says_so() {
    let mut sim = Sim::new(400.0, false);
    sim.host.infos.remove(&0);
    sim.host.analysing.push(0);
    sim.run(3);
    let gate = gate_of(&sim, om_core::AutomixGateKind::Grid).expect("grid gate");
    assert_eq!(gate.level, om_core::AutomixGateLevel::Waiting);
    assert_eq!(gate.deck, Some(0));
}

#[test]
fn a_style_the_pair_cannot_take_is_reported_as_a_fallback() {
    let mut sim = Sim::new(400.0, false);
    sim.control.set_style(AutomixStyle::BassSwap);
    sim.run_until("armed", 90, |s| s.state() == AutomixState::Armed);
    let gate = gate_of(&sim, om_core::AutomixGateKind::Style).expect("style gate");
    assert_eq!(gate.level, om_core::AutomixGateLevel::Fallback);
}

#[test]
fn the_queue_report_reaches_the_snapshot() {
    let mut sim = Sim::new(10.0, false);
    sim.host.report.error = "database is locked".into();
    sim.tick();
    assert_eq!(sim.ctrl.snapshot().queue.error, "database is locked");
}

#[test]
fn choosing_another_track_abandons_the_pick_that_was_armed() {
    let mut sim = Sim::new(380.0, false);
    sim.host.tracks.insert(8, info(1, BPM, "8A", false));
    for (id, title) in [(7, "Next One"), (8, "Chosen")] {
        sim.host.queue.push(NextTrack {
            id,
            title: title.into(),
            bpm: None,
            key: String::new(),
        });
    }
    sim.run_until("armed", 3000, |s| s.state() == AutomixState::Armed);
    // Choosing the track already armed changes nothing.
    sim.ctrl.prefer(7);
    sim.tick();
    assert_eq!(sim.state(), AutomixState::Armed);
    sim.ctrl.prefer(8);
    sim.run_until("the chosen track is loading", 3000, |s| {
        s.host.starts.len() == 2
    });
    assert_eq!(sim.host.starts, vec![(1, 7), (1, 8)]);
}

/// The configured policy reaches the planner, and the snapshot names the recipe it used.
#[test]
fn a_configured_policy_reaches_the_plan_in_the_snapshot() {
    let mut cfg = AutomixConfig::default();
    cfg.policy.auto.compatible_with_stems = crate::plan::Style::Cut;
    cfg.policy.auto.otherwise = crate::plan::Style::Cut;
    let next = info(1, BPM, "8A", false);
    let mut sim = Sim::with(cfg, 380.0, false, next);
    sim.control.set_style(AutomixStyle::Auto);
    sim.run_until("armed", 600, |s| s.state() == AutomixState::Armed);
    let plan = sim.ctrl.snapshot().plan.expect("a plan");
    assert_eq!(plan.style, crate::plan::Style::Cut);
    assert_eq!(plan.fallback, None);
}
