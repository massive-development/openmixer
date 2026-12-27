//! Two real Link members on this machine. Ignored by default: it opens multicast sockets, which
//! build machines often block. Run with `cargo test -p om-link --test peer -- --ignored`.

use om_link::{Beat, LinkOutput};
use rusty_link::{AblLink, SessionState};
use std::time::{Duration, Instant};

const WAIT: Duration = Duration::from_secs(15);

fn until(mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + WAIT;
    while Instant::now() < end {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

#[test]
#[ignore = "needs multicast networking"]
fn another_app_follows_the_tempo_and_bar() {
    let peer = AblLink::new(90.0);
    peer.enable(true);
    let mut output = LinkOutput::join();
    assert!(
        until(|| output.peers() == 1 && peer.num_peers() == 1),
        "no peer found"
    );

    let started = Instant::now();
    let mut state = SessionState::new();
    let mut error = f64::MAX;
    let followed = until(|| {
        let beat = Beat {
            bpm: 128.0,
            beat: started.elapsed().as_secs_f64() * 128.0 / 60.0,
            beats_per_bar: 4.0,
            hold_phase: false,
        };
        output.lead(&beat, 0);
        peer.capture_app_session_state(&mut state);
        let phase = state.phase_at_time(peer.clock_micros(), 4.0);
        let want = (started.elapsed().as_secs_f64() * 128.0 / 60.0).rem_euclid(4.0);
        let gap = (phase - want).abs();
        error = gap.min(4.0 - gap);
        started.elapsed() > Duration::from_secs(2)
            && (state.tempo() - 128.0).abs() < 0.05
            && error < 0.05
    });
    assert!(followed, "tempo {}, {error} beats off", state.tempo());
}
