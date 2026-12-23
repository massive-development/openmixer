//! The worker thread: connect, then drain the ring through the encoder into the socket.

use crate::cancel::Cancel;
use crate::encode::OpusStream;
use crate::endpoint::Endpoint;
use crate::resample::{Converter, OUTPUT_RATE};
use crate::status::Shared;
use crate::transport::Connection;
use crate::{http, BroadcastConfig, BroadcastError, BroadcastState};
use om_core::sync::LockExt;
use std::io::{self, Write};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SCRATCH: usize = 8 * 1024;
const IDLE_WAIT: Duration = Duration::from_millis(5);

pub(crate) struct Job {
    pub shared: Arc<Shared>,
    pub config: BroadcastConfig,
    pub endpoint: Endpoint,
    pub rx: Arc<Mutex<rtrb::Consumer<f32>>>,
    pub cancel: Arc<Cancel>,
}

/// Counts the bytes the socket accepted.
struct Counted {
    connection: Connection,
    shared: Arc<Shared>,
}

impl Write for Counted {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.connection.write(buf)?;
        self.shared.bytes.fetch_add(n as u64, Relaxed);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.connection.flush()
    }
}

pub(crate) fn run(job: Job) {
    let result = broadcast(&job);
    job.shared.enabled.store(false, Relaxed);
    match result {
        Err(error)
            if !job.cancel.requested() || job.shared.state() == BroadcastState::Streaming =>
        {
            tracing::warn!(%error, "broadcast stopped");
            job.shared.fail(error.to_string());
        }
        // A stop during the handshake cuts the socket, which is not a failure.
        _ => {}
    }
}

fn broadcast(job: &Job) -> Result<(), BroadcastError> {
    let mut connection = Connection::open(&job.endpoint, &job.cancel)?;
    http::handshake(&mut connection, &job.config, &job.endpoint)?;
    job.cancel.release();
    tracing::info!(
        host = %job.endpoint.host,
        port = job.endpoint.port,
        mount = %job.config.mount,
        tls = job.endpoint.tls,
        "broadcast connected"
    );
    let sink = Counted {
        connection,
        shared: Arc::clone(&job.shared),
    };
    stream(job, sink)?.connection.close();
    Ok(())
}

fn stream(job: &Job, sink: Counted) -> Result<Counted, BroadcastError> {
    let mut rx = job.rx.lock_unpoisoned();
    // Frames queued for an earlier broadcast are stale.
    discard(&mut rx);
    let mut pipeline = Pipeline::new(sink, job)?;
    let started = Instant::now();
    job.shared.enabled.store(true, Relaxed);
    job.shared.set_state(BroadcastState::Streaming);
    pump(job, &mut rx, &mut pipeline, started)?;
    pipeline.finish()
}

fn pump(
    job: &Job,
    rx: &mut rtrb::Consumer<f32>,
    pipeline: &mut Pipeline,
    started: Instant,
) -> Result<(), BroadcastError> {
    let mut scratch = Vec::with_capacity(SCRATCH);
    loop {
        let stopping = job.cancel.requested();
        if stopping {
            job.shared.enabled.store(false, Relaxed);
        }
        // Read once after disabling the tap, so the tail drains and the loop still ends.
        let mut left = rx.slots() & !1;
        let idle = left == 0;
        while left > 0 {
            let n = left.min(SCRATCH);
            read_into(rx, n, &mut scratch);
            pipeline.push(&scratch, job.shared.rate.load() as u32)?;
            job.shared.frames.fetch_add(n as u64 / 2, Relaxed);
            left -= n;
        }
        let elapsed = started.elapsed().as_millis() as u64;
        job.shared.elapsed_ms.store(elapsed, Relaxed);
        if stopping {
            return Ok(());
        }
        if idle {
            std::thread::sleep(IDLE_WAIT);
        }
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

/// Resampler (when the device is not at 48 kHz) followed by the encoder.
struct Pipeline {
    rate: u32,
    converter: Option<Converter>,
    converted: Vec<f32>,
    opus: OpusStream<Counted>,
}

fn converter_for(rate: u32) -> Result<Option<Converter>, BroadcastError> {
    (rate != OUTPUT_RATE)
        .then(|| Converter::new(rate))
        .transpose()
}

impl Pipeline {
    fn new(sink: Counted, job: &Job) -> Result<Self, BroadcastError> {
        let rate = job.shared.rate.load() as u32;
        let bitrate = job.config.effective_bitrate_kbps();
        Ok(Self {
            rate,
            converter: converter_for(rate)?,
            converted: Vec::new(),
            opus: OpusStream::new(sink, bitrate, rate)?,
        })
    }

    /// The device may be reopened at another rate while streaming.
    fn push(&mut self, samples: &[f32], rate: u32) -> Result<(), BroadcastError> {
        if rate != self.rate {
            self.flush_converter()?;
            self.converter = converter_for(rate)?;
            self.rate = rate;
        }
        match &mut self.converter {
            Some(converter) => {
                self.converted.clear();
                converter.convert(samples, &mut self.converted)?;
                self.opus.push(&self.converted)
            }
            None => self.opus.push(samples),
        }
    }

    fn flush_converter(&mut self) -> Result<(), BroadcastError> {
        if let Some(converter) = &mut self.converter {
            self.converted.clear();
            converter.flush(&mut self.converted)?;
            self.opus.push(&self.converted)?;
        }
        Ok(())
    }

    fn finish(mut self) -> Result<Counted, BroadcastError> {
        self.flush_converter()?;
        self.opus.finish()
    }
}
