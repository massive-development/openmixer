//! Streaming RIFF/WAVE writer for the recorder: stereo, 16/24-bit PCM or 32-bit float, canonical
//! 44-byte header. The sizes in the header are rewritten on [`WavOut::patch`], so a file that was
//! never finished (a crash) is playable up to the last patch. After a write error
//! [`WavOut::finish`] still heads the file with the whole frames that reached it.
//!
//! A part is written as `name.wav.part` and renamed to `name.wav` once it is finalised, so a
//! library scan of the folder never picks up a half-written recording.

use super::{OpenFn, RecordFormat};
use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub(super) const HEADER_LEN: u64 = 44;

/// What a part of a recording is written to.
pub trait RecordFile: Write + Seek + Send {
    fn truncate(&mut self, len: u64) -> io::Result<()>;
    fn sync(&mut self) -> io::Result<()>;
}

impl RecordFile for File {
    fn truncate(&mut self, len: u64) -> io::Result<()> {
        self.set_len(len)
    }

    fn sync(&mut self) -> io::Result<()> {
        self.sync_all()
    }
}

/// The name a part is written under until it is finished, so a folder scan never takes a file that
/// is still growing.
pub(super) fn pending_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

/// Gives a finished file its name, never over another file. Returns where the file is now.
pub(super) fn publish(path: &Path) -> (PathBuf, io::Result<()>) {
    let pending = pending_path(path);
    let renamed = if path.exists() {
        Err(io::ErrorKind::AlreadyExists.into())
    } else {
        std::fs::rename(&pending, path)
    };
    match renamed {
        Ok(()) => (path.to_path_buf(), Ok(())),
        Err(e) => (pending, Err(e)),
    }
}

/// Creates `path`, failing if it exists (a recording never overwrites).
pub(super) fn create_file(path: &Path) -> io::Result<Box<dyn RecordFile>> {
    let file = OpenOptions::new().write(true).create_new(true).open(path)?;
    Ok(Box::new(file))
}

impl RecordFormat {
    pub(super) fn bytes_per_sample(self) -> u64 {
        match self {
            Self::Pcm16 => 2,
            Self::Pcm24 => 3,
            Self::Float32 => 4,
        }
    }

    /// Bytes of one stereo frame.
    pub fn frame_bytes(self) -> u64 {
        self.bytes_per_sample() * 2
    }

    fn encode(self, x: f32, out: &mut Vec<u8>) {
        match self {
            Self::Pcm16 => {
                let v = (x.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                out.extend_from_slice(&v.to_le_bytes());
            }
            Self::Pcm24 => {
                let v = (x.clamp(-1.0, 1.0) * 8_388_607.0).round() as i32;
                out.extend_from_slice(&v.to_le_bytes()[..3]);
            }
            Self::Float32 => {
                let x = if x.is_finite() { x } else { 0.0 };
                out.extend_from_slice(&x.to_le_bytes());
            }
        }
    }
}

fn header(format: RecordFormat, rate: u32, data_bytes: u32) -> [u8; HEADER_LEN as usize] {
    let (tag, bits) = match format {
        RecordFormat::Pcm16 => (1u16, 16u16),
        RecordFormat::Pcm24 => (1, 24),
        RecordFormat::Float32 => (3, 32),
    };
    let align = format.frame_bytes() as u16;
    let mut h = [0u8; HEADER_LEN as usize];
    h[0..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&data_bytes.saturating_add(36).to_le_bytes());
    h[8..12].copy_from_slice(b"WAVE");
    h[12..16].copy_from_slice(b"fmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&tag.to_le_bytes());
    h[22..24].copy_from_slice(&2u16.to_le_bytes());
    h[24..28].copy_from_slice(&rate.to_le_bytes());
    h[28..32].copy_from_slice(&(rate * u32::from(align)).to_le_bytes());
    h[32..34].copy_from_slice(&align.to_le_bytes());
    h[34..36].copy_from_slice(&bits.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data_bytes.to_le_bytes());
    h
}

pub(super) struct WavOut {
    file: Box<dyn RecordFile>,
    pub(super) path: PathBuf,
    format: RecordFormat,
    /// The header carries the latest value, so it may change while the part is empty.
    pub(super) rate: u32,
    buf: Vec<u8>,
    /// Data bytes the file has accepted; `buf` holds the rest.
    on_disk: u64,
}

impl WavOut {
    pub(super) fn create(
        open: &OpenFn,
        path: &Path,
        format: RecordFormat,
        rate: u32,
    ) -> io::Result<Self> {
        if path.exists() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let pending = pending_path(path);
        let mut file = open(&pending)?;
        if let Err(e) = file.write_all(&header(format, rate, 0)) {
            drop(file);
            // It is ours (just created) and holds no audio.
            let _ = std::fs::remove_file(&pending);
            return Err(e);
        }
        Ok(Self {
            file,
            path: path.to_path_buf(),
            format,
            rate,
            buf: Vec::with_capacity(1 << 16),
            on_disk: 0,
        })
    }

    /// Data bytes accepted so far, on disk or still buffered.
    pub(super) fn data_bytes(&self) -> u64 {
        self.on_disk + self.buf.len() as u64
    }

    /// Appends interleaved L/R samples (an even count).
    pub(super) fn write(&mut self, samples: &[f32]) -> io::Result<()> {
        for &s in samples {
            self.format.encode(s, &mut self.buf);
        }
        if self.buf.len() >= 1 << 16 {
            self.flush()?;
        }
        Ok(())
    }

    /// Counts every byte the file takes, so a failure never loses track of what was written.
    pub(super) fn flush(&mut self) -> io::Result<()> {
        while !self.buf.is_empty() {
            match self.file.write(&self.buf) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    self.buf.drain(..n);
                    self.on_disk += n as u64;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Flushes and rewrites the sizes so the file on disk is valid right now.
    pub(super) fn patch(&mut self) -> io::Result<()> {
        self.flush()?;
        self.write_header(self.on_disk)
    }

    /// Finishes as well as the disk allows and gives the file its name. Returns the data bytes the
    /// file holds, where it is, and the first error.
    pub(super) fn finish(mut self) -> (u64, PathBuf, io::Result<()>) {
        // A failed header patch can leave the cursor at the front.
        let flushed = self.seek_to_end().and_then(|()| self.flush());
        // A partial write can end inside a frame; only whole frames are counted.
        let data = self.on_disk - self.on_disk % self.format.frame_bytes();
        let cut = self.file.truncate(HEADER_LEN + data);
        let headed = self.write_header(data);
        let synced = self.file.sync();
        drop(self.file);
        let (path, renamed) = publish(&self.path);
        (
            data,
            path,
            flushed.and(cut).and(headed).and(synced).and(renamed),
        )
    }

    fn write_header(&mut self, data_bytes: u64) -> io::Result<()> {
        let data = u32::try_from(data_bytes).unwrap_or(u32::MAX);
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&header(self.format, self.rate, data))?;
        self.seek_to_end()
    }

    fn seek_to_end(&mut self) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(HEADER_LEN + self.on_disk))?;
        Ok(())
    }
}
