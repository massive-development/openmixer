//! Sends queued Opus packets at one per 20 ms, staying close to real time.

use crate::{rtp, voice::VoiceSession, DiscordError};
use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

const FRAME: Duration = Duration::from_millis(20);
// 200 ms: anything older is stale and only adds delay.
const MAX_BACKLOG: usize = 10;
const IDLE_AFTER: Duration = Duration::from_secs(1);
// How far behind schedule we may be before giving up on catching up.
const MAX_LATE: Duration = Duration::from_millis(100);
const SILENT_FRAMES: usize = 5;

pub(crate) struct Pacer {
    queue: VecDeque<Vec<u8>>,
    next: Instant,
    last_audio: Instant,
    speaking: bool,
    source_ended: bool,
}

impl Pacer {
    /// `speaking` is already announced by the voice handshake.
    pub(crate) fn new() -> Self {
        let now = Instant::now();
        Self {
            queue: VecDeque::new(),
            next: now,
            last_audio: now,
            speaking: true,
            source_ended: false,
        }
    }

    /// True once the audio source is gone and everything it sent has been played.
    pub(crate) fn finished(&self) -> bool {
        self.source_ended && self.queue.is_empty()
    }

    /// Drops audio while streaming is paused, telling the channel once that it went quiet.
    pub(crate) fn pause(
        &mut self,
        packets: &Receiver<Vec<u8>>,
        voice: &mut VoiceSession,
    ) -> Result<(), DiscordError> {
        loop {
            match packets.try_recv() {
                Ok(_) => {}
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.source_ended = true;
                    break;
                }
            }
        }
        self.queue.clear();
        let now = Instant::now();
        if self.speaking {
            for _ in 0..SILENT_FRAMES {
                voice.send_frame(&rtp::SILENCE)?;
            }
            voice.set_speaking(false)?;
            self.speaking = false;
        }
        self.last_audio = now;
        self.next = now + FRAME;
        Ok(())
    }

    pub(crate) fn until_next(&self) -> Duration {
        self.next.saturating_duration_since(Instant::now())
    }

    pub(crate) fn tick(
        &mut self,
        packets: &Receiver<Vec<u8>>,
        voice: &mut VoiceSession,
    ) -> Result<(), DiscordError> {
        self.fill(packets);
        let now = Instant::now();
        if now < self.next {
            return Ok(());
        }
        match self.queue.pop_front() {
            Some(packet) => self.play(&packet, now, voice),
            None => self.idle(now, voice),
        }
    }

    fn fill(&mut self, packets: &Receiver<Vec<u8>>) {
        loop {
            match packets.try_recv() {
                Ok(packet) => self.queue.push_back(packet),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.source_ended = true;
                    break;
                }
            }
            if self.queue.len() > MAX_BACKLOG {
                self.queue.pop_front();
            }
        }
    }

    fn play(
        &mut self,
        packet: &[u8],
        now: Instant,
        voice: &mut VoiceSession,
    ) -> Result<(), DiscordError> {
        if !self.speaking {
            voice.set_speaking(true)?;
            self.speaking = true;
        }
        voice.send_frame(packet)?;
        self.last_audio = now;
        self.next += FRAME;
        // After a stall, restart the schedule instead of sending a burst.
        if now.saturating_duration_since(self.next) > MAX_LATE {
            self.next = now + FRAME;
        }
        Ok(())
    }

    fn idle(&mut self, now: Instant, voice: &mut VoiceSession) -> Result<(), DiscordError> {
        if !self.speaking || now.duration_since(self.last_audio) < IDLE_AFTER {
            return Ok(());
        }
        for _ in 0..SILENT_FRAMES {
            voice.send_frame(&rtp::SILENCE)?;
        }
        self.speaking = false;
        voice.set_speaking(false)
    }
}
