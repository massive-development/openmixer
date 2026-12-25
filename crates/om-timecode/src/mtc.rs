//! MIDI timecode: eight quarter-frame messages spell one value over two frames; a full-frame
//! SysEx locates after a jump or while stopped.

use crate::frame::{FrameRate, Timecode};

/// Quarter frames in one complete value.
const PIECES: i64 = 8;
/// A larger gap than this is a jump, not scheduler lateness (about 100 ms).
const MAX_CATCH_UP: i64 = 12;

/// One message to send, without allocating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MtcMessage {
    Quarter([u8; 2]),
    Full([u8; 10]),
}

impl MtcMessage {
    pub fn bytes(&self) -> &[u8] {
        match self {
            Self::Quarter(b) => b,
            Self::Full(b) => b,
        }
    }
}

pub fn full_frame(tc: Timecode, rate: FrameRate) -> [u8; 10] {
    let hours = rate.mtc_code() << 5 | tc.hours;
    [
        0xF0, 0x7F, 0x7F, 0x01, 0x01, hours, tc.minutes, tc.seconds, tc.frames, 0xF7,
    ]
}

fn quarter(piece: u8, tc: Timecode, rate: FrameRate) -> [u8; 2] {
    let value = match piece {
        0 => tc.frames,
        1 => tc.frames >> 4,
        2 => tc.seconds,
        3 => tc.seconds >> 4,
        4 => tc.minutes,
        5 => tc.minutes >> 4,
        6 => tc.hours,
        _ => tc.hours >> 4 | rate.mtc_code() << 1,
    };
    [0xF1, piece << 4 | value & 0x0F]
}

/// Turns a sampled media clock into the MTC messages due since the last call.
#[derive(Debug, Default)]
pub struct MtcSender {
    /// The last quarter frame covered while running.
    last: Option<i64>,
    /// The value last located while stopped.
    parked: Option<(FrameRate, Timecode)>,
}

impl MtcSender {
    /// `seconds` is the media position now; `running` is false while the deck is paused.
    pub fn update(
        &mut self,
        seconds: f64,
        running: bool,
        rate: FrameRate,
        mut send: impl FnMut(MtcMessage),
    ) {
        if !running {
            self.park(seconds, rate, send);
            return;
        }
        self.parked = None;
        let now = (seconds * rate.fps() * 4.0 + 1e-6).floor() as i64;
        let last = match self.last {
            // Sampling jitter may read slightly behind; wait for time to catch up.
            Some(last) if now >= last - 2 && now - last <= MAX_CATCH_UP => last,
            _ => {
                send(MtcMessage::Full(full_frame(
                    Timecode::at(seconds, rate),
                    rate,
                )));
                self.last = Some(now);
                return;
            }
        };
        for q in last + 1..=now {
            let piece = q.rem_euclid(PIECES);
            let value = Timecode::at(((q - piece) / 4) as f64 / rate.fps(), rate);
            send(MtcMessage::Quarter(quarter(piece as u8, value, rate)));
        }
        self.last = Some(now.max(last));
    }

    fn park(&mut self, seconds: f64, rate: FrameRate, mut send: impl FnMut(MtcMessage)) {
        self.last = None;
        let value = (rate, Timecode::at(seconds, rate));
        if self.parked != Some(value) {
            self.parked = Some(value);
            send(MtcMessage::Full(full_frame(value.1, rate)));
        }
    }

    /// Forgets what was sent, so the next update locates again.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Reads MTC back, for tests and signal checks.
#[derive(Debug, Default)]
pub struct MtcDecoder {
    nibbles: [u8; 8],
    next: u8,
}

impl MtcDecoder {
    /// A full frame reports at once. Eight in-order quarter frames report the value they spell,
    /// which is where the sender was when piece 0 went out.
    pub fn push(&mut self, message: &[u8]) -> Option<(Timecode, FrameRate)> {
        match *message {
            [0xF0, 0x7F, _, 0x01, 0x01, h, m, s, f, 0xF7] => {
                self.next = 0;
                let tc = Timecode {
                    hours: h & 0x1F,
                    minutes: m,
                    seconds: s,
                    frames: f,
                };
                Some((tc, FrameRate::from_mtc_code(h >> 5)))
            }
            [0xF1, data] => self.quarter(data >> 4, data & 0x0F),
            _ => None,
        }
    }

    fn quarter(&mut self, piece: u8, value: u8) -> Option<(Timecode, FrameRate)> {
        if piece != self.next {
            self.next = 0;
            if piece != 0 {
                return None;
            }
        }
        self.nibbles[usize::from(piece)] = value;
        self.next = (piece + 1) % 8;
        if piece != 7 {
            return None;
        }
        let n = self.nibbles;
        let tc = Timecode {
            frames: n[0] | (n[1] & 1) << 4,
            seconds: n[2] | (n[3] & 3) << 4,
            minutes: n[4] | (n[5] & 3) << 4,
            hours: n[6] | (n[7] & 1) << 4,
        };
        Some((tc, FrameRate::from_mtc_code(n[7] >> 1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(
        sender: &mut MtcSender,
        from: f64,
        length: f64,
        speed: f64,
        rate: FrameRate,
    ) -> Vec<MtcMessage> {
        let mut out = Vec::new();
        let ticks = (length / 0.002) as u32;
        for i in 0..ticks {
            sender.update(from + f64::from(i) * 0.002 * speed, true, rate, |m| {
                out.push(m)
            });
        }
        out
    }

    fn decode(messages: &[MtcMessage]) -> Vec<(Timecode, FrameRate)> {
        let mut decoder = MtcDecoder::default();
        messages
            .iter()
            .filter_map(|m| decoder.push(m.bytes()))
            .collect()
    }

    #[test]
    fn quarter_frames_spell_every_second_frame_at_every_rate() {
        for rate in FrameRate::ALL {
            for speed in [0.92, 1.0, 1.08] {
                let messages = run(&mut MtcSender::default(), 3599.0, 2.0, speed, rate);
                let values = decode(&messages);
                assert!(values.len() as f64 > rate.fps() * speed - 3.0);
                assert!(values.iter().all(|v| v.1 == rate));
                for pair in values[1..].windows(2) {
                    assert_eq!(pair[1].0.to_frame(rate), pair[0].0.to_frame(rate) + 2);
                }
            }
        }
    }

    #[test]
    fn a_seek_or_loop_sends_a_full_frame() {
        let mut sender = MtcSender::default();
        run(&mut sender, 10.0, 1.0, 1.0, FrameRate::F25);
        for target in [100.0, 2.0] {
            let after = run(&mut sender, target, 0.5, 1.0, FrameRate::F25);
            assert_eq!(
                decode(&after[..1])[0].0,
                Timecode::at(target, FrameRate::F25)
            );
            assert!(matches!(after[0], MtcMessage::Full(_)));
        }
    }

    #[test]
    fn a_paused_deck_locates_once_and_again_only_when_moved() {
        let mut sender = MtcSender::default();
        let mut sent = Vec::new();
        for seconds in [5.0, 5.0, 5.0, 6.0] {
            sender.update(seconds, false, FrameRate::F30, |m| sent.push(m));
        }
        assert_eq!(sent.len(), 2);
        assert_eq!(decode(&sent)[1].0.to_string(), "00:00:06:00");
    }
}
