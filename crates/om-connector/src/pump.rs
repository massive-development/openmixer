//! The one encoder thread: drains the ring into Ogg Opus pages while someone listens.

use crate::hub::Hub;
use crate::tap::AudioFeed;
use om_broadcast::{BroadcastError, OpusPipeline};
use om_core::sync::LockExt;
use std::io::{self, Write};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::Duration;

const SCRATCH: usize = 8 * 1024;
const IDLE_WAIT: Duration = Duration::from_millis(5);

pub(crate) struct Pump {
    pub feed: AudioFeed,
    pub hub: Arc<Hub>,
    pub stop: Arc<AtomicBool>,
    pub bitrate_kbps: u32,
}

/// Collects the bytes of whole pages and publishes them on flush.
struct PageSink {
    buffer: Vec<u8>,
    hub: Arc<Hub>,
    epoch: u64,
}

impl Write for PageSink {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.buffer.is_empty() {
            self.hub
                .publish(self.epoch, Arc::from(self.buffer.as_slice()));
            self.buffer.clear();
        }
        Ok(())
    }
}

type Stream = Option<OpusPipeline<PageSink>>;

impl Pump {
    pub fn run(self) {
        let mut rx = self.feed.rx.lock_unpoisoned();
        let mut stream = None;
        let mut scratch = Vec::with_capacity(SCRATCH);
        while !self.stop.load(Relaxed) {
            if self.hub.retire_if_idle() {
                self.idle(&mut stream, &mut rx);
            } else if stream.is_none() {
                stream = self.open(&mut rx);
            } else if let Err(error) = self.drain(&mut stream, &mut rx, &mut scratch) {
                self.fail(&mut stream, &error);
            }
        }
        self.close(stream);
    }

    fn idle(&self, stream: &mut Stream, rx: &mut rtrb::Consumer<f32>) {
        self.feed.shared.enabled.store(false, Relaxed);
        *stream = None;
        discard(rx);
        std::thread::sleep(IDLE_WAIT);
    }

    fn open(&self, rx: &mut rtrb::Consumer<f32>) -> Stream {
        // Frames queued for an earlier stream are stale.
        discard(rx);
        let sink = PageSink {
            buffer: Vec::new(),
            hub: Arc::clone(&self.hub),
            epoch: self.hub.epoch(),
        };
        let rate = self.feed.shared.rate.load() as u32;
        match OpusPipeline::new(sink, self.bitrate_kbps, rate) {
            Ok(stream) => {
                self.feed.shared.enabled.store(true, Relaxed);
                Some(stream)
            }
            Err(error) => {
                tracing::warn!(%error, "connector audio cannot start");
                self.hub.evict();
                None
            }
        }
    }

    fn drain(
        &self,
        stream: &mut Stream,
        rx: &mut rtrb::Consumer<f32>,
        scratch: &mut Vec<f32>,
    ) -> Result<(), BroadcastError> {
        // Read once, so a fast audio thread cannot keep the loop from seeing a stop.
        let mut left = rx.slots() & !1;
        if left == 0 {
            std::thread::sleep(IDLE_WAIT);
        }
        while left > 0 {
            let n = left.min(SCRATCH);
            read_into(rx, n, scratch);
            if let Some(stream) = stream {
                stream.push(scratch, self.feed.shared.rate.load() as u32)?;
            }
            left -= n;
        }
        Ok(())
    }

    fn fail(&self, stream: &mut Stream, error: &BroadcastError) {
        tracing::warn!(%error, "connector audio stopped");
        self.feed.shared.enabled.store(false, Relaxed);
        *stream = None;
        self.hub.evict();
    }

    fn close(&self, stream: Stream) {
        self.feed.shared.enabled.store(false, Relaxed);
        if let Some(Err(error)) = stream.map(OpusPipeline::finish) {
            tracing::debug!(%error, "connector audio did not end cleanly");
        }
        self.hub.close();
    }
}

fn read_into(rx: &mut rtrb::Consumer<f32>, n: usize, scratch: &mut Vec<f32>) {
    scratch.clear();
    if let Ok(chunk) = rx.read_chunk(n) {
        let (a, b) = chunk.as_slices();
        scratch.extend_from_slice(a);
        scratch.extend_from_slice(b);
        chunk.commit_all();
    }
}

fn discard(rx: &mut rtrb::Consumer<f32>) {
    let stale = rx.slots();
    if let Ok(chunk) = rx.read_chunk(stale) {
        chunk.commit_all();
    }
}
