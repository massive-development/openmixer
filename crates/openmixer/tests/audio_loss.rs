//! An output that goes away: reported, waited for and reopened with the same engine, and never
//! swapped for another device. Fake backends only; time is passed to `tick`.

mod support;

use om_audio::StreamHealth;
use om_testing::wait::{wait_until, DEFAULT_POLL};
use om_ui::settings::AudioSettingsModel;
use openmixer::audio_settings::{OutputWatch, SharedOutput, RETRY_INTERVAL};
use std::time::{Duration, Instant};
use support::{card, Engine, FakeBackend};

/// The second card running the engine with its cue pair, at a chosen rate and buffer.
fn playing() -> (FakeBackend, SharedOutput, Engine) {
    let backend = FakeBackend::default();
    let mut output = backend.output();
    output.lock().start_up("").expect("opens");
    let engine = Engine::default();
    output
        .lock()
        .start(Box::new(engine.clone()))
        .expect("starts");
    output.set_output_device("Second").expect("opens");
    output.set_sample_rate(44_100).expect("reopens");
    output.set_buffer_size(512).expect("reopens");
    (backend, output, engine)
}

/// The control thread's steps, `retries` retry intervals into the future.
fn tick_after(output: &SharedOutput, retries: u32) {
    output
        .lock()
        .tick(Instant::now() + RETRY_INTERVAL * retries + Duration::from_millis(1));
}

#[test]
fn a_lost_device_is_reported_and_comes_back_with_the_same_engine() {
    let (backend, output, engine) = playing();
    let before = output.lock().current().cloned().expect("open");

    let gone = backend.unplug("Second");
    output.lock().tick(Instant::now());

    assert_eq!(
        output.lock().notice().as_deref(),
        Some("Second disconnected. Reconnecting…")
    );
    assert_eq!(output.lock().stats().sample_rate, 0.0, "no normal latency");
    tick_after(&output, 1);
    assert!(output.lock().device().is_none(), "still gone");

    backend.host().cards.push(gone);
    tick_after(&output, 2);

    assert_eq!(output.lock().current(), Some(&before));
    assert_eq!(output.lock().notice(), None);
    assert!(engine.is_rendering());
    assert_eq!(engine.releases(), 0);
}

#[test]
fn a_lost_stream_shows_no_latency_before_the_next_step() {
    let (backend, output, _engine) = playing();

    backend.unplug("Second");

    assert_eq!(output.lock().stats().sample_rate, 0.0);
}

#[test]
fn retries_wait_for_their_interval_and_never_move_to_another_device() {
    let (backend, output, _engine) = playing();
    backend.unplug("Second");
    output.lock().tick(Instant::now());
    let asked = backend.host().requests.len();

    output.lock().tick(Instant::now());
    assert_eq!(backend.host().requests.len(), asked, "not due yet");
    tick_after(&output, 1);

    let requests = backend.host().requests[asked..].to_vec();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].device.as_deref(), Some("Second"));
    assert!(output.lock().device().is_none());
}

#[test]
fn a_twin_of_the_lost_device_is_not_taken_in_its_place() {
    let twin = |n: u8| card(&format!("alsa:hw:CARD={n},DEV=0"), "DJ", 4);
    let backend = FakeBackend::with(vec![twin(1), twin(2)], None);
    let mut output = backend.output();
    output.lock().refresh();
    let _ = output.lock().start(Box::new(Engine::default()));
    output.set_output_device(&twin(1).id).expect("opens");

    let gone = backend.unplug(&twin(1).id);
    output.lock().tick(Instant::now());
    tick_after(&output, 1);
    assert!(output.lock().device().is_none(), "the twin stays unused");

    backend.host().cards.push(gone);
    tick_after(&output, 2);
    assert_eq!(output.output_device(), twin(1).id);
}

#[test]
fn choosing_another_device_while_waiting_wins() {
    let (backend, mut output, engine) = playing();
    let gone = backend.unplug("Second");
    output.lock().tick(Instant::now());
    tick_after(&output, 1);

    output.set_output_device("Third").expect("opens");
    backend.host().cards.push(gone);
    tick_after(&output, 5);

    assert_eq!(output.output_device(), "Third");
    assert_eq!(output.lock().notice(), None);
    assert!(engine.is_rendering());
}

#[test]
fn a_choice_that_will_not_open_leaves_the_lost_device_awaited() {
    let (backend, mut output, engine) = playing();
    let gone = backend.unplug("Second");
    backend.refuse(&["Third"], &[]);

    // Chosen before the control thread has even noticed.
    output.set_output_device("Third").expect_err("refused");
    assert!(output.lock().notice().is_some());

    backend.host().cards.push(gone);
    tick_after(&output, 1);

    assert_eq!(output.output_device(), "Second");
    assert!(engine.is_rendering());
}

#[test]
fn a_stored_choice_is_not_overwritten_while_the_device_is_gone() {
    let (backend, output, _engine) = playing();
    backend.unplug("Second");
    output.lock().tick(Instant::now());

    assert_eq!(output.state_string(), "");
}

#[test]
fn retries_stop_at_shutdown() {
    let (backend, output, engine) = playing();
    let gone = backend.unplug("Second");
    output.lock().tick(Instant::now());

    output.lock().shutdown();
    backend.host().cards.push(gone);
    let asked = backend.host().requests.len();
    tick_after(&output, 3);

    assert_eq!(backend.host().requests.len(), asked);
    assert!(output.lock().device().is_none());
    assert_eq!(engine.releases(), 1);
}

#[test]
fn a_shutdown_before_the_loss_is_noticed_opens_nothing() {
    let (backend, output, _engine) = playing();
    backend.report(StreamHealth {
        lost: true,
        ..StreamHealth::default()
    });

    output.lock().shutdown();
    let asked = backend.host().requests.len();
    tick_after(&output, 3);

    assert_eq!(backend.host().requests.len(), asked);
}

#[test]
fn an_xrun_or_stream_error_is_counted_and_not_a_loss() {
    let (backend, output, engine) = playing();
    let asked = backend.host().requests.len();

    backend.report(StreamHealth {
        xruns: 3,
        errors: 2,
        realtime_refused: true,
        lost: false,
    });
    tick_after(&output, 1);

    assert_eq!(backend.host().requests.len(), asked, "not reopened");
    assert!(output.lock().stats().xrun_count >= 3);
    assert_eq!(output.lock().notice(), None);
    assert!(engine.is_rendering());
}

#[test]
fn the_control_thread_brings_the_device_back_by_itself() {
    let (backend, output, engine) = playing();
    let watch = OutputWatch::start(output.clone()).expect("thread");

    let gone = backend.unplug("Second");
    assert!(wait_until(Duration::from_secs(5), DEFAULT_POLL, || {
        output.lock().device().is_none()
    }));
    backend.host().cards.push(gone);

    assert!(wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
        output.lock().device().is_some_and(|d| d.is_running())
    }));
    assert!(engine.is_rendering());
    drop(watch);
}
