use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use om_dvs::{DvsInput, TimecodeDecoder, TimecodeGenerator, INPUT_RING_SAMPLES};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

#[test]
fn push_drain_and_decode_do_not_allocate() {
    let (mut tap, mut consumer) = DvsInput::create();
    let mut generator = TimecodeGenerator::new(48_000.0, 900.0).unwrap();
    let mut decoder = TimecodeDecoder::new(48_000.0, 900.0).unwrap();
    let mut block = [0.0; 512];
    let mut out = [0.0; 512];
    let mut locked = false;
    assert_no_alloc(|| {
        for _ in 0..200 {
            generator.render(1.0, &mut block);
            tap.push(&block);
            let n = consumer.drain_into(&mut out);
            assert_eq!(out[..n], block[..]);
            locked = decoder.process(&out[..n]).locked;
        }
    });
    assert!(locked);
    assert_eq!(consumer.dropped_frames(), 0);
}

#[test]
fn a_full_ring_drops_and_counts_whole_frames() {
    let (mut tap, mut consumer) = DvsInput::create();
    let block = vec![0.25; INPUT_RING_SAMPLES - 2];
    tap.push(&block);
    assert_no_alloc(|| tap.push(&[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0]));
    assert_eq!(consumer.dropped_frames(), 2);
    let mut out = vec![0.0; INPUT_RING_SAMPLES + 3];
    assert_eq!(consumer.drain_into(&mut out), INPUT_RING_SAMPLES);
    assert_eq!(out[INPUT_RING_SAMPLES - 2..INPUT_RING_SAMPLES], [1.0, 2.0]);
    assert_eq!(consumer.drain_into(&mut out), 0);
}
