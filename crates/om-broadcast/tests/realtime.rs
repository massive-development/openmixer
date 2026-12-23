//! The tap runs on the audio thread: it must not allocate, on or off.

mod support;

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use om_broadcast::{BroadcastConfig, BroadcastState, Broadcaster};
use support::{wait_state, MockServer};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

#[test]
fn process_never_allocates() {
    let server = MockServer::start("HTTP/1.0 200 OK\r\n\r\n");
    let (mut tap, control) = Broadcaster::create();
    tap.prepare(48_000.0);
    let (left, right) = (vec![0.2f32; 512], vec![-0.2f32; 512]);
    let mut run = || {
        assert_no_alloc(|| {
            for _ in 0..200 {
                tap.process(&left, &right);
            }
        });
    };
    run();
    control
        .start(&BroadcastConfig::new(&server.url, "/m"))
        .unwrap();
    wait_state(&control, BroadcastState::Streaming);
    run();
    // More than the ring holds, so the drop path is covered too.
    run();
    assert_eq!(control.stop().error, None);
}
