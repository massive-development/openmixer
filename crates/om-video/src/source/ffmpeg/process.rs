//! One running ffmpeg. Arguments are passed individually (no shell), the input is `file:<path>`
//! with only the `file` protocol allowed, stderr is capped, and the child is killed on drop.

use std::ffi::OsString;
use std::io::{ErrorKind, Read};
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use crate::{VideoError, VideoFrame};

const MAX_STDERR_BYTES: u64 = 4096;
/// Decoded frames buffered ahead; the pipe back-pressures ffmpeg beyond this.
const FRAMES_AHEAD: usize = 1;
const POLL: Duration = Duration::from_millis(2);

#[derive(Debug, Clone)]
pub(super) struct Request {
    pub binary: OsString,
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

impl Request {
    fn command(&self, start: u64) -> Command {
        let mut command = Command::new(&self.binary);
        command.args(["-nostdin", "-v", "error", "-protocol_whitelist", "file"]);
        if start > 0 {
            // Rounded down so the wanted frame is never discarded by the seek.
            let seconds = (start as f64 / self.fps * 1e6).floor() / 1e6;
            command.arg("-ss").arg(format!("{seconds:.6}"));
        }
        let mut input = OsString::from("file:");
        input.push(&self.path);
        let (w, h) = (self.width, self.height);
        let filter = format!(
            "scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2"
        );
        command.arg("-i").arg(input).args(["-an", "-vf", &filter]);
        command.arg("-r").arg(self.fps.to_string());
        command.args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"]);
        command
    }
}

/// What the stdout reader thread reports.
enum Message {
    Frame(Vec<u8>),
    End,
    Broken(String),
}

#[derive(Debug)]
pub(super) struct Stream {
    child: Child,
    frames: Receiver<Message>,
    stderr: Receiver<String>,
    size: (u32, u32),
    start: u64,
    next: u64,
}

impl Stream {
    pub fn start(request: &Request, start: u64) -> Result<Self, VideoError> {
        let mut child = request
            .command(start)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| match e.kind() {
                ErrorKind::NotFound => VideoError::FfmpegMissing,
                _ => VideoError::FfmpegFailed(format!("cannot start ffmpeg: {e}")),
            })?;
        let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(VideoError::FfmpegFailed("ffmpeg has no pipes".into()));
        };
        let frame_bytes = request.width as usize * request.height as usize * 4;
        Ok(Self {
            child,
            frames: spawn_frames(stdout, frame_bytes),
            stderr: spawn_stderr(stderr),
            size: (request.width, request.height),
            start,
            next: start,
        })
    }

    pub fn start_index(&self) -> u64 {
        self.start
    }

    pub fn next_index(&self) -> u64 {
        self.next
    }

    /// The next frame, or `None` when ffmpeg finished successfully.
    pub fn next_frame(&mut self, timeout: Duration) -> Result<Option<VideoFrame>, VideoError> {
        match self.frames.recv_timeout(timeout) {
            Ok(Message::Frame(data)) => {
                self.next += 1;
                Ok(Some(VideoFrame::unchecked(self.size.0, self.size.1, data)))
            }
            Ok(Message::End) => self.check_exit(timeout, None).map(|()| None),
            Ok(Message::Broken(why)) => self.check_exit(timeout, Some(why)).map(|()| None),
            Err(RecvTimeoutError::Timeout) => Err(timed_out(timeout)),
            Err(RecvTimeoutError::Disconnected) => {
                Err(VideoError::FfmpegFailed("ffmpeg output was closed".into()))
            }
        }
    }

    /// Turns a bad exit status (or a broken stream) into an error carrying stderr.
    fn check_exit(&mut self, timeout: Duration, broken: Option<String>) -> Result<(), VideoError> {
        let status = self.wait(timeout)?;
        if status.success() && broken.is_none() {
            return Ok(());
        }
        // Not joined: a grandchild could keep the pipe open.
        let text = self.stderr.recv_timeout(timeout).unwrap_or_default();
        let why = match (text.is_empty(), broken) {
            (false, _) => text,
            (true, Some(why)) => why,
            (true, None) => "ffmpeg exited with an error".to_owned(),
        };
        Err(VideoError::FfmpegFailed(why))
    }

    fn wait(&mut self, timeout: Duration) -> Result<ExitStatus, VideoError> {
        let started = Instant::now();
        loop {
            let status = self
                .child
                .try_wait()
                .map_err(|e| VideoError::FfmpegFailed(format!("waiting for ffmpeg: {e}")))?;
            if let Some(status) = status {
                return Ok(status);
            }
            if started.elapsed() >= timeout {
                return Err(timed_out(timeout));
            }
            thread::sleep(POLL);
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn timed_out(timeout: Duration) -> VideoError {
    VideoError::FfmpegFailed(format!("timed out after {} ms", timeout.as_millis()))
}

fn spawn_frames(mut stdout: ChildStdout, frame_bytes: usize) -> Receiver<Message> {
    let (sender, receiver) = mpsc::sync_channel(FRAMES_AHEAD);
    thread::spawn(move || pump(&mut stdout, frame_bytes, &sender));
    receiver
}

/// Ends when the stream does or when the receiver is gone.
fn pump(stdout: &mut impl Read, frame_bytes: usize, sender: &SyncSender<Message>) {
    loop {
        let message = read_frame(stdout, frame_bytes);
        let more = matches!(message, Message::Frame(_));
        if sender.send(message).is_err() || !more {
            return;
        }
    }
}

fn read_frame(stdout: &mut impl Read, frame_bytes: usize) -> Message {
    let mut data = Vec::with_capacity(frame_bytes);
    match stdout.take(frame_bytes as u64).read_to_end(&mut data) {
        Ok(n) if n == frame_bytes => Message::Frame(data),
        Ok(0) => Message::End,
        Ok(n) => Message::Broken(format!("truncated frame ({n} of {frame_bytes} bytes)")),
        Err(e) => Message::Broken(format!("reading ffmpeg: {e}")),
    }
}

/// Keeps the first bytes for the error message and drains the rest so ffmpeg never blocks.
fn spawn_stderr(mut stderr: ChildStderr) -> Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut kept = Vec::new();
        let _ = (&mut stderr).take(MAX_STDERR_BYTES).read_to_end(&mut kept);
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        let _ = sender.send(String::from_utf8_lossy(&kept).trim().to_owned());
    });
    receiver
}
