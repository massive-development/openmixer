//! The same through `DjEngine`: real decks, the control step, the mixer and the inserts. The track's
//! right channel is constant and its left one is a ramp, so left over right names the source frame
//! heard at each output sample, whatever the gate does to both.

use super::{opening_distances, GateWatch, TwoTempoGrid};
use crate::callback::AudioCallback;
use crate::deck::tests::pump_until_buffered;
use crate::deck::{Deck, DeckAudio, Heard};
use crate::dj_engine::{DjEngine, DjEngineAudio};
use crate::grid::{BeatGrid, FixedTempoGrid};
use crate::quantizer::Loop;
use om_core::ParameterTarget;
use om_testing::fs::TempDir;
use om_testing::wait::{wait_until, DEFAULT_POLL};
use om_testing::wav::write_float_wav;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const FILE_RATE: f64 = 44_100.0;
const FRAMES: usize = 900_000;
const LEVEL: f32 = 0.5;

fn write_track(dir: &TempDir) -> PathBuf {
    let path = dir.file("ramp.wav");
    let samples: Vec<f32> = (0..FRAMES)
        .flat_map(|n| [LEVEL * n as f32 / FRAMES as f32, LEVEL])
        .collect();
    write_float_wav(&path, 2, FILE_RATE as u32, &samples);
    path
}

struct Decks {
    engine: DjEngine,
    audio: DjEngineAudio,
    device_rate: f64,
    block: usize,
    since_tick: usize,
    _dir: TempDir,
}

impl Decks {
    /// Both decks loaded, faders up, deck 0 on `grid`.
    fn new(device_rate: f64, block: usize, grid: Arc<dyn BeatGrid>) -> Self {
        let dir = TempDir::new("om_engine");
        let track = write_track(&dir);
        let (engine, mut audio) = DjEngine::new(2);
        audio.prepare(device_rate, block);
        for d in 0..2 {
            engine.deck(d).load(&track).expect("fixture loads");
        }
        engine.mixer().set_fader(0, 1.0);
        engine.mixer().set_fader(1, 0.0);
        // Deck 0 is on the left: hard over, it is heard at full level.
        engine.mixer().set_crossfader(0.0);
        engine.set_grid(0, Some(grid));
        let mut decks = Self {
            engine,
            audio,
            device_rate,
            block,
            since_tick: 0,
            _dir: dir,
        };
        decks.settle();
        decks.engine.update_control(0.0);
        decks
    }

    /// Renders until the decoders have served every seek and filled their rings.
    fn settle(&mut self) {
        let playing = [0, 1].map(|d| self.engine.deck(d).is_playing());
        (0..2).for_each(|d| self.engine.deck(d).pause());
        assert!(
            wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
                let _ = render(&mut self.audio, 64);
                (0..2).all(|d| {
                    let deck = self.engine.deck(d);
                    deck.handshake_settled() && deck.buffered_frames() >= 8192
                })
            }),
            "decoders did not settle"
        );
        (0..2).for_each(|d| self.engine.deck(d).set_playing(playing[d]));
    }

    fn enable(&self, rack: &str, effect: &str, time: f64) {
        let index = self
            .engine
            .fx()
            .master_rack()
            .find_unit(effect)
            .expect(effect);
        for (param, value) in [("time", time), ("enable", 1.0)] {
            let id = format!("{rack}.fx{index}.{param}");
            assert!(self.engine.fx().set_parameter(&id, value), "{id}");
        }
    }

    /// Renders `samples`, with the control step at 30 Hz, and hands each `(left, right)` to `each`.
    fn run(&mut self, samples: usize, mut each: impl FnMut(f32, f32)) {
        for _ in (0..samples).step_by(self.block) {
            self.since_tick += self.block;
            if self.since_tick as f64 >= self.device_rate / 30.0 {
                self.engine
                    .update_control(self.since_tick as f64 / self.device_rate);
                self.since_tick = 0;
            }
            assert!(
                wait_until(Duration::from_secs(10), DEFAULT_POLL, || (0..2)
                    .all(|d| self.engine.deck(d).buffered_frames() >= self.block * 4)),
                "decoder stalled"
            );
            let (l, r) = render(&mut self.audio, self.block);
            l.iter().zip(&r).for_each(|(&l, &r)| each(l, r));
        }
    }

    /// Runs with the gate watched against `grid` at the source frame named by the audio.
    fn watch(&mut self, samples: usize, grid: &dyn BeatGrid, mut watch: GateWatch) -> GateWatch {
        let step = self.engine.deck(0).rate() * FILE_RATE / self.device_rate;
        let mut frame = 0.0;
        self.run(samples, |l, r| {
            // A closed gate leaves too little to divide: count on from the last frame read.
            frame = if r > 1e-3 {
                f64::from(l) / f64::from(r) * FRAMES as f64
            } else {
                frame + step
            };
            let beat = grid.segment_at(frame as i64).beat_at(frame);
            watch.push(r / LEVEL, beat);
        });
        watch
    }
}

fn render(audio: &mut DjEngineAudio, frames: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0; frames], vec![0.0; frames]);
    audio.process(&[], &mut [&mut l, &mut r]);
    (l, r)
}

fn fixed(bpm: f64, origin: i64) -> Arc<FixedTempoGrid> {
    Arc::new(FixedTempoGrid::new(bpm, FILE_RATE, origin))
}

#[test]
fn a_playing_decks_gate_opens_on_its_beats() {
    // Unity (linear path), varispeed (rubato), and a device at another rate.
    for (rate, device, block) in [
        (1.0, 44_100.0, 512),
        (1.06, 44_100.0, 441),
        (0.94, 48_000.0, 64),
        (1.0, 48_000.0, 1024),
        (2.5, 44_100.0, 512),
    ] {
        let grid = fixed(126.0, 4_321);
        let mut decks = Decks::new(device, block, grid.clone());
        decks.enable("ch0", "gate", 0.5);
        decks.engine.deck(0).set_rate(rate);
        decks.engine.deck(0).play();
        let watch = GateWatch::new(0.5, 126.0 * rate, 4096);
        let watch = decks.watch(280_000, grid.as_ref(), watch);
        println!(
            "rate {rate}, device {device}, block {block}: worst {:.4} ms",
            watch.worst_ms
        );
        assert!(watch.openings > 15, "{} openings", watch.openings);
        assert!(watch.worst_ms < 0.1, "rate {rate}: {} ms", watch.worst_ms);
        assert_eq!(watch.wrong, 0, "rate {rate}");
    }
}

#[test]
fn a_seek_a_loop_and_a_rate_change_keep_the_gate_on_the_beat() {
    let grid = fixed(120.0, 0);
    let mut decks = Decks::new(44_100.0, 512, grid.clone());
    decks.enable("ch0", "gate", 1.0);
    decks.engine.deck(0).play();
    let check = |decks: &mut Decks, bpm: f64, what: &str| {
        let watch = decks.watch(150_000, grid.as_ref(), GateWatch::new(1.0, bpm, 2048));
        assert!(watch.openings >= 4, "{what}: {} openings", watch.openings);
        assert!(watch.worst_ms < 0.1, "{what}: {} ms", watch.worst_ms);
        assert_eq!(watch.wrong, 0, "{what}");
    };
    check(&mut decks, 120.0, "start");
    decks.engine.deck(0).seek(400_123);
    decks.settle();
    check(&mut decks, 120.0, "seek");
    decks.engine.deck(0).set_rate(1.08);
    check(&mut decks, 129.6, "rate");
    decks.engine.deck(0).set_rate(1.0);
    decks.engine.deck(0).seek(441_000);
    assert!(decks.engine.deck(0).set_loop(Loop {
        start: 441_000,
        end: 485_100
    }));
    decks.settle();
    assert!(wait_until(Duration::from_secs(10), DEFAULT_POLL, || decks
        .engine
        .deck(0)
        .is_loop_prefetched()));
    check(&mut decks, 120.0, "two-beat loop");
}

#[test]
fn a_tempo_change_in_the_track_is_followed() {
    let grid = Arc::new(TwoTempoGrid {
        first: FixedTempoGrid::new(120.0, FILE_RATE, 0),
        second_bpm: 150.0,
        change: 130_000,
    });
    let mut decks = Decks::new(44_100.0, 512, grid.clone());
    decks.enable("ch0", "gate", 0.5);
    decks.engine.deck(0).play();
    let watch = decks.watch(400_000, grid.as_ref(), GateWatch::new(0.5, 150.0, 2048));
    assert!(watch.openings > 35, "{} openings", watch.openings);
    assert!(watch.worst_ms < 0.1, "{} ms", watch.worst_ms);
    assert_eq!(watch.wrong, 0);
}

/// Master plays deck 0 only, so its frames are read from the audio; deck 1 leads at the same
/// position on another grid.
#[test]
fn the_master_rack_follows_the_leader_when_it_changes() {
    let (first, second) = (fixed(120.0, 0), fixed(93.0, 7_000));
    let mut decks = Decks::new(44_100.0, 512, first.clone());
    decks.engine.set_grid(1, Some(second.clone()));
    decks.enable("master", "gate", 1.0);
    decks.engine.deck(0).play();
    decks.engine.deck(1).play();
    let watch = decks.watch(150_000, first.as_ref(), GateWatch::new(1.0, 120.0, 2048));
    assert_eq!(
        (watch.wrong, watch.worst_ms < 0.1),
        (0, true),
        "deck 0 leads"
    );
    decks.engine.sync().set_leader(Some(1));
    // One control tick, then the envelope settles.
    let watch = decks.watch(150_000, second.as_ref(), GateWatch::new(1.0, 93.0, 4096));
    assert_eq!(
        (watch.wrong, watch.worst_ms < 0.1),
        (0, true),
        "deck 1 leads"
    );
}

/// A new track without a grid, at another speed: following on would show the old grid's beats at
/// the new speed, running free keeps the last tempo.
#[test]
fn a_deck_that_loses_its_grid_no_longer_drives_its_racks() {
    for rack in ["ch0", "master"] {
        let mut decks = Decks::new(44_100.0, 512, fixed(120.0, 0));
        decks.enable(rack, "gate", 1.0);
        decks.engine.deck(0).play();
        decks.run(30_000, |_, _| {});
        decks.engine.set_grid(0, None);
        decks.engine.deck(0).set_rate(1.2);
        // One control tick to take the change up.
        decks.run(4_096, |_, _| {});
        let mut levels = Vec::new();
        decks.run(150_000, |_, r| levels.push(r / LEVEL));
        let periods = opening_distances(&levels);
        assert!(periods.len() >= 4, "{rack}: {periods:?}");
        assert!(
            periods.iter().all(|p| p.abs_diff(22_050) <= 2),
            "{rack}: {periods:?}"
        );
    }
}

/// The loop leads back over the tempo change and is not a whole number of cycles, so the gate has
/// to find its place again at every wrap, before the next control tick.
#[test]
fn a_loop_back_over_a_tempo_change_is_on_the_beat_from_the_wrap() {
    let grid = Arc::new(TwoTempoGrid {
        first: FixedTempoGrid::new(120.0, FILE_RATE, 0),
        second_bpm: 150.0,
        change: 130_000,
    });
    let mut decks = Decks::new(44_100.0, 512, grid.clone());
    decks.enable("ch0", "gate", 1.0);
    decks.engine.deck(0).seek(110_250);
    // Beat 5 to beat 6.6.
    assert!(decks.engine.deck(0).set_loop(Loop {
        start: 110_250,
        end: 142_424
    }));
    decks.settle();
    assert!(wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
        decks.engine.deck(0).is_loop_prefetched()
    }));
    decks.engine.deck(0).play();
    let watch = decks.watch(400_000, grid.as_ref(), GateWatch::new(1.0, 120.0, 2048));
    assert!(watch.openings > 20, "{} openings", watch.openings);
    assert!(watch.worst_ms < 0.1, "{} ms", watch.worst_ms);
    assert_eq!(watch.wrong, 0);
}

const BEAT: usize = 22_050;
const BURST: usize = 2_205;

/// A key-locked deck, playing a track with a short tone on every beat.
struct Bursts {
    deck: Deck,
    audio: DeckAudio,
    /// Energy and energy-weighted frame of the burst nearest each beat.
    heard: [(f64, f64); 24],
    _dir: TempDir,
}

impl Bursts {
    fn new(device_rate: f64) -> Self {
        let dir = TempDir::new("om_engine");
        let path = dir.file("bursts.wav");
        let samples: Vec<f32> = (0..BEAT * 24)
            .flat_map(|n| {
                let t = n % BEAT;
                let v = if t < BURST {
                    0.8 * (t as f32 * 0.3).sin()
                } else {
                    0.0
                };
                [v, v]
            })
            .collect();
        write_float_wav(&path, 2, FILE_RATE as u32, &samples);
        let (deck, mut audio) = Deck::new(1 << 16);
        audio.prepare(device_rate, 256);
        deck.load(&path).expect("fixture loads");
        assert!(pump_until_buffered(&deck, &mut audio, 8192, 0));
        deck.set_keylock(true);
        deck.play();
        Self {
            deck,
            audio,
            heard: Default::default(),
            _dir: dir,
        }
    }

    /// Renders one block and returns what the deck says it played.
    fn step(&mut self) -> Heard {
        let (mut l, mut r) = ([0.0_f32; 256], [0.0_f32; 256]);
        assert!(wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
            self.deck.buffered_frames() >= 4096
        }));
        self.audio.render_stereo(&mut l, &mut r);
        let heard = self.deck.clock().heard().expect("the deck is playing");
        for (i, v) in l.iter().enumerate() {
            let frame = heard.frame - (255 - i) as f64 * heard.step;
            let beat = ((frame - BURST as f64 / 2.0) / BEAT as f64)
                .round()
                .max(0.0);
            let energy = f64::from(v * v);
            let burst = &mut self.heard[beat as usize];
            burst.0 += energy;
            burst.1 += energy * (frame - beat * BEAT as f64);
        }
        heard
    }

    /// How far, in ms, the centre of a beat's burst was heard from where it is in the track.
    fn error_ms(&self, beat: usize) -> f64 {
        let (energy, moment) = self.heard[beat];
        (moment / energy - BURST as f64 / 2.0) / FILE_RATE * 1000.0
    }
}

/// Key-lock: bursts one beat apart must be heard where the deck says those beats are. The stretcher
/// smears an onset but not a burst's centre of energy, so the centres are compared.
#[test]
fn the_key_locked_deck_reports_the_frame_being_heard() {
    for (rate, bend, device) in RATES {
        let mut bursts = Bursts::new(device);
        for block in 0..1100 {
            let swing = bend * (f64::from(block) * 0.03).sin();
            bursts.deck.set_rate(rate + swing);
            bursts.step();
        }
        // Skips the first beats (priming) and the last, which may be cut off.
        let done = bursts.heard.iter().take_while(|b| b.0 > 0.0).count() - 1;
        let errors: Vec<f64> = (2..done).map(|beat| bursts.error_ms(beat)).collect();
        println!("key-lock at rate {rate} +- {bend}, device {device}: off by {errors:.2?} ms");
        assert!(errors.len() >= 3);
        assert!(
            errors.iter().all(|ms| ms.abs() < 5.0),
            "rate {rate}: {errors:?}"
        );
    }
}

/// The stretcher works in hops, so its queue grows and shrinks from block to block. The position
/// must not, or a gate edge would flutter.
#[test]
fn the_key_locked_position_advances_steadily() {
    for rate in [0.9, 1.25, 1.6] {
        let mut bursts = Bursts::new(FILE_RATE);
        bursts.deck.set_rate(rate);
        // Past priming.
        let mut last = (0..200).map(|_| bursts.step().frame).last();
        let mut worst = 0.0_f64;
        for _ in 0..600 {
            let frame = bursts.step().frame;
            let advance = frame - last.replace(frame).unwrap_or(frame);
            worst = worst.max((advance - 256.0 * rate).abs());
        }
        let ms = worst / FILE_RATE * 1000.0;
        println!("key-lock at rate {rate}: a block is up to {ms:.3} ms long or short");
        assert!(ms < 0.5, "rate {rate}: {ms} ms");
    }
}

/// While the stretcher already takes in the loop's start, its end is still being heard.
#[test]
fn a_key_locked_loop_reports_frames_inside_the_loop() {
    let (start, end) = (40_000, 73_075); // a beat and a half, around the bursts of beats 2 and 3
    let mut bursts = Bursts::new(FILE_RATE);
    assert!(bursts.deck.set_loop(Loop { start, end }));
    assert!(wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
        bursts.deck.is_loop_prefetched()
    }));
    let mut last = bursts.step().frame;
    while last < start as f64 + 4_096.0 {
        last = bursts.step().frame;
    }
    let mut wraps = 0;
    for _ in 0..1000 {
        let frame = bursts.step().frame;
        assert!((start as f64..end as f64).contains(&frame), "frame {frame}");
        wraps += usize::from(frame < last);
        last = frame;
    }
    assert!(wraps >= 6, "{wraps} wraps");
    for beat in [2, 3] {
        let ms = bursts.error_ms(beat);
        assert!(ms.abs() < 5.0, "beat {beat}: {ms} ms");
    }
}

/// Rate, how far it swings, and the device rate.
const RATES: [(f64, f64, f64); 8] = [
    (0.6, 0.0, 44_100.0),
    (0.9, 0.0, 44_100.0),
    (1.0, 0.0, 44_100.0),
    (1.25, 0.0, 44_100.0),
    (1.6, 0.0, 44_100.0),
    (1.0, 0.15, 44_100.0),
    (1.0, 0.0, 48_000.0),
    (1.0, 0.0, 96_000.0),
];
