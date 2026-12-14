use super::*;
use std::sync::Barrier;

fn grid() -> SegmentGrid {
    SegmentGrid::new(96, 64, 44_100, 44_100).expect("grid")
}

fn window_on(grid: SegmentGrid, slots: usize) -> StemWindow {
    StemWindow::new(grid, slots, Arc::new(StemWake::new())).expect("window")
}

fn window(slots: usize) -> StemWindow {
    window_on(grid(), slots)
}

fn value(segment: u32, offset: usize) -> [f32; WINDOW_FRAME_FLOATS] {
    let v = segment as f32 * 1000.0 + offset as f32;
    [v, -v, v * 0.5, -v * 0.5, v + 0.25, -v - 0.25]
}

fn publish(window: &StemWindow, segment: u32) -> bool {
    let Some(mut writer) = window.begin_write(segment) else {
        return false;
    };
    let frames: Vec<_> = (0..writer.frames()).map(|o| value(segment, o)).collect();
    writer.write_frames(0, &frames);
    writer.publish();
    true
}

fn copies(window: &StemWindow, segment: u32) -> usize {
    let tags = window.slots.iter().map(|s| s.tag.load(SeqCst));
    tags.filter(|&t| tag_segment(t) == Some(segment)).count()
}

fn empty_slots(window: &StemWindow) -> usize {
    let tags = window.slots.iter().map(|s| s.tag.load(SeqCst));
    tags.filter(|&t| t == EMPTY).count()
}

#[test]
fn a_published_segment_reads_back_by_file_position() {
    let w = window(2);
    assert!(publish(&w, 2));
    assert!(w.contains(2) && !w.contains(3));
    assert_eq!(w.version(), 1);
    let pin = w.pin(2).expect("published");
    assert_eq!((pin.start(), pin.frames()), (128, 96));
    assert_eq!(pin.frame(133), value(2, 5));
    assert_eq!(
        pin.frame(127),
        [0.0; WINDOW_FRAME_FLOATS],
        "before the segment"
    );
    assert_eq!(
        pin.frame(224),
        [0.0; WINDOW_FRAME_FLOATS],
        "after the segment"
    );
}

#[test]
fn the_writer_never_takes_a_pinned_slot() {
    let w = window(1);
    assert!(publish(&w, 0));
    let pin = w.pin(0).expect("published");
    assert!(w.begin_write(1).is_none(), "the only slot is pinned");
    assert!(
        w.pin(0).is_some(),
        "the refused write left the segment visible"
    );
    drop(pin);
    assert!(publish(&w, 1));
    assert!(!w.contains(0) && w.contains(1));
    assert!(w.slots.iter().all(|s| s.pins.load(SeqCst) == 0));
}

#[test]
fn a_stale_tag_is_rejected_and_unpinned() {
    let w = window(1);
    assert!(publish(&w, 0));
    let (index, stale) = w.find(0).expect("published");
    assert!(publish(&w, 0), "rewritten in place with a new generation");
    assert!(w.pin_at(index, stale).is_none());
    assert_eq!(w.slots[index].pins.load(SeqCst), 0);
    assert!(w.pin(0).is_some(), "the new generation pins");

    let writer = w.begin_write(1).expect("slot free");
    assert!(w.pin(0).is_none(), "hidden while it is rewritten");
    drop(writer);
    assert!(
        !w.contains(0) && !w.contains(1),
        "an abandoned write leaves it empty"
    );
}

#[test]
fn empty_slots_and_old_copies_are_used_before_evicting() {
    let w = window(3);
    assert!(publish(&w, 0) && publish(&w, 1));
    assert_eq!(empty_slots(&w), 1);
    assert!(publish(&w, 0));
    assert_eq!(copies(&w, 0), 1, "the old copy was rewritten in place");
    assert_eq!(empty_slots(&w), 1);
    assert!(w.contains(1));
}

#[test]
fn eviction_takes_the_farthest_segment_then_the_one_behind() {
    let w = window(3);
    w.publish_want(70, Direction::Forward);
    assert!(publish(&w, 0) && publish(&w, 1) && publish(&w, 2));
    assert!(publish(&w, 3));
    assert!(!w.contains(2), "segment 2 is the farthest from frame 70");

    // Segments 0 [0, 97) and 3 [192, 289) are both 48 frames from frame 144.
    let odd = SegmentGrid::new(97, 64, 44_100, 44_100).expect("grid");
    for (direction, evicted) in [(Direction::Forward, 0), (Direction::Backward, 3)] {
        let w = window_on(odd, 3);
        w.publish_want(144, direction);
        assert!(publish(&w, 0) && publish(&w, 2) && publish(&w, 3));
        assert!(publish(&w, 5));
        assert!(
            !w.contains(evicted),
            "{direction:?} evicts segment {evicted}"
        );
    }
}

#[test]
fn a_kept_segment_is_never_evicted() {
    let w = window(3);
    w.publish_want(70, Direction::Forward);
    assert!(publish(&w, 0) && publish(&w, 1) && publish(&w, 2));
    // Distance alone would evict segment 2; the worker still needs it.
    let writer = w
        .begin_write_keeping(3, &[1, 2])
        .expect("segment 0 is free");
    drop(writer);
    assert!(!w.contains(0) && w.contains(1) && w.contains(2));
    assert!(
        w.begin_write_keeping(4, &[1, 2, 3]).is_some(),
        "the empty slot"
    );
    assert!(publish(&w, 0));
    assert!(
        w.begin_write_keeping(5, &[0, 1, 2]).is_none(),
        "every slot is kept"
    );
    assert!(
        w.begin_write_keeping(2, &[0, 1, 2]).is_some(),
        "an old copy of the segment itself"
    );
}

#[test]
fn the_loop_hold_names_its_segments_and_wakes_the_worker() {
    let w = window(2);
    assert_eq!(w.hold(), None);
    let seen = w.wake().count();
    w.publish_hold(Some((70, 140)));
    assert_eq!(w.hold(), Some((0, 2)));
    assert_eq!(w.wake().count(), seen + 1);
    w.publish_hold(Some((70, 140)));
    assert_eq!(w.wake().count(), seen + 1, "no change, no wake-up");
    w.publish_hold(Some((100, 100)));
    assert_eq!(w.hold(), None, "an empty range holds nothing");
    w.publish_hold(Some((100, 101)));
    assert_eq!(w.hold(), Some((1, 1)));
    w.publish_hold(None);
    assert_eq!(w.hold(), None);
}

#[test]
fn closing_a_window_wakes_the_worker_once() {
    let w = window(1);
    let seen = w.wake().count();
    assert!(!w.is_closed());
    w.close();
    w.close();
    assert!(w.is_closed());
    assert_eq!(w.wake().count(), seen + 1);
}

#[test]
fn writers_are_exclusive_and_an_abandoned_write_publishes_nothing() {
    let w = window(2);
    let first = w.begin_write(0).expect("free");
    assert!(w.begin_write(1).is_none(), "one writer at a time");
    drop(first);
    assert_eq!(w.version(), 0);
    assert!(!w.contains(0));
    assert!(w.begin_write(1).is_some());
}

#[test]
fn frames_after_a_short_write_read_as_silence() {
    let w = window(1);
    assert!(publish(&w, 0));
    let mut writer = w.begin_write(1).expect("free");
    let head: Vec<_> = (0..10).map(|o| value(1, o)).collect();
    writer.write_frames(0, &head);
    writer.write_frames(500, &head);
    writer.publish();
    let pin = w.pin(1).expect("published");
    assert_eq!(pin.frame(64 + 5), value(1, 5));
    assert_eq!(
        pin.frame(64 + 20),
        [0.0; WINDOW_FRAME_FLOATS],
        "not segment 0's data"
    );
}

#[test]
fn the_decoder_publishes_its_position_and_wakes_the_worker() {
    let w = window(1);
    let seen = w.wake().count();
    w.publish_want(500, Direction::Backward);
    w.publish_reposition(10, Direction::Forward);
    w.set_rate(1.08);
    let want = w.want();
    assert_eq!(
        (want.frame, want.seq, want.direction),
        (10, 1, Direction::Forward)
    );
    assert_eq!(want.rate, 1.08);
    assert_eq!(w.wake().wait(seen, Duration::from_secs(10)), seen + 2);
    let now = w.wake().count();
    assert_eq!(
        w.wake().wait(now, Duration::from_millis(1)),
        now,
        "times out"
    );
}

#[test]
fn slot_counts_are_bounded() {
    let wake = Arc::new(StemWake::new());
    let err = |n| StemWindow::new(grid(), n, Arc::clone(&wake)).err();
    assert_eq!(err(0), Some(StemWindowError::Slots(0)));
    assert_eq!(
        err(MAX_SLOTS + 1),
        Some(StemWindowError::Slots(MAX_SLOTS + 1))
    );
    assert!(err(MAX_SLOTS).is_none());
}

const STRESS_SEGMENTS: u32 = 6;

/// Content cells depend only on (segment, offset); the last two cells stamp the write.
fn stress_frame(segment: u32, offset: usize, stamp: u32) -> [f32; WINDOW_FRAME_FLOATS] {
    let (s, o) = (segment as f32, offset as f32);
    [
        s * 1000.0 + o,
        o,
        s,
        (s + o) * 0.5,
        stamp as f32,
        -(stamp as f32),
    ]
}

fn stress_writer(w: &StemWindow, rounds: u32) -> u32 {
    let mut stamp = 0;
    for round in 0..rounds {
        let segment = round % STRESS_SEGMENTS;
        w.publish_want(
            w.grid().start((round / 7) % STRESS_SEGMENTS),
            Direction::Forward,
        );
        let Some(mut writer) = w.begin_write(segment) else {
            continue;
        };
        stamp += 1;
        let frames: Vec<_> = (0..writer.frames())
            .map(|o| stress_frame(segment, o, stamp))
            .collect();
        writer.write_frames(0, &frames);
        writer.publish();
    }
    stamp
}

/// Reads a pinned segment whole; panics on a torn frame and returns its content checksum.
fn checked_read(pin: &PinnedSegment<'_>, segment: u32) -> f64 {
    let stamp = pin.frame(pin.start())[4];
    let mut sum = 0.0;
    for offset in 0..pin.frames() {
        let frame = pin.frame(pin.start() + offset as i64);
        let want = stress_frame(segment, offset, 0);
        assert_eq!(frame[..4], want[..4], "segment {segment} offset {offset}");
        assert_eq!(
            (frame[4], frame[5]),
            (stamp, -stamp),
            "torn at offset {offset}"
        );
        sum += frame[..4].iter().map(|&v| f64::from(v)).sum::<f64>();
    }
    sum
}

fn expected_checksum(grid: &SegmentGrid, segment: u32) -> f64 {
    (0..grid.frames(segment))
        .map(|o| {
            stress_frame(segment, o, 0)[..4]
                .iter()
                .map(|&v| f64::from(v))
                .sum::<f64>()
        })
        .sum()
}

#[test]
fn stress_a_writer_republishing_while_a_reader_pins() {
    let w = Arc::new(window(3));
    let start = Arc::new(Barrier::new(2));
    let done = Arc::new(AtomicBool::new(false));
    let writer = {
        let (w, start, done) = (Arc::clone(&w), Arc::clone(&start), Arc::clone(&done));
        std::thread::spawn(move || {
            start.wait();
            let writes = stress_writer(&w, 20_000);
            done.store(true, SeqCst);
            writes
        })
    };
    let expected: Vec<f64> = (0..STRESS_SEGMENTS)
        .map(|c| expected_checksum(w.grid(), c))
        .collect();
    start.wait();
    let mut reads = 0_u64;
    while !done.load(SeqCst) || reads == 0 {
        for segment in 0..STRESS_SEGMENTS {
            if let Some(pin) = w.pin(segment) {
                assert_eq!(checked_read(&pin, segment), expected[segment as usize]);
                reads += 1;
            }
        }
    }
    let writes = writer.join().expect("writer thread");
    assert!(
        writes > 1_000 && reads > 0,
        "writes {writes}, reads {reads}"
    );
    assert!(w.slots.iter().all(|s| s.pins.load(SeqCst) == 0));
}
