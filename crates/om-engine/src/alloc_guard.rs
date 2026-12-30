//! Allocation guard for the audio-thread render paths (debug builds only). The global allocator
//! panics on any heap allocation made while an `assert_no_alloc` scope is active on the current
//! thread, so the mixer and deck render loops are proven allocation-free without touching them.

use crate::deck::Deck;
use crate::mixer::{ChannelInput, Mixer};
use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use om_testing::wait::{wait_until, DEFAULT_POLL};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

const BLOCK: usize = 256;
const BLOCKS: usize = 200;
const RATE: f64 = 44_100.0;

#[test]
fn mixer_and_deck_render_paths_do_not_allocate() {
    let fixture = om_testing::fs::TempDir::new("om_engine");
    let wav = fixture.file("long.wav");
    let frames = BLOCK * BLOCKS + 4096;
    let mut samples = Vec::with_capacity(frames * 2);
    for n in 0..frames {
        let v = (n % 1000) as f32 / 1000.0;
        samples.push(v);
        samples.push(-v);
    }
    om_testing::wav::write_float_wav(&wav, 2, 44_100, &samples);

    let (mut mixer, control) = Mixer::new(2);
    mixer.prepare(RATE, BLOCK);
    // A killed band and a sum over full scale, so the kill and the limiter both work.
    control.set_eq(0, 0, -48.0);
    control.set_trim(0, 4.0);
    let (deck, mut audio) = Deck::new(1 << 16);
    audio.prepare(RATE, BLOCK);
    deck.load(&wav).expect("fixture loads");
    assert!(
        crate::deck::tests::pump_until_buffered(&deck, &mut audio, BLOCK * 4, 0),
        "decoder did not buffer in time"
    );
    deck.play();

    let mut dl = [0.0_f32; BLOCK];
    let mut dr = [0.0_f32; BLOCK];
    let mut ml = [0.0_f32; BLOCK];
    let mut mr = [0.0_f32; BLOCK];
    let mut cl = [0.0_f32; BLOCK];
    let mut cr = [0.0_f32; BLOCK];
    let mut audible_blocks = 0_usize;

    // Each block waits (unguarded) until the decoder has buffered a block, then the deck and the
    // mixer render paths run inside assert_no_alloc. Every block carries real audio.
    for _ in 0..BLOCKS {
        assert!(
            wait_until(std::time::Duration::from_secs(10), DEFAULT_POLL, || deck
                .buffered_frames()
                >= BLOCK),
            "decoder stalled"
        );
        assert_no_alloc(|| audio.render_stereo(&mut dl, &mut dr));
        assert_no_alloc(|| {
            let inputs = [ChannelInput {
                left: Some(&dl),
                right: Some(&dr),
            }];
            mixer.process(&inputs, &mut ml, &mut mr, &mut cl, &mut cr);
        });
        if ml.iter().any(|&v| v != 0.0) {
            audible_blocks += 1;
        }
    }
    assert_eq!(
        audible_blocks, BLOCKS,
        "every block should carry deck audio"
    );
}

#[test]
fn loop_playback_does_not_allocate() {
    use crate::quantizer::Loop;
    let fixture = om_testing::fs::TempDir::new("om_engine");
    let wav = fixture.file("loop.wav");
    let frames = BLOCK * BLOCKS + 4096;
    let mut samples = Vec::with_capacity(frames * 2);
    for n in 0..frames {
        let v = (n % 1000) as f32 / 1000.0;
        samples.push(v);
        samples.push(-v);
    }
    om_testing::wav::write_float_wav(&wav, 2, 44_100, &samples);

    let (mut mixer, _control) = Mixer::new(2);
    mixer.prepare(RATE, BLOCK);
    let (deck, mut audio) = Deck::new(1 << 16);
    audio.prepare(RATE, BLOCK);
    deck.load(&wav).expect("fixture loads");
    assert!(
        crate::deck::tests::pump_until_buffered(&deck, &mut audio, BLOCK * 4, 0),
        "decoder did not buffer in time"
    );
    assert!(deck.set_loop(Loop {
        start: 1024,
        end: 5120
    }));
    assert!(
        wait_until(std::time::Duration::from_secs(10), DEFAULT_POLL, || deck
            .is_loop_prefetched()),
        "loop start was not prefetched"
    );
    deck.play();

    let mut dl = [0.0_f32; BLOCK];
    let mut dr = [0.0_f32; BLOCK];
    let mut ml = [0.0_f32; BLOCK];
    let mut mr = [0.0_f32; BLOCK];
    let mut cl = [0.0_f32; BLOCK];
    let mut cr = [0.0_f32; BLOCK];
    let mut audible_blocks = 0_usize;

    // Playing a loop wraps every 4096 frames, so several wraps happen inside the guarded blocks.
    // The loop start is prefetched, so the wraps take the slot path (no ring waits here).
    for _ in 0..BLOCKS {
        assert_no_alloc(|| audio.render_stereo(&mut dl, &mut dr));
        assert_no_alloc(|| {
            let inputs = [ChannelInput {
                left: Some(&dl),
                right: Some(&dr),
            }];
            mixer.process(&inputs, &mut ml, &mut mr, &mut cl, &mut cr);
        });
        if ml.iter().any(|&v| v != 0.0) {
            audible_blocks += 1;
        }
    }
    assert!(deck.is_looping());
    assert_eq!(
        audible_blocks, BLOCKS,
        "every block should carry loop audio"
    );
}

#[test]
fn keylock_playback_does_not_allocate() {
    // Rubber Band's own allocations are invisible here: this allocator only sees Rust allocations.
    // The Rust side of the stretcher (pointer arrays, tee and sink buffers, lookahead and history
    // rings) is preallocated in `prepare`, so the guarded render should not allocate.
    let fixture = om_testing::fs::TempDir::new("om_engine");
    let wav = fixture.file("keylock.wav");
    // Rate 1.1 consumes more source than the output blocks, so the track must be longer.
    let frames = BLOCK * BLOCKS * 2 + 4096;
    let mut samples = Vec::with_capacity(frames * 2);
    for n in 0..frames {
        let v = (n % 1000) as f32 / 1000.0;
        samples.push(v);
        samples.push(-v);
    }
    om_testing::wav::write_float_wav(&wav, 2, 44_100, &samples);

    let (mut mixer, _control) = Mixer::new(2);
    mixer.prepare(RATE, BLOCK);
    let (deck, mut audio) = Deck::new(1 << 16);
    audio.prepare(RATE, BLOCK);
    deck.load(&wav).expect("fixture loads");
    assert!(
        crate::deck::tests::pump_until_buffered(&deck, &mut audio, BLOCK * 4, 0),
        "decoder did not buffer in time"
    );
    deck.set_keylock(true);
    deck.set_rate(1.1);
    deck.play();

    let mut dl = [0.0_f32; BLOCK];
    let mut dr = [0.0_f32; BLOCK];
    let mut ml = [0.0_f32; BLOCK];
    let mut mr = [0.0_f32; BLOCK];
    let mut cl = [0.0_f32; BLOCK];
    let mut cr = [0.0_f32; BLOCK];
    let mut audible_blocks = 0_usize;

    // Priming runs inside the first guarded blocks; the stretcher then takes over.
    for _ in 0..BLOCKS {
        assert!(
            wait_until(std::time::Duration::from_secs(10), DEFAULT_POLL, || deck
                .buffered_frames()
                >= BLOCK * 2),
            "decoder stalled"
        );
        assert_no_alloc(|| audio.render_stereo(&mut dl, &mut dr));
        assert_no_alloc(|| {
            let inputs = [ChannelInput {
                left: Some(&dl),
                right: Some(&dr),
            }];
            mixer.process(&inputs, &mut ml, &mut mr, &mut cl, &mut cr);
        });
        if ml.iter().any(|&v| v != 0.0) {
            audible_blocks += 1;
        }
    }
    assert!(deck.is_keylock());
    assert_eq!(
        audible_blocks, BLOCKS,
        "every block should carry keylocked deck audio"
    );
}

/// A seek resets and primes the stretcher again on the audio thread.
#[test]
fn keylocked_seek_does_not_allocate() {
    let fixture = om_testing::fs::TempDir::new("om_engine");
    let wav = fixture.file("seek.wav");
    let samples = vec![0.25_f32; 2 * 100_000];
    om_testing::wav::write_float_wav(&wav, 2, 44_100, &samples);
    let (deck, mut audio) = Deck::new(1 << 16);
    audio.prepare(RATE, BLOCK);
    deck.load(&wav).expect("fixture loads");
    assert!(crate::deck::tests::pump_until_buffered(
        &deck,
        &mut audio,
        BLOCK * 4,
        0
    ));
    deck.set_keylock(true);
    deck.set_rate(1.1);
    deck.play();
    let (mut l, mut r) = ([0.0_f32; BLOCK], [0.0_f32; BLOCK]);
    let mut render = || assert_no_alloc(|| audio.render_stereo(&mut l, &mut r));
    let buffered = || {
        wait_until(std::time::Duration::from_secs(10), DEFAULT_POLL, || {
            deck.buffered_frames() >= BLOCK * 2
        })
    };
    for _ in 0..40 {
        assert!(buffered(), "decoder stalled");
        render();
    }
    deck.seek(50_000);
    assert!(wait_until(
        std::time::Duration::from_secs(10),
        DEFAULT_POLL,
        || {
            render();
            deck.handshake_settled()
        }
    ));
    for _ in 0..40 {
        assert!(buffered(), "decoder stalled");
        render();
    }
    assert!(deck.position_frames() > 50_000);
}

#[test]
fn dj_engine_process_does_not_allocate_with_two_decks_loop_fx_and_keylock() {
    use crate::callback::AudioCallback;
    use crate::dj_engine::DjEngine;
    use crate::quantizer::Loop;
    use om_core::ParameterTarget;

    let fixture = om_testing::fs::TempDir::new("om_engine");
    let wav = fixture.file("engine.wav");
    // Keylock at rate 1.1 consumes more source than the output, so the track is longer than the run.
    let frames = BLOCK * BLOCKS * 2 + 4096;
    let mut samples = Vec::with_capacity(frames * 2);
    for n in 0..frames {
        let v = (n % 1000) as f32 / 1000.0;
        samples.push(v);
        samples.push(-v);
    }
    om_testing::wav::write_float_wav(&wav, 2, 44_100, &samples);

    let (engine, mut audio) = DjEngine::new(2);
    audio.prepare(RATE, BLOCK);
    for d in 0..2 {
        engine.deck(d).load(&wav).expect("fixture loads");
    }

    // Unguarded pump: the decoders fill the rings and the loop prefetch before the guarded run.
    let mut pump = [[0.0_f32; BLOCK]; 4];
    let [p0, p1, p2, p3] = &mut pump;
    let mut outs: [&mut [f32]; 4] = [p0, p1, p2, p3];
    for d in 0..2 {
        assert!(
            wait_until(std::time::Duration::from_secs(10), DEFAULT_POLL, || {
                audio.process(&[], &mut outs);
                engine.deck(d).buffered_frames() >= BLOCK * 4
            }),
            "decoder {d} did not buffer in time"
        );
    }
    assert!(engine.deck(0).set_loop(Loop {
        start: 1024,
        end: 5120
    }));
    assert!(
        wait_until(std::time::Duration::from_secs(10), DEFAULT_POLL, || engine
            .deck(0)
            .is_loop_prefetched()),
        "loop start was not prefetched"
    );
    engine.deck(0).set_keylock(true);
    engine.deck(1).set_keylock(true);
    engine.deck(1).set_rate(1.1);
    // FX on master and both channels, faders up.
    for id in ["master.fx0.mix", "ch0.fx1.mix", "ch1.fx2.mix"] {
        assert!(engine.fx().set_parameter(id, 0.5));
    }
    for id in ["master.fx0.enable", "ch0.fx1.enable", "ch1.fx2.enable"] {
        assert!(engine.fx().set_parameter(id, 1.0));
    }
    engine.mixer().set_fader(0, 1.0);
    engine.mixer().set_fader(1, 1.0);
    engine.deck(0).play();
    engine.deck(1).play();

    let mut audible_blocks = 0_usize;
    for _ in 0..BLOCKS {
        for d in 0..2 {
            assert!(
                wait_until(std::time::Duration::from_secs(10), DEFAULT_POLL, || engine
                    .deck(d)
                    .buffered_frames()
                    >= BLOCK * 2),
                "decoder {d} stalled"
            );
        }
        let [a, b, c, d] = &mut pump;
        let mut outs: [&mut [f32]; 4] = [a, b, c, d];
        assert_no_alloc(|| audio.process(&[], &mut outs));
        if outs[0].iter().any(|&v| v != 0.0) {
            audible_blocks += 1;
        }
    }
    assert!(engine.deck(0).is_looping());
    assert_eq!(
        audible_blocks, BLOCKS,
        "every block should carry master audio"
    );
}

/// Live control changes between blocks, as a performer makes them: the master deck's rate moves
/// every block (so key-lock re-ratios every block), the sync timer nudges the follower's rate,
/// and FX parameters move. Only `audio.process` runs under the guard.
///
/// What the guard can and cannot see: it fails on any Rust allocation made while the guard is
/// active. Allocations made inside Rubber Band (its own `new`/`malloc` calls) bypass the Rust global
/// allocator, so they are not counted here, and neither is the CPU cost Rubber Band spends
/// re-planning when its ratio changes. See `deck/playback/keylock.rs`.
#[test]
fn keylock_with_live_rate_sync_and_fx_changes_does_not_allocate() {
    use crate::callback::AudioCallback;
    use crate::dj_engine::DjEngine;
    use crate::grid::FixedTempoGrid;
    use om_core::ParameterTarget;
    use std::sync::Arc;

    let fixture = om_testing::fs::TempDir::new("om_engine");
    let wav = fixture.file("live.wav");
    // Rates stay within 0.9..1.1, so the track is longer than the run at the slowest rate.
    let frames = BLOCK * BLOCKS * 2 + 4096;
    let mut samples = Vec::with_capacity(frames * 2);
    for n in 0..frames {
        let v = (n % 1000) as f32 / 1000.0;
        samples.push(v);
        samples.push(-v);
    }
    om_testing::wav::write_float_wav(&wav, 2, 44_100, &samples);

    let (engine, mut audio) = DjEngine::new(2);
    audio.prepare(RATE, BLOCK);
    for d in 0..2 {
        engine.deck(d).load(&wav).expect("fixture loads");
        engine.deck(d).set_keylock(true);
        engine.set_grid(d, Some(Arc::new(FixedTempoGrid::new(120.0, RATE, 0))));
    }
    engine.sync().set_leader(Some(0));
    engine.sync().set_enabled(1, true);
    engine.mixer().set_fader(0, 1.0);
    engine.mixer().set_fader(1, 1.0);
    for id in ["master.fx0.enable", "ch0.fx1.enable", "ch1.fx2.enable"] {
        assert!(engine.fx().set_parameter(id, 1.0));
    }

    let mut pump = [[0.0_f32; BLOCK]; 4];
    // Unguarded pump: decoders fill their rings and the keylock primes before the guarded run.
    for d in 0..2 {
        assert!(
            wait_until(std::time::Duration::from_secs(10), DEFAULT_POLL, || {
                let [p0, p1, p2, p3] = &mut pump;
                let mut outs: [&mut [f32]; 4] = [p0, p1, p2, p3];
                audio.process(&[], &mut outs);
                engine.deck(d).buffered_frames() >= BLOCK * 4
            }),
            "decoder {d} did not buffer in time"
        );
    }
    engine.deck(0).play();
    engine.deck(1).play();

    let mut audible_blocks = 0_usize;
    for block in 0..BLOCKS {
        let t = block as f64;
        // Control-thread work between blocks.
        engine.deck(0).set_rate(1.0 + 0.1 * (t * 0.113).sin());
        engine.update_control(BLOCK as f64 / RATE);
        engine
            .fx()
            .set_parameter("ch0.fx1.mix", 0.5 + 0.4 * (t * 0.07).sin());
        engine
            .fx()
            .set_parameter("master.fx0.mix", 0.5 + 0.4 * (t * 0.05).cos());
        for d in 0..2 {
            assert!(
                wait_until(std::time::Duration::from_secs(10), DEFAULT_POLL, || engine
                    .deck(d)
                    .buffered_frames()
                    >= BLOCK * 2),
                "decoder {d} stalled"
            );
        }
        let [a, b, c, d] = &mut pump;
        let mut outs: [&mut [f32]; 4] = [a, b, c, d];
        assert_no_alloc(|| audio.process(&[], &mut outs));
        if outs[0].iter().any(|&v| v != 0.0) {
            audible_blocks += 1;
        }
    }
    assert!(engine.deck(0).is_keylock() && engine.deck(1).is_keylock());
    assert_eq!(
        audible_blocks, BLOCKS,
        "every block should carry master audio"
    );
}

/// Stem mode under the guard: deck 0 plays from stems inside a loop with key-lock on, deck 1 is a
/// plain key-locked deck, FX are on, and the stem gains, mutes and filters move every block. The
/// 8-to-2 mix, the per-stem filters and the smoothers all run inside `assert_no_alloc`.
#[test]
fn dj_engine_process_does_not_allocate_in_stem_mode_with_live_stem_changes() {
    use crate::callback::AudioCallback;
    use crate::deck::tests::stems::write_stem_set;
    use crate::dj_engine::DjEngine;
    use crate::quantizer::Loop;
    use om_core::{ParameterRouter, ParameterTarget};

    let fixture = om_testing::fs::TempDir::new("om_engine");
    // Key-lock at rate 1.1 on deck 1 reads more source than it outputs, so the set is long.
    write_stem_set(fixture.path(), BLOCK * BLOCKS * 2 + 4096);

    let (engine, mut audio) = DjEngine::new(2);
    audio.prepare(RATE, BLOCK);
    let router = ParameterRouter::new();
    engine.register(&router);
    for d in 0..2 {
        engine
            .deck(d)
            .load(&fixture.file("main.wav"))
            .expect("fixture loads");
    }
    engine
        .deck(0)
        .load_stems(fixture.path())
        .expect("stems load");

    // Unguarded pump: handshakes land, rings fill, and the loop start is prefetched in stem form.
    let mut pump = [[0.0_f32; BLOCK]; 4];
    for d in 0..2 {
        assert!(
            wait_until(std::time::Duration::from_secs(10), DEFAULT_POLL, || {
                let [p0, p1, p2, p3] = &mut pump;
                let mut outs: [&mut [f32]; 4] = [p0, p1, p2, p3];
                audio.process(&[], &mut outs);
                engine.deck(d).buffered_frames() >= BLOCK * 4
            }),
            "decoder {d} did not buffer in time"
        );
    }
    assert!(engine.deck(0).set_loop(Loop {
        start: 1024,
        end: 5120
    }));
    assert!(
        wait_until(std::time::Duration::from_secs(10), DEFAULT_POLL, || engine
            .deck(0)
            .is_loop_prefetched()),
        "loop start was not prefetched"
    );
    engine.deck(0).set_keylock(true);
    engine.deck(1).set_keylock(true);
    engine.deck(1).set_rate(1.1);
    for id in ["master.fx0.mix", "ch0.fx1.mix", "ch1.fx2.mix"] {
        assert!(engine.fx().set_parameter(id, 0.5));
    }
    for id in ["master.fx0.enable", "ch0.fx1.enable", "ch1.fx2.enable"] {
        assert!(engine.fx().set_parameter(id, 1.0));
    }
    engine.mixer().set_fader(0, 1.0);
    engine.mixer().set_fader(1, 1.0);
    engine.deck(0).play();
    engine.deck(1).play();

    let mut audible_blocks = 0_usize;
    for block in 0..BLOCKS {
        // Control-thread work between blocks: every stem parameter moves.
        let t = block as f64;
        for stem in 0..4 {
            let phase = t * 0.11 + stem as f64;
            assert!(
                router.set_parameter(&format!("stem.0.{stem}.volume"), 0.75 + 0.7 * phase.sin())
            );
            assert!(router.set_parameter(
                &format!("stem.0.{stem}.mute"),
                f64::from((block / 7 + stem) % 3 == 0)
            ));
            assert!(router.set_parameter(&format!("stem.0.{stem}.filter"), (phase * 0.7).sin()));
        }
        for d in 0..2 {
            assert!(
                wait_until(std::time::Duration::from_secs(10), DEFAULT_POLL, || engine
                    .deck(d)
                    .buffered_frames()
                    >= BLOCK * 2),
                "decoder {d} stalled"
            );
        }
        let [a, b, c, d] = &mut pump;
        let mut outs: [&mut [f32]; 4] = [a, b, c, d];
        assert_no_alloc(|| audio.process(&[], &mut outs));
        assert!(outs[0].iter().all(|v| v.is_finite()));
        if outs[0].iter().any(|&v| v != 0.0) {
            audible_blocks += 1;
        }
    }
    assert!(engine.deck(0).is_looping() && engine.deck(0).has_stems());
    assert_eq!(
        audible_blocks, BLOCKS,
        "every block should carry master audio"
    );
}

/// Live stem mode under the guard (metric M6): deck 0 plays live stems inside a loop with
/// key-lock on while separated segments arrive between blocks, so the decoder refills the loop's
/// fallback prefetch slot and the audio thread moves to it on a wrap; deck 1 is plain and
/// key-locked at another rate, FX are on and the stem controls move every block.
#[test]
fn dj_engine_process_does_not_allocate_with_a_live_stem_deck() {
    use crate::callback::AudioCallback;
    use crate::deck::tests::live_stems::{live_window, publish_segment, stem_set_mix, LIVE_FRAMES};
    use crate::deck::tests::stems::write_stem_set;
    use crate::dj_engine::DjEngine;
    use crate::quantizer::Loop;
    use om_core::{ParameterRouter, ParameterTarget};
    use std::time::Duration;

    let fixture = om_testing::fs::TempDir::new("om_engine_live");
    write_stem_set(fixture.path(), LIVE_FRAMES);
    let main = fixture.file("main.wav");
    let mix = stem_set_mix(LIVE_FRAMES);
    let (engine, mut audio) = DjEngine::new(2);
    audio.prepare(RATE, BLOCK);
    let router = ParameterRouter::new();
    engine.register(&router);
    for d in 0..2 {
        engine.deck(d).load(&main).expect("fixture loads");
    }
    let window = live_window(4);
    engine
        .deck(0)
        .load_live_stems(&main, window.clone())
        .expect("live stems load");
    engine.deck(0).seek(31_000);

    let mut pump = [[0.0_f32; BLOCK]; 4];
    let mut process = |audio: &mut crate::DjEngineAudio| {
        let [p0, p1, p2, p3] = &mut pump;
        let mut outs: [&mut [f32]; 4] = [p0, p1, p2, p3];
        audio.process(&[], &mut outs);
    };
    for (d, at) in [(0, 31_000), (1, 0)] {
        assert!(
            wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
                process(&mut audio);
                engine.deck(d).position_frames() == at
                    && engine.deck(d).buffered_frames() >= BLOCK * 4
            }),
            "decoder {d} did not buffer in time"
        );
    }
    // Set while no segment is ready, so the slot holds fallback frames.
    assert!(engine.deck(0).set_loop(Loop {
        start: 30_000,
        end: 34_096
    }));
    assert!(
        wait_until(Duration::from_secs(10), DEFAULT_POLL, || engine
            .deck(0)
            .is_loop_prefetched()),
        "loop start was not prefetched"
    );
    engine.deck(0).set_keylock(true);
    engine.deck(1).set_keylock(true);
    engine.deck(1).set_rate(1.1);
    for id in ["master.fx0.mix", "ch0.fx1.mix", "ch1.fx2.mix"] {
        assert!(engine.fx().set_parameter(id, 0.5));
    }
    for id in ["master.fx0.enable", "ch0.fx1.enable", "ch1.fx2.enable"] {
        assert!(engine.fx().set_parameter(id, 1.0));
    }
    engine.mixer().set_fader(0, 1.0);
    engine.mixer().set_fader(1, 1.0);
    engine.deck(0).play();
    engine.deck(1).play();

    let mut audible_blocks = 0_usize;
    for block in 0..BLOCKS {
        // Worker and control-thread work between blocks: segments arrive, stem controls move.
        if block == 20 {
            let before = engine.deck(0).published_prefetch_slot();
            publish_segment(&window, &mix, 1);
            assert!(
                wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
                    let now = engine.deck(0).published_prefetch_slot();
                    now.is_some() && now != before
                }),
                "the fallback loop slot was not refilled"
            );
        }
        if block == 60 {
            publish_segment(&window, &mix, 3);
        }
        if block == 120 {
            engine.deck(0).exit_loop();
        }
        let t = block as f64;
        for stem in 0..4 {
            let phase = t * 0.13 + stem as f64;
            assert!(
                router.set_parameter(&format!("stem.0.{stem}.volume"), 0.75 + 0.7 * phase.sin())
            );
            assert!(router.set_parameter(&format!("stem.0.{stem}.filter"), (phase * 0.7).sin()));
        }
        for d in 0..2 {
            assert!(
                wait_until(Duration::from_secs(10), DEFAULT_POLL, || engine
                    .deck(d)
                    .buffered_frames()
                    >= BLOCK * 2),
                "decoder {d} stalled"
            );
        }
        let [a, b, c, d] = &mut pump;
        let mut outs: [&mut [f32]; 4] = [a, b, c, d];
        assert_no_alloc(|| audio.process(&[], &mut outs));
        assert!(outs[0].iter().all(|v| v.is_finite()));
        if outs[0].iter().any(|&v| v != 0.0) {
            audible_blocks += 1;
        }
    }
    let status = engine.deck(0).live_stems();
    assert!(status.fallback_frames > 0, "{status:?}");
    assert_eq!(status.hard_switches, 0);
    assert_eq!(
        audible_blocks, BLOCKS,
        "every block should carry master audio"
    );
}

/// The sampler under the guard: two playing decks plus all 8 pads triggered every few blocks in
/// mixed modes, with live gain, pitch and mode changes, gate presses through the router and a pad
/// sample replaced mid-run. Only `audio.process` runs guarded; assigning runs on the control
/// side between blocks (it reclaims, nothing else does: the audio side must cope alone). A deallocation inside the
/// guard fails too, so a sample dropped on the audio thread would fail this test.
#[test]
fn dj_engine_process_does_not_allocate_with_decks_and_a_busy_sampler() {
    use crate::callback::AudioCallback;
    use crate::dj_engine::DjEngine;
    use crate::sampler::{PadMode, Sample};
    use om_core::{ParameterRouter, ParameterTarget};
    use std::sync::Arc;

    let fixture = om_testing::fs::TempDir::new("om_engine");
    let wav = fixture.file("engine.wav");
    let frames = BLOCK * BLOCKS + 4096;
    let mut samples = Vec::with_capacity(frames * 2);
    for n in 0..frames {
        let v = (n % 1000) as f32 / 2000.0;
        samples.push(v);
        samples.push(-v);
    }
    om_testing::wav::write_float_wav(&wav, 2, 44_100, &samples);

    let (engine, mut audio) = DjEngine::new(2);
    audio.prepare(RATE, BLOCK);
    let router = ParameterRouter::new();
    engine.register(&router);
    for d in 0..2 {
        engine.deck(d).load(&wav).expect("fixture loads");
    }
    let mut pump = [[0.0_f32; BLOCK]; 4];
    for d in 0..2 {
        assert!(
            wait_until(std::time::Duration::from_secs(10), DEFAULT_POLL, || {
                let [p0, p1, p2, p3] = &mut pump;
                let mut outs: [&mut [f32]; 4] = [p0, p1, p2, p3];
                audio.process(&[], &mut outs);
                engine.deck(d).buffered_frames() >= BLOCK * 4
            }),
            "decoder {d} did not buffer in time"
        );
    }
    engine.mixer().set_fader(0, 1.0);
    engine.mixer().set_fader(1, 1.0);
    engine.deck(0).play();
    engine.deck(1).play();

    let make = |len: usize, amp: f32| {
        let data: Vec<f32> = (0..len)
            .flat_map(|n| {
                let v = amp * ((n as f32) * 0.05).sin();
                [v, -v]
            })
            .collect();
        Arc::new(Sample::from_interleaved("tone", RATE, data).expect("sample"))
    };
    let sampler = engine.sampler();
    for pad in 0..8_u8 {
        sampler
            .assign(pad, make(2_000 + 3_000 * usize::from(pad), 0.2))
            .unwrap();
        sampler.set_mode(
            pad,
            [PadMode::OneShot, PadMode::Gate, PadMode::Loop][usize::from(pad) % 3],
        );
    }

    let mut audible_blocks = 0_usize;
    for block in 0..BLOCKS {
        // Control side between blocks.
        if block % 3 == 0 {
            for pad in 0..8_u8 {
                sampler.trigger(pad, 0.4 + 0.1 * f32::from(pad % 5));
            }
        }
        if block % 3 == 2 {
            for pad in 0..8_u8 {
                sampler.release(pad);
            }
        }
        if block % 25 == 24 {
            sampler.stop_all();
        }
        if block % 40 == 10 {
            // Replace a pad's sample while its voices play; the old one is freed below.
            sampler
                .assign((block / 40) as u8 % 8, make(5_000, 0.3))
                .unwrap();
        }
        let t = block as f32;
        for pad in 0..8_u8 {
            sampler.set_pitch(pad, 6.0 * (t * 0.07 + f32::from(pad)).sin());
            sampler.set_gain(pad, 0.8 + 0.2 * (t * 0.05).cos());
        }
        assert!(router.set_parameter("sampler.pad2.gate", f64::from(block % 4 < 2)));
        assert!(router.set_parameter("sampler.pad4.trigger", f64::from(block % 5 == 0)));
        for d in 0..2 {
            assert!(
                wait_until(std::time::Duration::from_secs(10), DEFAULT_POLL, || engine
                    .deck(d)
                    .buffered_frames()
                    >= BLOCK * 2),
                "decoder {d} stalled"
            );
        }
        let [a, b, c, d] = &mut pump;
        let mut outs: [&mut [f32]; 4] = [a, b, c, d];
        assert_no_alloc(|| audio.process(&[], &mut outs));
        assert!(outs[0].iter().all(|v| v.is_finite()));
        if outs[0].iter().any(|&v| v != 0.0) {
            audible_blocks += 1;
        }
    }
    assert_eq!(audible_blocks, BLOCKS);
    assert_eq!(engine.sampler().dropped_commands(), 0);
}

/// Recording on: `DjEngineAudio::process` pushes the master output into the recorder's ring for 200
/// blocks (a sampler tone sounding) without allocating or freeing. The writer thread, files and
/// start/stop are control-side and run outside the guard; the ring is large enough that nothing is
/// dropped, and the test also covers the ring-full path with the writer stalled.
#[test]
fn dj_engine_process_does_not_allocate_while_recording() {
    use crate::callback::AudioCallback;
    use crate::dj_engine::DjEngine;
    use crate::recorder::RecordSettings;
    use crate::sampler::Sample;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    let dir = tempfile::tempdir().unwrap();
    let (engine, mut audio) = DjEngine::new(2);
    audio.prepare(RATE, BLOCK);
    let tone: Vec<f32> = (0..BLOCK * 300)
        .flat_map(|n| {
            let v = 0.4 * ((n as f32) * 0.03).sin();
            [v, v]
        })
        .collect();
    engine
        .sampler()
        .assign(
            0,
            Arc::new(Sample::from_interleaved("t", RATE, tone).unwrap()),
        )
        .unwrap();
    engine.sampler().trigger(0, 1.0);

    let stall = Arc::new(AtomicBool::new(false));
    let mut settings = RecordSettings::new(dir.path().join("rec"));
    settings.free_space = Arc::new(|_| Some(u64::MAX));
    settings.stall = Some(Arc::clone(&stall));
    engine
        .recorder()
        .start(&settings)
        .expect("recording starts");

    let mut pump = [[0.0_f32; BLOCK]; 4];
    let mut sounded = 0;
    for _ in 0..200 {
        let [a, b, c, d] = &mut pump;
        let mut outs: [&mut [f32]; 4] = [a, b, c, d];
        assert_no_alloc(|| audio.process(&[], &mut outs));
        if outs[0].iter().any(|&v| v != 0.0) {
            sounded += 1;
        }
    }
    assert!(sounded > 100, "the tone sounded");
    // A device change to another rate: the first block after it marks the split in the ring.
    audio.prepare(48_000.0, BLOCK);
    for _ in 0..20 {
        let [a, b, c, d] = &mut pump;
        let mut outs: [&mut [f32]; 4] = [a, b, c, d];
        assert_no_alloc(|| audio.process(&[], &mut outs));
    }
    // Writer stalled and the ring overfilled: drops, still no allocation.
    stall.store(true, Ordering::Relaxed);
    for _ in 0..1000 {
        let [a, b, c, d] = &mut pump;
        let mut outs: [&mut [f32]; 4] = [a, b, c, d];
        assert_no_alloc(|| audio.process(&[], &mut outs));
    }
    stall.store(false, Ordering::Relaxed);
    let summary = engine.recorder().stop().expect("stops");
    assert!(summary.frames > 0);
    assert_eq!(summary.files.len(), 2, "the rate change split the file");
}

/// Broadcasting on: the engine pushes the master into the broadcast ring without allocating, and the
/// snapshot shows the live stream. The server is a loopback listener that accepts and drains.
#[test]
fn dj_engine_process_does_not_allocate_while_broadcasting() {
    use crate::callback::AudioCallback;
    use crate::dj_engine::DjEngine;
    use om_broadcast::{BroadcastConfig, BroadcastState};
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut buf = [0_u8; 4096];
        let mut request = Vec::new();
        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = socket.read(&mut buf).unwrap();
            assert!(n > 0, "request ended early");
            request.extend_from_slice(&buf[..n]);
        }
        socket.write_all(b"HTTP/1.0 200 OK\r\n\r\n").unwrap();
        while socket.read(&mut buf).is_ok_and(|n| n > 0) {}
    });

    let (engine, mut audio) = DjEngine::new(2);
    audio.prepare(48_000.0, BLOCK);
    let mut pump = [[0.0_f32; BLOCK]; 2];
    let mut run = |audio: &mut crate::DjEngineAudio| {
        for _ in 0..50 {
            let [a, b] = &mut pump;
            let mut outs: [&mut [f32]; 2] = [a, b];
            assert_no_alloc(|| audio.process(&[], &mut outs));
        }
    };
    run(&mut audio);
    assert!(!engine.snapshot().broadcast.live);

    engine
        .broadcast()
        .start(&BroadcastConfig::new(url, "/m"))
        .expect("broadcast starts");
    assert!(
        wait_until(std::time::Duration::from_secs(10), DEFAULT_POLL, || {
            engine.broadcast().state() == BroadcastState::Streaming
        }),
        "never went live: {:?}",
        engine.broadcast().error_message()
    );
    run(&mut audio);
    assert!(engine.snapshot().broadcast.live);
    assert_eq!(engine.broadcast().stop().error, None);
    assert!(!engine.snapshot().broadcast.live);
    server.join().unwrap();
}

/// A connector client listening: the engine pushes the master into the connector ring without
/// allocating, and what it renders reaches the client as Ogg.
#[test]
fn dj_engine_process_does_not_allocate_with_a_connector_listener() {
    use crate::callback::AudioCallback;
    use crate::dj_engine::DjEngine;
    use om_connector::{ConnectorConfig, ConnectorServer};
    use std::io::{Read, Write};
    use std::time::Duration;

    const TOKEN: &str = "alloc-guard-token-0123";
    let (engine, mut audio) = DjEngine::new(2);
    audio.prepare(48_000.0, BLOCK);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let config = ConnectorConfig::new(TOKEN);
    let source = Box::new(|| None);
    let server = ConnectorServer::serve(listener, config, source, engine.connector_audio(), None)
        .expect("connector starts");
    let mut client = std::net::TcpStream::connect(server.local_addr()).unwrap();
    let request = format!("GET /audio.ogg?token={TOKEN} HTTP/1.1\r\n\r\n");
    client.write_all(request.as_bytes()).unwrap();
    client
        .set_read_timeout(Some(Duration::from_millis(5)))
        .unwrap();

    let mut pump = [[0.0_f32; BLOCK]; 2];
    let mut received = Vec::new();
    // Well past the response head and the two header pages, so rendered audio got through.
    let heard = wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
        let [a, b] = &mut pump;
        let mut outs: [&mut [f32]; 2] = [a, b];
        assert_no_alloc(|| audio.process(&[], &mut outs));
        let mut chunk = [0_u8; 4096];
        if let Ok(n) = client.read(&mut chunk) {
            received.extend_from_slice(&chunk[..n]);
        }
        received.windows(4).filter(|w| w == b"OggS").count() > 5
    });
    assert!(heard, "got {} bytes", received.len());
    server.stop();
}

/// Lighting enabled: the engine pushes the final master into the lighting ring without allocating,
/// and the reader gets exactly what reached the outputs, interleaved. Off by default.
#[test]
fn dj_engine_process_does_not_allocate_with_the_lighting_feed() {
    use crate::callback::AudioCallback;
    use crate::dj_engine::DjEngine;
    use crate::sampler::Sample;
    use std::sync::Arc;

    let (engine, mut audio) = DjEngine::new(2);
    audio.prepare(RATE, BLOCK);
    let feed = engine.lighting_audio();
    // The DMX reader has its own ring, filled by the same process call.
    let dmx = engine.dmx_audio();
    dmx.set_enabled(true);
    assert_eq!(feed.sample_rate(), Some(RATE));
    // Different per channel, so a swapped or mono feed cannot pass.
    let tone: Vec<f32> = (0..BLOCK * 300)
        .flat_map(|n| {
            let v = 0.4 * ((n as f32) * 0.03).sin();
            [v, -0.5 * v]
        })
        .collect();
    let sample = Sample::from_interleaved("t", RATE, tone).unwrap();
    engine.sampler().assign(0, Arc::new(sample)).unwrap();
    engine.sampler().trigger(0, 1.0);

    let mut pump = [[0.0_f32; BLOCK]; 2];
    let mut heard = Vec::new();
    let mut drained = Vec::new();
    for enabled in [false, true] {
        feed.set_enabled(enabled);
        heard.clear();
        for _ in 0..50 {
            let [a, b] = &mut pump;
            let mut outs: [&mut [f32]; 2] = [a, b];
            assert_no_alloc(|| audio.process(&[], &mut outs));
            heard.extend(
                outs[0]
                    .iter()
                    .zip(outs[1].iter())
                    .flat_map(|(l, r)| [*l, *r]),
            );
        }
        feed.drain_into(&mut drained);
        if enabled {
            assert!(heard.iter().any(|&v| v != 0.0), "the tone sounded");
            assert_eq!(drained, heard);
        } else {
            assert!(drained.is_empty(), "off by default");
        }
    }
    assert_eq!(feed.dropped_frames(), 0);
}

#[test]
fn rubato_varispeed_with_changing_rates_and_a_loop_wrap_does_not_allocate() {
    use crate::quantizer::Loop;
    let fixture = om_testing::fs::TempDir::new("om_engine");
    let wav = fixture.file("varispeed.wav");
    let frames = BLOCK * 150 * 3 + 8192;
    let mut samples = Vec::with_capacity(frames * 2);
    for n in 0..frames {
        let v = (n % 1000) as f32 / 1000.0;
        samples.push(v);
        samples.push(-v);
    }
    om_testing::wav::write_float_wav(&wav, 2, 44_100, &samples);

    let (deck, mut audio) = Deck::new(1 << 16);
    audio.prepare(RATE, BLOCK);
    deck.load(&wav).expect("fixture loads");
    assert!(
        crate::deck::tests::pump_until_buffered(&deck, &mut audio, BLOCK * 4, 0),
        "decoder did not buffer in time"
    );
    assert!(deck.set_loop(Loop {
        start: 1024,
        end: 5120
    }));
    assert!(
        wait_until(std::time::Duration::from_secs(10), DEFAULT_POLL, || deck
            .is_loop_prefetched()),
        "loop start was not prefetched"
    );
    deck.play();

    let mut l = [0.0_f32; BLOCK];
    let mut r = [0.0_f32; BLOCK];
    let mut audible = 0_usize;
    let mut wraps = 0_usize;
    let mut last = 0_i64;
    // The rate moves every block, crossing exact unity (linear path), 3.0 (out of range, linear)
    // and back into the rubato range, so path switches happen under the guard too. The 4096-frame
    // loop wraps several times.
    for b in 0..150 {
        let rate = match b % 50 {
            20..=24 => 1.0,
            30..=34 => 3.0,
            _ => 1.0 + 0.1 * (b as f64 * 0.37).sin(),
        };
        deck.set_rate(rate);
        assert_no_alloc(|| audio.render_stereo(&mut l, &mut r));
        if l.iter().any(|&v| v != 0.0) {
            audible += 1;
        }
        let p = deck.position_frames();
        if p < last {
            wraps += 1;
        }
        last = p;
    }
    assert_eq!(audible, 150, "every block should carry audio");
    assert!(wraps >= 3, "expected loop wraps, saw {wraps}");
}

/// In-memory track for the live stem reader (its decode is the reader's only I/O).
struct MemoryTrack(Vec<[f32; 2]>);

impl crate::deck::MixSource for MemoryTrack {
    fn length_frames(&self) -> i64 {
        self.0.len() as i64
    }

    fn read_stereo(&mut self, from: i64, dst: &mut [[f32; 2]]) -> usize {
        let start = (from.max(0) as usize).min(self.0.len());
        let n = dst.len().min(self.0.len() - start);
        dst[..n].copy_from_slice(&self.0[start..start + n]);
        dst[n..].fill([0.0; 2]);
        n
    }
}

#[test]
fn live_stems_reader_does_not_allocate() {
    use crate::deck::{Direction, LiveStemReader, SegmentGrid, StemWake, StemWindow};
    use std::sync::Arc;

    let mix: Vec<[f32; 2]> = (0..2_000)
        .map(|n| {
            let v = (n % 100) as f32 / 100.0;
            [v, -v]
        })
        .collect();
    let grid = SegmentGrid::new(96, 64, 44_100, 44_100).expect("grid");
    let window = Arc::new(StemWindow::new(grid, 4, Arc::new(StemWake::new())).expect("window"));
    // Segments arrive (and evict others) between reads, outside the guard, as a worker would.
    let publish = |c: u32| {
        let mut writer = window.begin_write(c).expect("a free slot");
        let frames: Vec<[f32; 6]> = (grid.start(c)..grid.end(c))
            .map(|f| {
                let m = mix[f as usize];
                [0.5 * m[0], 0.5 * m[1], 0.25 * m[0], 0.25 * m[1], 0.1, -0.1]
            })
            .collect();
        writer.write_frames(0, &frames);
        writer.publish();
    };
    let mut reader =
        LiveStemReader::with_crossfade(MemoryTrack(mix.clone()), Arc::clone(&window), 64, 8)
            .expect("reader");
    let mut out = vec![[0.0_f32; 8]; 100];

    // Forward with stems arriving ahead of the read head: fallback, crossfades, pairs.
    for block in 0..18_i64 {
        if block % 2 == 1 {
            publish(grid.segment_at(block * 100 + 150));
        }
        assert_no_alloc(|| {
            window.publish_want(block * 100, Direction::Forward);
            reader.read_frames(block * 100, &mut out);
        });
    }
    // A seek, then backward reads (random access in the other direction).
    reader.set_direction(Direction::Backward);
    for block in (5..15_i64).rev() {
        if block % 2 == 0 {
            publish(grid.segment_at(block * 100 - 150));
        }
        assert_no_alloc(|| {
            if block == 14 {
                window.publish_reposition(block * 100, Direction::Backward);
            }
            reader.read_frames(block * 100, &mut out);
        });
    }
    let stats = reader.stats();
    assert!(
        stats.separated_frames > 0 && stats.fallback_frames > 0,
        "{stats:?}"
    );
}

/// DVS thru: switching it on and off and mixing the input into master does not allocate, and the
/// injected input reaches master only while it is on.
#[test]
fn dj_engine_process_does_not_allocate_with_dvs_thru() {
    use crate::callback::AudioCallback;
    use crate::dj_engine::DjEngine;

    let (engine, mut audio) = DjEngine::new(2);
    audio.prepare(RATE, BLOCK);
    let link = engine.dvs_link();
    let mut tap = engine.take_dvs_thru_tap().expect("one tap");
    assert!(engine.take_dvs_thru_tap().is_none());
    let input = [0.25_f32; BLOCK * 4];
    let mut pump = [[0.0_f32; BLOCK]; 4];
    for (on, expected) in [(false, 0.0), (true, 0.25), (false, 0.0), (true, 0.25)] {
        link.set_thru(on);
        // Thru starts once its spare is queued; the tap takes nothing while off.
        for _ in 0..4 {
            tap.push(&input);
        }
        for _ in 0..4 {
            let [a, b, c, d] = &mut pump;
            let mut outs: [&mut [f32]; 4] = [a, b, c, d];
            assert_no_alloc(|| {
                tap.push(&input);
                audio.process(&[], &mut outs);
            });
            assert!(outs[0].iter().all(|&v| v == expected), "thru {on}");
            assert!(outs[1].iter().all(|&v| v == expected), "thru {on}");
        }
    }
}
