use std::path::{Path, PathBuf};

use super::{check_fps, ClipLength, ClipMetadata, VideoSource};
use crate::{VideoError, VideoFrame};

/// Most images in one sequence folder.
const MAX_SEQUENCE: usize = 100_000;

/// A still PNG, or a folder of PNGs played in filename order.
#[derive(Debug)]
pub struct PngSource {
    files: Vec<PathBuf>,
    still: bool,
    fps: f64,
    last: Option<(u64, VideoFrame)>,
}

impl PngSource {
    /// Opens a file or folder and decodes the first picture, so bad input fails here.
    pub fn open(path: &Path, fps: f64) -> Result<Self, VideoError> {
        let fps = check_fps(fps)?;
        let info = std::fs::metadata(path).map_err(|e| VideoError::io(path, &e))?;
        let files = if info.is_dir() {
            list_pngs(path)?
        } else {
            vec![path.to_owned()]
        };
        let mut source = Self {
            files,
            still: !info.is_dir(),
            fps,
            last: None,
        };
        source.frame_at(0)?;
        Ok(source)
    }
}

impl VideoSource for PngSource {
    fn metadata(&self) -> ClipMetadata {
        let length = if self.still {
            ClipLength::Still
        } else {
            ClipLength::Frames(self.files.len() as u64)
        };
        ClipMetadata {
            length,
            fps: self.fps,
        }
    }

    fn frame_at(&mut self, index: u64) -> Result<Option<VideoFrame>, VideoError> {
        let index = if self.still { 0 } else { index };
        if let Some((cached, frame)) = &self.last {
            if *cached == index {
                return Ok(Some(frame.clone()));
            }
        }
        let file = usize::try_from(index).ok().and_then(|i| self.files.get(i));
        let Some(file) = file else {
            return Ok(None);
        };
        let frame = VideoFrame::from_png_file(file)?;
        self.last = Some((index, frame.clone()));
        Ok(Some(frame))
    }
}

fn is_png(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("png"))
}

fn list_pngs(dir: &Path) -> Result<Vec<PathBuf>, VideoError> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| VideoError::io(dir, &e))? {
        let path = entry.map_err(|e| VideoError::io(dir, &e))?.path();
        if is_png(&path) && path.is_file() {
            files.push(path);
        }
        if files.len() > MAX_SEQUENCE {
            return Err(VideoError::InvalidConfig("image sequence is too long"));
        }
    }
    if files.is_empty() {
        return Err(VideoError::EmptySequence(dir.to_owned()));
    }
    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    Ok(files)
}
