//! The worker thread: connect, then drain the ring through the encoder into the socket.

use crate::cancel::Cancel;
use crate::endpoint::Endpoint;
use crate::pipeline::OpusPipeline;
use crate::silence::Silence;
use crate::status::Shared;
use crate::transport::Connection;
use crate::{http, BroadcastConfig, BroadcastError};
use om_core::sync::LockExt;
use std::io::{self, Write};
use std::sync::atomic::Ordering::{Acquire, Relaxed};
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
    cancel: Arc<Cancel>,
}

impl Write for Counted {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.connection.write(buf)?;
        self.cancel.publish(|| {
            self.shared.bytes.fetch_add(n as u64, Relaxed);
        });
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.connection.flush()
    }
}

/// What carries over from one connection to the next.
#[derive(Default)]
struct Progress {
    /// When the server first took the stream; the time on air counts from here.
    on_air: Option<Instant>,
    /// Failed tries in a row.
    attempt: u32,
    /// When the current connection started streaming.
    connected: Option<Instant>,
}

pub(crate) fn run(job: Job) {
    let mut progress = Progress::default();
    while let Err(error) = session(&job, &mut progress) {
        // An abandoned worker must not mute the broadcast that replaced it.
        job.cancel
            .publish(|| job.shared.enabled.store(false, Relaxed));
        if !retry(&job, &mut progress, &error) {
            break;
        }
    }
    job.cancel
        .publish(|| job.shared.enabled.store(false, Relaxed));
}

/// One connection, from dialling to a clean end. `Ok` means a stop was asked for.
fn session(job: &Job, progress: &mut Progress) -> Result<(), BroadcastError> {
    let certificate = job.config.certificate_file.as_deref();
    let mut connection = Connection::open(&job.endpoint, certificate, &job.cancel)?;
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
        cancel: Arc::clone(&job.cancel),
    };
    stream(job, sink, progress)?.connection.close();
    Ok(())
}

/// Decides what a failed connection means: waits and returns true to try again.
fn retry(job: &Job, progress: &mut Progress, error: &BroadcastError) -> bool {
    let was_streaming = progress.connected.take();
    if job.cancel.requested() {
        // Losing the tail of a stream is worth saying; a cut handshake is not.
        if was_streaming.is_some() {
            job.cancel.publish(|| job.shared.fail(error.to_string()));
        }
        return false;
    }
    let policy = job.config.reconnect;
    if was_streaming.is_some_and(|since| since.elapsed() >= policy.stable) {
        progress.attempt = 0;
    }
    progress.attempt += 1;
    // A server that never took the stream is a settings problem, not a dropped connection.
    let transient = !matches!(error, BroadcastError::Encode(_));
    if progress.on_air.is_none() || !transient || progress.attempt > policy.attempts {
        tracing::warn!(%error, "broadcast stopped");
        job.cancel.publish(|| job.shared.fail(error.to_string()));
        return false;
    }
    let wait = policy.delay(progress.attempt);
    tracing::warn!(%error, attempt = progress.attempt, ?wait, "broadcast dropped");
    job.cancel
        .publish_unless_stopping(|| job.shared.reconnecting(error.to_string()));
    job.cancel.sleep(wait)
}

fn stream(job: &Job, sink: Counted, progress: &mut Progress) -> Result<Counted, BroadcastError> {
    let mut rx = job.rx.lock_unpoisoned();
    // Frames queued for an earlier connection are stale.
    discard(&mut rx);
    let bitrate = job.config.effective_bitrate_kbps();
    let rate = job.shared.rate.load() as u32;
    let revision = job.shared.tags_revision.load(Acquire);
    let pipeline = OpusPipeline::tagged(sink, bitrate, rate, &job.shared.tags())?;
    let now = Instant::now();
    let on_air = *progress.on_air.get_or_insert(now);
    progress.connected = Some(now);
    job.cancel.publish_unless_stopping(|| {
        job.shared.no_audio.store(false, Relaxed);
        job.shared.enabled.store(true, Relaxed);
        job.shared.streaming();
    });
    pump(job, &mut rx, pipeline, revision, on_air)?.finish()
}

fn pump(
    job: &Job,
    rx: &mut rtrb::Consumer<f32>,
    mut pipeline: OpusPipeline<Counted>,
    mut revision: u64,
    on_air: Instant,
) -> Result<OpusPipeline<Counted>, BroadcastError> {
    let mut scratch = Vec::with_capacity(SCRATCH);
    let mut silence = Silence::new(Instant::now());
    loop {
        let stopping = job.cancel.requested();
        if stopping {
            job.cancel
                .publish(|| job.shared.enabled.store(false, Relaxed));
        }
        let latest = job.shared.tags_revision.load(Acquire);
        if latest != revision && !stopping {
            revision = latest;
            pipeline = pipeline.retag(&job.shared.tags())?;
        }
        // Read once after disabling the tap, so the tail drains and the loop still ends.
        let mut left = rx.slots() & !1;
        let idle = left == 0;
        while left > 0 {
            let n = left.min(SCRATCH);
            read_into(rx, n, &mut scratch);
            pipeline.push(&scratch, job.shared.rate.load() as u32)?;
            job.cancel.publish(|| {
                job.shared.frames.fetch_add(n as u64 / 2, Relaxed);
            });
            left -= n;
        }
        if !idle {
            silence.heard(Instant::now());
            note_silence(job, false);
        } else if !stopping {
            cover_gap(job, &mut pipeline, &mut silence, &mut scratch)?;
        }
        let elapsed = on_air.elapsed().as_millis() as u64;
        job.cancel
            .publish(|| job.shared.elapsed_ms.store(elapsed, Relaxed));
        if stopping {
            return Ok(pipeline);
        }
        if idle {
            std::thread::sleep(IDLE_WAIT);
        }
    }
}

/// Sends silence while no audio arrives; it does not count as frames.
fn cover_gap(
    job: &Job,
    pipeline: &mut OpusPipeline<Counted>,
    silence: &mut Silence,
    scratch: &mut Vec<f32>,
) -> Result<(), BroadcastError> {
    let rate = job.shared.rate.load() as u32;
    if let Some(samples) = silence.owed(Instant::now(), rate) {
        scratch.clear();
        scratch.resize(samples, 0.0);
        pipeline.push(scratch, rate)?;
    }
    note_silence(job, silence.active());
    Ok(())
}

fn note_silence(job: &Job, silent: bool) {
    job.cancel.publish(|| {
        if job.shared.no_audio.swap(silent, Relaxed) != silent {
            if silent {
                tracing::warn!("no audio from the mixer; broadcasting silence");
            } else {
                tracing::info!("audio is back on the broadcast");
            }
        }
    });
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// The state a second broadcast leaves in `shared` after the first was abandoned.
    fn abandoned_beside_a_live_one() -> (Job, TcpListener) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let server = format!("http://{}", listener.local_addr().unwrap());
        let config = BroadcastConfig::new(server, "/live");
        let shared = Arc::new(Shared::default());
        shared.rate.store(48_000.0);
        shared.enabled.store(true, Relaxed);
        shared.streaming();
        let cancel = Arc::new(Cancel::default());
        cancel.cancel();
        cancel.abandon();
        let (_, rx) = rtrb::RingBuffer::new(8);
        let endpoint = config.endpoint().unwrap();
        let job = Job {
            shared,
            config,
            endpoint,
            rx: Arc::new(Mutex::new(rx)),
            cancel,
        };
        (job, listener)
    }

    #[test]
    fn a_worker_abandoned_while_connecting_leaves_the_tap_on() {
        let (job, _listener) = abandoned_beside_a_live_one();
        let shared = Arc::clone(&job.shared);
        run(job);
        assert!(shared.enabled.load(Relaxed));
        assert_eq!(shared.state(), crate::BroadcastState::Streaming);
        assert_eq!(shared.error(), None);
    }

    #[test]
    fn a_worker_abandoned_before_streaming_leaves_the_tap_on() {
        let (job, listener) = abandoned_beside_a_live_one();
        let socket = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let sink = Counted {
            connection: Connection::Plain(socket),
            shared: Arc::clone(&job.shared),
            cancel: Arc::clone(&job.cancel),
        };
        stream(&job, sink, &mut Progress::default()).unwrap();
        assert!(job.shared.enabled.load(Relaxed));
    }
}
