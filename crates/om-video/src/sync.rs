/// Absorbs float error such as `(2.3 - 2.0) * 10.0 = 2.999...`.
const EPSILON: f64 = 1e-6;

/// Which clip frame shows at an absolute deck position.
///
/// The result depends only on the position, so pause, scrub, seek and reverse need no state.
/// Before `offset_seconds` there is no frame (also when looping). `frame_count` `None` means a
/// still picture. Past the last frame the result is `None`, or wraps when `loop_clip` is set.
/// Non-finite input or a non-positive `fps` gives `None`.
#[must_use]
pub fn clip_frame_index(
    position_seconds: f64,
    offset_seconds: f64,
    fps: f64,
    frame_count: Option<u64>,
    loop_clip: bool,
) -> Option<u64> {
    let elapsed = position_seconds - offset_seconds;
    if !elapsed.is_finite() || !fps.is_finite() || fps <= 0.0 || elapsed < 0.0 {
        return None;
    }
    let Some(count) = frame_count else {
        return Some(0);
    };
    let index = (elapsed * fps + EPSILON).floor() as u64;
    match (index < count, loop_clip) {
        (true, _) => Some(index),
        (false, true) => index.checked_rem(count),
        (false, false) => None,
    }
}
