//! Audible reverse, on a ramp whose value names the source frame, so the output says exactly
//! which audio played.

use crate::deck::{Deck, DeckAudio};
use om_testing::fs::TempDir;
use om_testing::wait::{wait_until, DEFAULT_POLL};
use om_testing::wav::write_float_wav;
use std::time::Duration;

const RATE: f64 = 44_100.0;
const BLOCK: usize = 256;
/// Long enough to run well past the history's re-read margin.
const FRAMES: usize = 44_100 * 40;

struct Rig {
    deck: Deck,
    audio: DeckAudio,
    _fixture: TempDir,
}

/// The sample at source frame `n`: a ramp over the whole file.
fn ramp(n: i64) -> f32 {
    n as f32 / FRAMES as f32
}

fn rig() -> Rig {
    let fixture = TempDir::new("om_engine");
    let wav = fixture.file("ramp.wav");
    let samples: Vec<f32> = (0..FRAMES as i64)
        .flat_map(|n| [ramp(n), ramp(n)])
        .collect();
    write_float_wav(&wav, 2, RATE as u32, &samples);
    let (deck, mut audio) = Deck::new(1 << 16);
    audio.prepare(RATE, BLOCK);
    deck.load(&wav).expect("ramp loads");
    assert!(super::pump_until_buffered(&deck, &mut audio, 4096, 0));
    Rig {
        deck,
        audio,
        _fixture: fixture,
    }
}

impl Rig {
    /// Renders one block once the decoder is ahead enough, returning the left channel.
    fn block(&mut self) -> Vec<f32> {
        let (deck, audio) = (&self.deck, &mut self.audio);
        wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
            deck.handshake_settled() || deck.is_reverse()
        });
        let (mut l, mut r) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
        audio.render_stereo(&mut l, &mut r);
        // The decoder runs on its own thread; give it the time a real callback period would.
        std::thread::sleep(Duration::from_micros(200));
        l
    }

    fn play_until(&mut self, frame: i64) {
        self.deck.play();
        while self.deck.position_frames() < frame {
            wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
                self.deck.buffered_frames() >= BLOCK * 2
            });
            self.block();
        }
    }

    fn seek(&mut self, frame: i64) {
        self.deck.seek(frame);
        assert!(super::pump_until_buffered(
            &self.deck,
            &mut self.audio,
            4096,
            frame
        ));
    }
}

/// Source frame a ramp sample came from.
fn frame_of(sample: f32) -> f64 {
    f64::from(sample) * FRAMES as f64
}

/// The samples after the declick run at `step` source frames per sample (negative backwards).
fn assert_steps(block: &[f32], step: f64) {
    for pair in block[70..].windows(2) {
        let got = frame_of(pair[1]) - frame_of(pair[0]);
        assert!((got - step).abs() < 0.3, "step {got}, want {step}");
    }
}

#[test]
fn reverse_plays_the_audio_backwards_at_the_rate() {
    let mut rig = rig();
    rig.play_until(20_000);
    let before = rig.deck.position_frames();
    rig.deck.set_reverse(true);
    for _ in 0..3 {
        rig.block();
    }
    let block = rig.block();
    assert!(block.iter().any(|&s| s != 0.0), "reverse is audible");
    assert_steps(&block, -1.0);
    assert!(rig.deck.position_frames() < before);

    rig.deck.set_rate(2.0);
    rig.block();
    assert_steps(&rig.block(), -2.0);
}

#[test]
fn turning_forward_again_continues_from_the_reversed_playhead() {
    let mut rig = rig();
    rig.play_until(30_000);
    rig.deck.set_reverse(true);
    for _ in 0..20 {
        rig.block();
    }
    let turned_at = rig.deck.position_frames();
    rig.deck.set_reverse(false);
    let block = rig.block();
    assert!((frame_of(block[0]) - turned_at as f64).abs() < 4.0);
    assert_steps(&block, 1.0);
    // Past the point the reverse started from, with no gap.
    while rig.deck.position_frames() < 40_000 {
        wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
            rig.deck.buffered_frames() >= BLOCK * 2
        });
        let block = rig.block();
        assert_steps(&block, 1.0);
    }
    assert_eq!(rig.deck.underrun_count(), 0);
}

#[test]
fn a_backspin_past_the_kept_audio_re_reads_it() {
    let mut rig = rig();
    // A needle drop: nothing before this point has been decoded.
    rig.seek(500_000);
    rig.play_until(501_000);
    rig.deck.set_reverse(true);
    rig.deck.set_rate(4.0);
    let mut heard = 0;
    let mut previous = frame_of(*rig.block().last().unwrap());
    let mut jumps = 0;
    for _ in 0..600 {
        if rig.deck.position_frames() < 100_000 {
            break;
        }
        for sample in rig.block() {
            let frame = frame_of(sample);
            if sample != 0.0 {
                heard += 1;
                if frame > previous + 1.0 {
                    jumps += 1;
                }
                previous = frame;
            }
        }
        // A real backspin lets the decoder answer between callbacks.
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        rig.deck.position_frames() < 100_000,
        "{}",
        rig.deck.position_frames()
    );
    assert!(heard > 90_000, "{heard}");
    assert_eq!(jumps, 0);
}

#[test]
fn reversing_straight_after_a_needle_drop_reads_the_audio_before_it() {
    let mut rig = rig();
    // Nothing is kept yet: the drop lands and the record is pulled back without playing.
    rig.seek(500_000);
    rig.deck.play();
    rig.deck.set_reverse(true);
    let mut block = Vec::new();
    for _ in 0..200 {
        block = rig.block();
        std::thread::sleep(Duration::from_millis(1));
        if rig.deck.position_frames() < 490_000 {
            break;
        }
    }
    assert!(rig.deck.position_frames() < 490_000);
    assert_steps(&block, -1.0);
    let heard = frame_of(*block.last().unwrap());
    assert!(
        (heard - rig.deck.position_frames() as f64).abs() < 4.0,
        "{heard}"
    );
}

#[test]
fn reverse_stops_at_the_start_and_a_new_track_plays_forward() {
    let mut rig = rig();
    rig.play_until(2_000);
    rig.deck.set_reverse(true);
    rig.deck.set_rate(8.0);
    for _ in 0..4 {
        rig.block();
    }
    assert_eq!(rig.deck.position_frames(), 0);
    rig.deck.unload();
    assert!(!rig.deck.is_reverse());
}

#[test]
fn reversing_does_not_allocate() {
    let mut rig = rig();
    rig.seek(400_000);
    rig.play_until(401_000);
    rig.deck.set_rate(3.0);
    let (mut l, mut r) = (vec![0.0; BLOCK], vec![0.0; BLOCK]);
    for round in 0..400 {
        rig.deck.set_reverse(round % 200 < 190);
        let audio = &mut rig.audio;
        assert_no_alloc::assert_no_alloc(|| audio.render_stereo(&mut l, &mut r));
        std::thread::sleep(Duration::from_micros(500));
    }
}
