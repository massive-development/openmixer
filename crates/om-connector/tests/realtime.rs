//! The tap runs on the audio thread: it must not allocate, off, on or full.

mod support;

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use om_testing::wait::{wait_until, DEFAULT_POLL};
use support::*;

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

#[test]
fn process_never_allocates() {
    let mut server = start(config());
    let (left, right) = (vec![0.2f32; 512], vec![-0.2f32; 512]);
    let tap = &mut server.tap;
    let mut run = || {
        assert_no_alloc(|| {
            for _ in 0..200 {
                tap.process(&left, &right);
            }
        });
    };
    run();
    let _listener = open(server.handle.local_addr(), "/audio.ogg", Some(TOKEN));
    let listening = wait_until(TIMEOUT, DEFAULT_POLL, || {
        server.handle.status().audio_clients == 1
    });
    assert!(listening);
    // More than the ring holds, so the drop path is covered too.
    for _ in 0..4 {
        run();
    }
}
