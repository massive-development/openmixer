//! The recorder's writer thread: drains the ring into WAV files.

use super::feed::FeedRx;
use super::wav::{pending_path, WavOut, HEADER_LEN};
use super::{part_path, RecordFormat, RecordSettings, Shared, MIN_FREE_BYTES, WARN_FREE_BYTES};
use om_core::sync::LockExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(super) struct Context {
    pub shared: Arc<Shared>,
    pub settings: RecordSettings,
    pub folder: PathBuf,
    pub stem: String,
    pub feed: FeedRx,
    pub stop: Arc<AtomicBool>,
    pub abort: Arc<AtomicBool>,
    pub back: Sender<FeedRx>,
}

#[derive(Default)]
pub(super) struct Outcome {
    pub files: Vec<PathBuf>,
    pub frames: u64,
    pub bytes: u64,
    pub seconds: f64,
    pub error: Option<String>,
}

const SCRATCH: usize = 16_384;
const DISK_CHECK: Duration = Duration::from_secs(1);

/// Frames, file bytes and playing time.
#[derive(Clone, Copy, Default)]
struct Totals {
    frames: u64,
    bytes: u64,
    seconds: f64,
}

impl Totals {
    fn plus(self, data_bytes: u64, format: RecordFormat, rate: u32) -> Self {
        let frames = data_bytes / format.frame_bytes();
        Self {
            frames: self.frames + frames,
            bytes: self.bytes + HEADER_LEN + data_bytes,
            seconds: self.seconds + frames as f64 / f64::from(rate.max(1)),
        }
    }
}

/// The files of one recording: the open part and the totals of the closed ones.
struct Parts {
    cur: WavOut,
    /// Where each finished part is.
    files: Vec<PathBuf>,
    closed: Totals,
    format: RecordFormat,
    max_data_bytes: u64,
}

impl Parts {
    fn new(first: WavOut, settings: &RecordSettings) -> Self {
        Self {
            files: Vec::new(),
            cur: first,
            closed: Totals::default(),
            format: settings.format,
            max_data_bytes: settings.max_data_bytes.max(settings.format.frame_bytes()),
        }
    }

    /// Writes samples of the current rate, splitting at the size limit without losing a frame.
    fn write(&mut self, ctx: &Context, mut rest: &[f32]) -> std::io::Result<()> {
        while !rest.is_empty() {
            let left = self.max_data_bytes.saturating_sub(self.cur.data_bytes());
            let room = (left / self.format.frame_bytes()) as usize;
            if room == 0 {
                self.next_part(ctx, self.cur.rate)?;
                continue;
            }
            let take = room.min(rest.len() / 2) * 2;
            self.cur.write(&rest[..take])?;
            rest = &rest[take..];
        }
        Ok(())
    }

    /// A WAV file has one rate, so audio at a new rate goes into a new part.
    fn set_rate(&mut self, ctx: &Context, rate: u32) -> std::io::Result<()> {
        if rate == self.cur.rate {
            return Ok(());
        }
        if self.cur.data_bytes() == 0 {
            self.cur.rate = rate;
            return Ok(());
        }
        self.next_part(ctx, rate)
    }

    /// Opens the next file before closing this one, so a failure keeps the current part.
    fn next_part(&mut self, ctx: &Context, rate: u32) -> std::io::Result<()> {
        let number = self.files.len() as u32 + 2;
        let path = part_path(&ctx.folder, &ctx.stem, number);
        let next = WavOut::create(&ctx.settings.open, &path, self.format, rate)?;
        let done = std::mem::replace(&mut self.cur, next);
        *ctx.shared.file.lock_unpoisoned() = Some(path);
        ctx.shared.parts.store(u64::from(number), Relaxed);
        let done_rate = done.rate;
        let (data, landed, result) = done.finish();
        self.files.push(landed);
        self.closed = self.closed.plus(data, self.format, done_rate);
        result
    }

    fn publish(&self, shared: &Shared) {
        let now = self
            .closed
            .plus(self.cur.data_bytes(), self.format, self.cur.rate);
        shared.elapsed.store(now.seconds);
        shared.bytes.store(now.bytes, Relaxed);
    }

    /// Finalises the open part, after an error too, so every file stays playable.
    fn finish(mut self) -> (Vec<PathBuf>, Totals, std::io::Result<()>) {
        let rate = self.cur.rate;
        let (data, landed, result) = self.cur.finish();
        self.files.push(landed);
        let totals = self.closed.plus(data, self.format, rate);
        (self.files, totals, result)
    }

    /// Leaves the files as they are, as a crash would.
    fn abandon(mut self) -> Outcome {
        self.files.push(pending_path(&self.cur.path));
        Outcome {
            files: self.files,
            ..Outcome::default()
        }
    }
}

/// How the drain loop ended without an error.
enum End {
    Stopped,
    Aborted,
}

pub(super) fn run(mut ctx: Context, first: WavOut) -> Outcome {
    let mut parts = Parts::new(first, &ctx.settings);
    let pumped = pump(&mut ctx, &mut parts);
    let out = if matches!(pumped, Ok(End::Aborted)) {
        parts.abandon()
    } else {
        close(&ctx.shared, parts, pumped.err())
    };
    // Hand the ring back so the next recording can reuse it.
    let _ = ctx.back.send(ctx.feed);
    out
}

/// Finalises and reports: the first error wins, and the totals are what the files hold.
fn close(shared: &Shared, parts: Parts, failure: Option<String>) -> Outcome {
    let (files, totals, finished) = parts.finish();
    let error = failure.or_else(|| finished.err().map(|e| e.to_string()));
    shared.elapsed.store(totals.seconds);
    shared.bytes.store(totals.bytes, Relaxed);
    if let Some(message) = &error {
        *shared.error.lock_unpoisoned() = Some(message.clone());
        shared.recording.store(0, Relaxed);
        shared.state.store(2, Relaxed);
    }
    Outcome {
        files,
        frames: totals.frames,
        bytes: totals.bytes,
        seconds: totals.seconds,
        error,
    }
}

/// When the periodic work last ran.
struct Timers {
    flush: Instant,
    patch: Instant,
    disk: Instant,
}

fn pump(ctx: &mut Context, parts: &mut Parts) -> Result<End, String> {
    let mut scratch: Vec<f32> = Vec::with_capacity(SCRATCH);
    let now = Instant::now();
    let mut timers = Timers {
        flush: now,
        patch: now,
        disk: now,
    };
    loop {
        if ctx.abort.load(Relaxed) {
            return Ok(End::Aborted);
        }
        if ctx.settings.stall.as_ref().is_some_and(|s| s.load(Relaxed)) {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        let stopping = ctx.stop.load(Relaxed);
        scratch.clear();
        let rate = ctx.feed.read(&mut scratch, SCRATCH);
        if !scratch.is_empty() {
            drain(ctx, parts, rate, &scratch).map_err(|e| e.to_string())?;
        } else if stopping {
            return Ok(End::Stopped);
        } else {
            std::thread::sleep(Duration::from_millis(3));
        }
        upkeep(ctx, parts, &mut timers)?;
    }
}

fn drain(
    ctx: &Context,
    parts: &mut Parts,
    rate: Option<u32>,
    samples: &[f32],
) -> std::io::Result<()> {
    if let Some(rate) = rate {
        parts.set_rate(ctx, rate)?;
    }
    parts.write(ctx, samples)?;
    parts.publish(&ctx.shared);
    Ok(())
}

/// Flushes, patches the header and watches the disk, each on its own interval.
fn upkeep(ctx: &Context, parts: &mut Parts, last: &mut Timers) -> Result<(), String> {
    let now = Instant::now();
    if now.duration_since(last.flush) >= ctx.settings.flush_interval {
        parts.cur.flush().map_err(|e| e.to_string())?;
        last.flush = now;
    }
    if now.duration_since(last.patch) >= ctx.settings.header_interval {
        parts.cur.patch().map_err(|e| e.to_string())?;
        last.patch = now;
    }
    if now.duration_since(last.disk) >= DISK_CHECK {
        last.disk = now;
        check_disk(ctx)?;
    }
    Ok(())
}

fn check_disk(ctx: &Context) -> Result<(), String> {
    let Some(free) = (ctx.settings.free_space)(&ctx.folder) else {
        return Ok(());
    };
    ctx.shared.low_disk.store(free < WARN_FREE_BYTES, Relaxed);
    if free < MIN_FREE_BYTES && ctx.settings.stop_on_low_disk {
        return Err(format!(
            "stopped: only {} MB of disk space left",
            free >> 20
        ));
    }
    Ok(())
}
