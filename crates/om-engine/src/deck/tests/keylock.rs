//! Key-lock cases, one test per case, same numbers and tolerances as the original suite.
//! Generated audio only; nothing here opens an audio device.

use super::{pump_until_buffered, RATE};
use crate::deck::{Deck, DeckAudio};
use crate::grid::FixedTempoGrid;
use crate::quantizer::Loop;
use crate::sync::Sync;
use om_core::ParameterTarget;
use om_testing::fs::TempDir;
use om_testing::signals::stereo_sine;
use om_testing::wait::{wait_until, DEFAULT_POLL};
use om_testing::wav::write_float_wav;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const TONE_HZ: f64 = 440.0;
const TONE_FRAMES: usize = 66_150; // 1.5 s
const LONG_FRAMES: usize = 200_000; // long enough for toggles, hotcues and sync
const BLOCK: usize = 256;
/// Published position tracked against the deck clock must stay inside this (well under "a few ms").
const POSITION_TOLERANCE_MS: f64 = 1.0;
/// The few-ms path-switch jitter allowed across a toggle, far below the old 40 ms offset.
const TOGGLE_TOLERANCE_MS: f64 = 3.0;
/// Audio-anchored burst checks use the same tolerance as the key-lock clock/audio test.
const AUDIO_TOLERANCE_MS: f64 = 5.0;
/// Beat spacing, burst length and count of the generated burst track (24 * 0.25 s).
const BURST_BEAT: usize = 11_025;
const BURST_LEN: usize = 1_102;
const BURST_BEATS: usize = 24;
const BURST_FRAMES: usize = BURST_BEAT * BURST_BEATS;

/// Writes a stereo 440 Hz tone at half scale.
fn write_tone(path: &Path) {
    let samples = stereo_sine(TONE_HZ, 0.5, RATE, TONE_FRAMES);
    write_float_wav(path, 2, RATE as u32, &samples);
}

/// Renders `blocks` blocks of 256 frames (left channel), pausing 1 ms per block so the decoder keeps up. `before_block` runs ahead of each block.
fn render_left(
    deck: &Deck,
    audio: &mut DeckAudio,
    blocks: usize,
    mut before_block: impl FnMut(usize),
) -> Vec<f32> {
    let mut out = Vec::with_capacity(blocks * BLOCK);
    let mut l = [0.0_f32; BLOCK];
    let mut r = [0.0_f32; BLOCK];
    for b in 0..blocks {
        before_block(b);
        audio.render_stereo(&mut l, &mut r);
        out.extend_from_slice(&l);
        std::thread::sleep(Duration::from_millis(1));
    }
    let _ = deck;
    out
}

/// Frequency from rising zero crossings over `[from, to)`.
fn estimate_hz(x: &[f32], from: usize, to: usize) -> f64 {
    let mut crossings = Vec::new();
    for i in (from + 1)..to {
        if x[i - 1] < 0.0 && x[i] >= 0.0 {
            crossings.push((i - 1) as f64 + f64::from(x[i - 1]) / f64::from(x[i - 1] - x[i]));
        }
    }
    if crossings.len() < 2 {
        return 0.0;
    }
    let span = crossings[crossings.len() - 1] - crossings[0];
    RATE * (crossings.len() - 1) as f64 / span
}

fn longest_silent_run(x: &[f32], from: usize) -> usize {
    let (mut run, mut best) = (0_usize, 0_usize);
    for &v in &x[from..] {
        run = if v.abs() < 1e-4 { run + 1 } else { 0 };
        best = best.max(run);
    }
    best
}

/// The keylock fixture: a deck prepared at 44.1 kHz with the tone loaded and buffered.
fn keylock_fixture(fixture: &TempDir) -> (Deck, DeckAudio, PathBuf) {
    let tone = fixture.file("tone.wav");
    write_tone(&tone);
    let (deck, mut audio) = Deck::new(1 << 16);
    audio.prepare(RATE, 256);
    deck.load(&tone).expect("tone loads");
    assert!(pump_until_buffered(&deck, &mut audio, 8192, 0));
    (deck, audio, tone)
}

#[test]
fn keylock_holds_pitch_when_rate_changes() {
    let fixture = TempDir::new("om_engine");
    let (deck, mut audio, _tone) = keylock_fixture(&fixture);
    deck.set_keylock(true);
    deck.set_rate(1.25);
    deck.play();
    let out = render_left(&deck, &mut audio, 120, |_| {});
    assert!((estimate_hz(&out, 8192, out.len()) - TONE_HZ).abs() < TONE_HZ * 0.01);
    assert_eq!(deck.underrun_count(), 0);
    // Tempo still follows rate: ~1.25 source frames per output frame.
    let advance = deck.position_frames() as f64 / out.len() as f64;
    assert!((advance - 1.25).abs() < 0.1, "advance {advance}");
}

#[test]
fn without_keylock_rate_shifts_pitch() {
    let fixture = TempDir::new("om_engine");
    let (deck, mut audio, _tone) = keylock_fixture(&fixture);
    deck.set_rate(1.25);
    deck.play();
    let out = render_left(&deck, &mut audio, 60, |_| {});
    assert!((estimate_hz(&out, 1024, out.len()) - TONE_HZ * 1.25).abs() < TONE_HZ * 0.01);
}

#[test]
fn toggling_keylock_while_playing_stays_audible_and_finite() {
    let fixture = TempDir::new("om_engine");
    let (deck, mut audio, _tone) = keylock_fixture(&fixture);
    deck.set_rate(1.1);
    deck.play();
    let out = render_left(&deck, &mut audio, 150, |block| {
        deck.set_keylock((40..100).contains(&block));
    });
    assert!(out.iter().all(|v| v.is_finite()));
    assert!(
        longest_silent_run(&out, 256) < 64,
        "no audible dropout when switching paths"
    );
    assert_eq!(deck.underrun_count(), 0);
    assert!(deck.set_parameter("keylock", 1.0));
    assert!(deck.is_keylock());
}

#[test]
fn keylock_compensates_a_device_rate_mismatch() {
    let fixture = TempDir::new("om_engine");
    let tone = fixture.file("tone.wav");
    write_tone(&tone);
    let (fast, mut audio) = Deck::new(1 << 16);
    audio.prepare(48_000.0, 256);
    fast.load(&tone).expect("tone loads");
    assert!(pump_until_buffered(&fast, &mut audio, 8192, 0));
    fast.set_keylock(true);
    fast.play();
    let out = render_left(&fast, &mut audio, 120, |_| {});
    let hz = estimate_hz(&out, 8192, out.len()) * 48_000.0 / RATE;
    assert!((hz - TONE_HZ).abs() < TONE_HZ * 0.01, "pitch {hz} Hz");
}

fn write_long_tone(path: &Path) {
    let samples = stereo_sine(TONE_HZ, 0.5, RATE, LONG_FRAMES);
    write_float_wav(path, 2, RATE as u32, &samples);
}

/// A track with a short tone burst at the start of each beat, for audio-anchored timing checks.
fn write_burst_track(path: &Path) {
    let samples: Vec<f32> = (0..BURST_FRAMES)
        .flat_map(|n| {
            let t = n % BURST_BEAT;
            let v = if t < BURST_LEN {
                0.8 * (t as f32 * 0.3).sin()
            } else {
                0.0
            };
            [v, v]
        })
        .collect();
    write_float_wav(path, 2, RATE as u32, &samples);
}

/// Energy-weighted burst centres measured from rendered audio using the published position.
#[derive(Default)]
struct BurstErrors {
    energy: [f64; BURST_BEATS],
    moment: [f64; BURST_BEATS],
}

impl BurstErrors {
    /// Maps each rendered sample back to its source frame from `position` and `step`, then adds
    /// its energy and moment to the nearest beat's burst.
    fn add_block(&mut self, position: i64, step: f64, left: &[f32]) {
        let last = position as f64;
        let samples = left.len();
        for (i, &v) in left.iter().enumerate() {
            let frame = last - (samples - 1 - i) as f64 * step;
            let beat = ((frame - BURST_LEN as f64 / 2.0) / BURST_BEAT as f64).round();
            if !(0.0..BURST_BEATS as f64).contains(&beat) {
                continue;
            }
            let beat = beat as usize;
            let energy = f64::from(v * v);
            self.energy[beat] += energy;
            self.moment[beat] += energy * (frame - beat as f64 * BURST_BEAT as f64);
        }
    }

    /// How far the burst's rendered centre sits from its source position, in ms.
    fn error_ms(&self, beat: usize) -> Option<f64> {
        let energy = self.energy[beat];
        (energy > 0.0)
            .then(|| (self.moment[beat] / energy - BURST_LEN as f64 / 2.0) / RATE * 1000.0)
    }

    fn observed(&self) -> impl Iterator<Item = (usize, f64)> + '_ {
        (0..BURST_BEATS).filter_map(|beat| self.error_ms(beat).map(|ms| (beat, ms)))
    }
}

/// Energy-weighted centre, in output samples, of the burst near `around`.
fn burst_center(output: &[f32], around: usize, half_window: usize) -> Option<f64> {
    let from = around.saturating_sub(half_window);
    let to = (around + half_window).min(output.len());
    let mut energy = 0.0;
    let mut moment = 0.0;
    for (i, &v) in output.get(from..to)?.iter().enumerate() {
        let energy_i = f64::from(v * v);
        energy += energy_i;
        moment += energy_i * (from + i) as f64;
    }
    (energy > 0.0).then(|| moment / energy)
}

/// Loads `wav` into a freshly prepared deck with 8192 frames buffered at frame 0.
fn load_wav(wav: &Path) -> (Deck, DeckAudio) {
    let (deck, mut audio) = Deck::new(1 << 16);
    audio.prepare(RATE, BLOCK);
    deck.load(wav).expect("fixture loads");
    assert!(pump_until_buffered(&deck, &mut audio, 8192, 0));
    (deck, audio)
}

/// Renders one block after the decoder has buffered enough to keep up.
fn render_block(deck: &Deck, audio: &mut DeckAudio, left: &mut [f32], right: &mut [f32]) {
    assert!(
        wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
            deck.buffered_frames() >= 4096
        }),
        "decoder fell behind"
    );
    audio.render_stereo(left, right);
}

fn position_error_ms(deck: &Deck) -> Option<f64> {
    let heard = deck.clock().heard()?;
    Some((deck.position_frames() as f64 - heard.frame).abs() / RATE * 1000.0)
}

#[test]
fn published_position_matches_rendered_audio_across_rates() {
    let fixture = TempDir::new("om_engine");
    let wav = fixture.file("bursts.wav");
    write_burst_track(&wav);
    for keylock in [false, true] {
        for rate in [0.6, 0.9, 1.0, 1.25, 1.6] {
            let (deck, mut audio) = load_wav(&wav);
            let (mut l, mut r) = ([0.0_f32; BLOCK], [0.0_f32; BLOCK]);
            deck.set_keylock(keylock);
            deck.set_rate(rate);
            deck.play();
            let mut bursts = BurstErrors::default();
            let mut worst_clock = 0.0_f64;
            for _ in 0..300 {
                render_block(&deck, &mut audio, &mut l, &mut r);
                bursts.add_block(deck.position_frames(), rate, &l);
                if let Some(ms) = position_error_ms(&deck) {
                    worst_clock = worst_clock.max(ms);
                }
            }
            // Skip beat 0 (priming) and the last observed burst (may be cut off).
            let checked: Vec<(usize, f64)> =
                bursts.observed().filter(|(beat, _)| *beat > 0).collect();
            assert!(
                checked.len() >= 4,
                "keylock {keylock} rate {rate}: only saw {checked:?}"
            );
            let worst_audio = checked[..checked.len() - 1]
                .iter()
                .map(|(_, ms)| ms.abs())
                .fold(0.0_f64, f64::max);
            println!(
                "keylock {keylock} rate {rate}: rendered bursts off by {worst_audio:.3} ms, \
                 clock {worst_clock:.3} ms; {:?}",
                &checked[..checked.len() - 1]
            );
            assert!(
                worst_audio < AUDIO_TOLERANCE_MS,
                "keylock {keylock} rate {rate}: rendered bursts off by {worst_audio} ms"
            );
            assert!(
                worst_clock < POSITION_TOLERANCE_MS,
                "keylock {keylock} rate {rate}: clock off by {worst_clock} ms"
            );
        }
    }
}

#[test]
fn published_position_matches_the_heard_frame_across_rates() {
    let fixture = TempDir::new("om_engine");
    let wav = fixture.file("long.wav");
    write_long_tone(&wav);
    for keylock in [false, true] {
        for rate in [0.6, 0.9, 1.0, 1.25, 1.6] {
            let (deck, mut audio) = load_wav(&wav);
            let (mut l, mut r) = ([0.0_f32; BLOCK], [0.0_f32; BLOCK]);
            deck.set_keylock(keylock);
            deck.set_rate(rate);
            deck.play();
            let mut worst = 0.0_f64;
            for _ in 0..150 {
                render_block(&deck, &mut audio, &mut l, &mut r);
                if let Some(ms) = position_error_ms(&deck) {
                    worst = worst.max(ms);
                }
            }
            println!("keylock {keylock} rate {rate}: position off by {worst:.3} ms");
            assert!(
                worst < POSITION_TOLERANCE_MS,
                "keylock {keylock} rate {rate}: {worst} ms"
            );
        }
    }
}

#[test]
fn published_position_tracks_the_heard_frame_over_loops_and_seeks() {
    let fixture = TempDir::new("om_engine");
    let wav = fixture.file("bursts.wav");
    write_burst_track(&wav);
    for keylock in [false, true] {
        for rate in [0.9, 1.25] {
            let (start, end) = (40_000, 73_075);
            let (deck, mut audio) = load_wav(&wav);
            deck.set_keylock(keylock);
            deck.set_rate(rate);
            deck.seek(start);
            assert!(pump_until_buffered(&deck, &mut audio, 4096, start));
            assert!(deck.set_loop(Loop { start, end }));
            assert!(wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
                deck.is_loop_prefetched()
            }));
            deck.play();
            let (mut l, mut r) = ([0.0_f32; BLOCK], [0.0_f32; BLOCK]);
            // Let key-lock priming finish before measuring.
            for _ in 0..30 {
                render_block(&deck, &mut audio, &mut l, &mut r);
            }
            let mut last = deck.position_frames();
            let mut wraps = 0;
            let mut worst = 0.0_f64;
            let mut bursts = BurstErrors::default();
            let expected = BLOCK as f64 * rate;
            for b in 0..350 {
                render_block(&deck, &mut audio, &mut l, &mut r);
                let pos = deck.position_frames();
                wraps += usize::from(pos < last);
                // A block that spans a loop wrap cannot be mapped back linearly; its gap is silent.
                if pos >= last && (pos - last) as f64 > expected * 0.5 {
                    bursts.add_block(pos, rate, &l);
                }
                last = pos;
                assert!(
                    (start..end).contains(&pos),
                    "keylock {keylock} rate {rate} block {b}: position {pos} outside loop"
                );
                let ms = position_error_ms(&deck).expect("loop block publishes heard clock");
                worst = worst.max(ms);
            }
            assert!(wraps >= 2, "keylock {keylock} rate {rate}: {wraps} wraps");
            assert!(
                worst < POSITION_TOLERANCE_MS,
                "loop keylock {keylock} rate {rate}: {worst} ms"
            );
            for beat in 4..=6 {
                let ms = bursts.error_ms(beat).unwrap_or_else(|| {
                    panic!("keylock {keylock} rate {rate}: no burst energy at beat {beat}")
                });
                assert!(
                    ms.abs() < AUDIO_TOLERANCE_MS,
                    "loop keylock {keylock} rate {rate}: beat {beat} off by {ms} ms"
                );
            }

            let target = 145_000;
            deck.seek(target);
            assert!(!deck.is_looping());
            // Service the seek handshake; this may drain the stale ring and render one silent block.
            assert!(
                wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
                    render_block(&deck, &mut audio, &mut l, &mut r);
                    deck.handshake_settled()
                }),
                "keylock {keylock} rate {rate}: seek handshake did not settle"
            );
            // The first block after the handshake is already at the target.
            render_block(&deck, &mut audio, &mut l, &mut r);
            let pos = deck.position_frames();
            assert!(
                pos >= target && (pos - target) as f64 <= 4.0 * BLOCK as f64 * rate.max(1.0),
                "keylock {keylock} rate {rate}: position {pos} is not at {target}"
            );
            let ms = position_error_ms(&deck).expect("seek block publishes heard clock");
            assert!(
                ms < POSITION_TOLERANCE_MS,
                "seek keylock {keylock} rate {rate}: {ms} ms"
            );
            let mut after = BurstErrors::default();
            let mut after_clock = 0.0_f64;
            for b in 0..140 {
                render_block(&deck, &mut audio, &mut l, &mut r);
                let pos = deck.position_frames();
                let ms = position_error_ms(&deck).expect("post-seek block publishes heard clock");
                after_clock = after_clock.max(ms);
                if b >= 10 {
                    after.add_block(pos, rate, &l);
                }
            }
            assert!(
                after_clock < POSITION_TOLERANCE_MS,
                "after seek keylock {keylock} rate {rate}: {after_clock} ms"
            );
            let beat = 14; // 154_350, the first burst after the seek target
            let ms = after
                .error_ms(beat)
                .unwrap_or_else(|| panic!("keylock {keylock} rate {rate}: no post-seek burst"));
            assert!(
                ms.abs() < AUDIO_TOLERANCE_MS,
                "seek keylock {keylock} rate {rate}: post-seek burst off by {ms} ms"
            );
        }
    }
}

#[test]
fn toggling_keylock_while_playing_does_not_jump_the_position() {
    let fixture = TempDir::new("om_engine");
    let wav = fixture.file("long.wav");
    write_long_tone(&wav);
    for rate in [1.0, 1.1] {
        let (deck, mut audio) = load_wav(&wav);
        deck.set_rate(rate);
        deck.play();
        let (mut l, mut r) = ([0.0_f32; BLOCK], [0.0_f32; BLOCK]);
        let mut last = deck.position_frames();
        let mut worst_position = 0.0_f64;
        let mut worst_advance = 0.0_f64;
        let mut worst_block = 0;
        for b in 0..260 {
            if b == 60 {
                deck.set_keylock(true);
            }
            if b == 200 {
                deck.set_keylock(false);
            }
            render_block(&deck, &mut audio, &mut l, &mut r);
            let pos = deck.position_frames();
            if let Some(ms) = position_error_ms(&deck) {
                worst_position = worst_position.max(ms);
            }
            if b > 0 {
                let expected = BLOCK as f64 * rate;
                let advance_ms = ((pos - last) as f64 - expected).abs() / RATE * 1000.0;
                if advance_ms > worst_advance {
                    worst_advance = advance_ms;
                    worst_block = b;
                }
            }
            last = pos;
        }
        println!(
            "toggle at rate {rate}: position off by {worst_position:.3} ms, \
             advance by {worst_advance:.3} ms at block {worst_block}"
        );
        assert!(
            worst_position < POSITION_TOLERANCE_MS,
            "rate {rate}: position off by {worst_position} ms"
        );
        assert!(
            worst_advance < TOGGLE_TOLERANCE_MS,
            "rate {rate}: position jumped by {worst_advance} ms at block {worst_block}"
        );
        assert_eq!(deck.underrun_count(), 0);
    }
}

#[test]
fn hotcue_set_while_playing_keylocked_lands_on_the_heard_frame() {
    let fixture = TempDir::new("om_engine");
    let wav = fixture.file("long.wav");
    write_long_tone(&wav);
    for keylock in [false, true] {
        let (deck, mut audio) = load_wav(&wav);
        deck.set_keylock(keylock);
        deck.set_rate(1.1);
        deck.play();
        let (mut l, mut r) = ([0.0_f32; BLOCK], [0.0_f32; BLOCK]);
        for _ in 0..100 {
            render_block(&deck, &mut audio, &mut l, &mut r);
        }
        let heard = deck.clock().heard().expect("the deck is playing");
        deck.trigger_hotcue(0);
        let cue = deck.hotcue(0).expect("empty cue is stored at the playhead");
        let error_ms = (cue as f64 - heard.frame).abs() / RATE * 1000.0;
        assert!(
            error_ms < POSITION_TOLERANCE_MS,
            "keylock {keylock}: cue {cue} off heard {} by {error_ms} ms",
            heard.frame
        );
    }
}

#[test]
fn sync_lines_up_a_keylocked_deck_with_a_plain_one() {
    let fixture = TempDir::new("om_engine");
    let wav = fixture.file("bursts.wav");
    write_burst_track(&wav);
    let (leader, mut leader_audio) = load_wav(&wav);
    let (follower, mut follower_audio) = load_wav(&wav);
    let sync = Sync::new(2);
    let grid = Arc::new(FixedTempoGrid::new(174.0, RATE, 0));
    for (d, deck) in [(0, &leader), (1, &follower)] {
        sync.watch(d, deck.touches());
        sync.set_grid(d, Some(grid.clone()));
    }
    sync.set_leader(Some(0));
    sync.set_enabled(1, true);
    follower.set_keylock(true);
    leader.play();
    follower.play();
    let (mut l0, mut r0) = ([0.0_f32; BLOCK], [0.0_f32; BLOCK]);
    let (mut l1, mut r1) = ([0.0_f32; BLOCK], [0.0_f32; BLOCK]);
    let mut leader_audio_out = Vec::with_capacity(400 * BLOCK);
    let mut follower_audio_out = Vec::with_capacity(400 * BLOCK);
    for b in 0..400 {
        render_block(&leader, &mut leader_audio, &mut l0, &mut r0);
        leader_audio_out.extend_from_slice(&l0);
        render_block(&follower, &mut follower_audio, &mut l1, &mut r1);
        follower_audio_out.extend_from_slice(&l1);
        if (b + 1) % 8 == 0 {
            sync.advance(8.0 * BLOCK as f64 / RATE);
            sync.apply(&[Some(&leader), Some(&follower)]);
        }
    }
    let mut worst = 0.0_f64;
    let mut last = (0.0_f64, 0.0_f64);
    for beat in 1..=8 {
        let around = beat * BURST_BEAT + BURST_LEN / 2;
        let leader_center = burst_center(&leader_audio_out, around, 4096)
            .unwrap_or_else(|| panic!("leader burst missing at beat {beat}"));
        let follower_center = burst_center(&follower_audio_out, around, 4096)
            .unwrap_or_else(|| panic!("follower burst missing at beat {beat}"));
        let ms = (follower_center - leader_center) / RATE * 1000.0;
        worst = worst.max(ms.abs());
        last = (leader_center, follower_center);
    }
    println!("sync: rendered bursts off by up to {worst:.3} ms, last {last:?}");
    assert!(
        worst < AUDIO_TOLERANCE_MS,
        "key-locked follower's rendered audio ran {worst} ms off the leader"
    );
    assert!(sync.is_enabled(1));
    assert_eq!(sync.leader(), Some(0));
}

const QUIET: f32 = 0.05;
const JUMP_TARGET: i64 = 150_000;

/// A loud tone up to 100,000 frames, then a quiet one, so audio from before a jump stands out.
fn write_loud_then_quiet(path: &Path) {
    let mut samples = stereo_sine(TONE_HZ, 0.5, RATE, 100_000);
    samples.extend(stereo_sine(TONE_HZ, QUIET, RATE, 100_000));
    write_float_wav(path, 2, RATE as u32, &samples);
}

fn write_quiet(path: &Path) {
    let samples = stereo_sine(TONE_HZ, QUIET, RATE, LONG_FRAMES);
    write_float_wav(path, 2, RATE as u32, &samples);
}

/// Plays the loud section with key lock settled, applies `jump`, and returns the peak of every
/// block rendered once the decoder has answered.
fn block_peaks_after_jump(fixture: &TempDir, jump: impl FnOnce(&Deck)) -> Vec<f32> {
    let wav = fixture.file("loud-then-quiet.wav");
    write_loud_then_quiet(&wav);
    let (deck, mut audio) = load_wav(&wav);
    let (mut l, mut r) = ([0.0_f32; BLOCK], [0.0_f32; BLOCK]);
    deck.set_keylock(true);
    deck.set_rate(1.1);
    deck.play();
    for _ in 0..80 {
        render_block(&deck, &mut audio, &mut l, &mut r);
    }
    assert!(l.iter().any(|v| v.abs() > 0.4), "the loud section plays");
    jump(&deck);
    deck.play(); // a load or a cue jump may have paused it
    assert!(wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
        audio.render_stereo(&mut l, &mut r);
        deck.handshake_settled()
    }));
    let peak = |block: &[f32]| block.iter().fold(0.0_f32, |p, v| p.max(v.abs()));
    let mut peaks = Vec::new();
    for _ in 0..80 {
        render_block(&deck, &mut audio, &mut l, &mut r);
        peaks.push(peak(&l));
    }
    peaks
}

fn assert_only_quiet_audio(peaks: &[f32], what: &str) {
    for (block, &peak) in peaks.iter().enumerate() {
        assert!(
            peak < 2.0 * QUIET,
            "{what}: old audio in block {block}, {peak}"
        );
        assert!(peak > 0.5 * QUIET, "{what}: gap in block {block}, {peak}");
    }
}

#[test]
fn keylocked_seek_plays_only_the_new_position() {
    let fixture = TempDir::new("om_engine");
    let peaks = block_peaks_after_jump(&fixture, |deck| deck.seek(JUMP_TARGET));
    assert_only_quiet_audio(&peaks, "seek");
}

#[test]
fn keylocked_load_plays_nothing_of_the_previous_track() {
    let fixture = TempDir::new("om_engine");
    let next = fixture.file("quiet.wav");
    write_quiet(&next);
    let peaks = block_peaks_after_jump(&fixture, |deck| deck.load(&next).expect("loads"));
    assert_only_quiet_audio(&peaks, "load");
}
