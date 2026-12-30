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
/// The report follows the file's metadata, which can be long.
const MAX_PROBE_BYTES: u64 = 64 * 1024;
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
    fn input(&self) -> OsString {
        let mut input = OsString::from("file:");
        input.push(&self.path);
        input
    }

    fn command(&self, start: u64) -> Command {
        let mut command = Command::new(&self.binary);
        command.args(["-nostdin", "-v", "error", "-protocol_whitelist", "file"]);
        if start > 0 {
            // Rounded down so the wanted frame is never discarded by the seek.
            let seconds = (start as f64 / self.fps * 1e6).floor() / 1e6;
            command.arg("-ss").arg(format!("{seconds:.6}"));
        }
        let (w, h) = (self.width, self.height);
        // Anamorphic video is widened to square pixels first, or it would show squashed.
        let filter = format!(
            "scale=iw*sar:ih,setsar=1,\
             scale={w}:{h}:force_original_aspect_ratio=decrease,pad={w}:{h}:(ow-iw)/2:(oh-ih)/2"
        );
        command
            .arg("-i")
            .arg(self.input())
            .args(["-an", "-vf", &filter]);
        command.arg("-r").arg(self.fps.to_string());
        command.args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"]);
        command
    }
}

/// What `ffmpeg -i` states about a file, before any of it is decoded.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Probe {
    pub seconds: Option<f64>,
    /// An image format: one picture.
    pub image: bool,
}

/// Runs `ffmpeg -i` with no output and reads its report; nothing is learnt if that fails.
pub(super) fn probe(request: &Request, timeout: Duration) -> Probe {
    let mut command = Command::new(&request.binary);
    command.args([
        "-nostdin",
        "-hide_banner",
        "-protocol_whitelist",
        "file",
        "-i",
    ]);
    command.arg(request.input());
    command.stdin(Stdio::null()).stdout(Stdio::null());
    let Ok(mut child) = command.stderr(Stdio::piped()).spawn() else {
        return Probe::default();
    };
    let text = child
        .stderr
        .take()
        .map(|stderr| collect(stderr, MAX_PROBE_BYTES))
        .and_then(|text| text.recv_timeout(timeout).ok());
    // It exits with an error for want of an output, so the status says nothing.
    let _ = child.kill();
    let _ = child.wait();
    text.map_or_else(Probe::default, |text| parse_probe(&text))
}

fn parse_probe(text: &str) -> Probe {
    let format = text
        .lines()
        .find_map(|l| l.strip_prefix("Input #0, "))
        .and_then(|l| l.split_once(", from"))
        .map_or("", |(format, _)| format);
    // Two spaces exactly: metadata values are indented further.
    let seconds = text
        .lines()
        .find_map(|l| l.strip_prefix("  Duration: "))
        .and_then(|l| l.split(',').next())
        .and_then(parse_clock);
    Probe {
        seconds,
        image: format == "image2" || format.ends_with("_pipe"),
    }
}

/// `HH:MM:SS.cc`; `None` for `N/A` or anything else.
fn parse_clock(text: &str) -> Option<f64> {
    let mut parts = text.trim().splitn(3, ':');
    let mut next = || parts.next()?.parse::<f64>().ok().filter(|n| *n >= 0.0);
    let (hours, minutes, seconds) = (next()?, next()?, next()?);
    Some(hours * 3600.0 + minutes * 60.0 + seconds).filter(|s| s.is_finite())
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
            stderr: collect(stderr, MAX_STDERR_BYTES),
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

/// Keeps the first `keep` bytes and drains the rest so ffmpeg never blocks.
fn collect(mut stderr: ChildStderr, keep: u64) -> Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut kept = Vec::new();
        let _ = (&mut stderr).take(keep).read_to_end(&mut kept);
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        let _ = sender.send(String::from_utf8_lossy(&kept).trim().to_owned());
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_gives_the_length_and_tells_pictures_apart() {
        let video = "Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'file:a.mp4':\n  Metadata:\n    \
                     Duration: 99\n  Duration: 01:02:03.50, start: 0.000000, bitrate: 16 kb/s\n";
        let found = parse_probe(video);
        assert_eq!((found.seconds, found.image), (Some(3723.5), false));
        let jpeg = "Input #0, jpeg_pipe, from 'file:s.jpg':\n  Duration: N/A, bitrate: N/A\n";
        assert_eq!(
            parse_probe(jpeg),
            Probe {
                seconds: None,
                image: true
            }
        );
        assert!(parse_probe("Input #0, image2, from 'file:s.jpg':\n").image);
        assert_eq!(parse_probe("file: No such file"), Probe::default());
    }
}
