//! The tap runs on the audio thread: it must not allocate, off, on or full.

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use om_lighting::LightingTap;

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

#[test]
fn process_never_allocates() {
    let (mut tap, feed) = LightingTap::channel();
    tap.prepare(48_000.0);
    let (left, right) = (vec![0.2f32; 512], vec![-0.2f32; 512]);
    let mut run = || {
        assert_no_alloc(|| {
            // More than the ring holds, so the wrap and drop paths are covered too.
            for _ in 0..500 {
                tap.process(&left, &right);
            }
        });
    };
    run();
    feed.set_enabled(true);
    run();
    assert!(feed.dropped_frames() > 0);
    let mut out = Vec::new();
    feed.drain_into(&mut out);
    assert_eq!(out.len(), 2 * 96_000 * 2);
    run();
}
