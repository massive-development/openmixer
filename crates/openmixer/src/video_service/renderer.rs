//! The part that owns the [`VideoEngine`]: it brings the engine in line with the settings and
//! renders one frame. No threads, so the service and the tests drive it the same way.
//!
//! Threads: everything here may block (file reads, ffmpeg) and belongs on the video worker.

use om_core::EngineSnapshot;
use om_ui::preferences::VideoPrefs;
use om_video::{
    ClipConfig, DeckSide, DeckStatus, OutputConfig, VideoEngine, VideoError, VideoFrame,
};
use std::ffi::OsString;

const FFMPEG_HINT: &str = "Video files need the ffmpeg program: install it or set \
                           OPENMIXER_FFMPEG to its path. PNG clips work without it.";

/// Where the two video decks and the mix stand.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct VideoInputs {
    /// Track time of deck 1 (video deck A); `None` while it has no track.
    pub deck_a_seconds: Option<f64>,
    pub deck_b_seconds: Option<f64>,
    /// The mixer crossfader: 0 is all A, 1 all B.
    pub crossfader: f32,
}

impl VideoInputs {
    /// Deck A follows `decks[0]` and deck B `decks[1]`, in seconds of track time
    /// (`position_frames / file_sample_rate`). The crossfader is the mixer's own `0..=1`
    /// position, taken linearly: the audio curve and channel assignments do not shape the picture.
    pub fn from_snapshot(snapshot: &EngineSnapshot) -> Self {
        let seconds = |index: usize| {
            snapshot
                .decks
                .get(index)
                .filter(|d| d.loaded && d.file_sample_rate > 0.0)
                .map(|d| d.position_frames as f64 / d.file_sample_rate)
        };
        Self {
            deck_a_seconds: seconds(0),
            deck_b_seconds: seconds(1),
            crossfader: snapshot.mixer.crossfader,
        }
    }
}

/// What one video deck is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VideoDeckState {
    /// No clip.
    #[default]
    Empty,
    /// A clip is open but the deck has no track.
    Idle,
    /// The deck is before the clip's offset.
    Waiting,
    Showing,
    Ended,
    Failed,
}

impl VideoDeckState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Idle => "idle",
            Self::Waiting => "waiting",
            Self::Showing => "showing",
            Self::Ended => "ended",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VideoDeckStatus {
    /// The configured clip; empty for none.
    pub path: String,
    /// A clip is open and has not failed.
    pub ready: bool,
    pub state: VideoDeckState,
    /// Why the clip failed; empty when fine.
    pub error: String,
}

/// Owns the engine while video is enabled.
#[derive(Default)]
pub(super) struct Renderer {
    ffmpeg: Option<OsString>,
    engine: Option<VideoEngine>,
    /// The settings and reload count the engine was brought in line with.
    applied: Option<(VideoPrefs, u64)>,
}

impl Renderer {
    /// Uses this ffmpeg instead of `OPENMIXER_FFMPEG` / `PATH`, from the next load on.
    pub fn set_ffmpeg_binary(&mut self, binary: OsString) {
        self.ffmpeg = Some(binary);
        self.engine = None;
    }

    pub fn running(&self) -> bool {
        self.engine.is_some()
    }

    /// Opens, re-times or drops the clips to match `prefs`. Unchanged settings do nothing; a new
    /// `reload` count reopens both clips.
    pub fn reconcile(&mut self, prefs: &VideoPrefs, reload: u64) {
        if !prefs.enabled {
            self.engine = None;
            self.applied = None;
            return;
        }
        let previous = self.applied.take();
        let geometry = |p: &VideoPrefs| (p.width, p.height, p.fps);
        let rebuild = self.engine.is_none()
            || previous
                .as_ref()
                .is_none_or(|(old, _)| geometry(old) != geometry(prefs));
        if rebuild {
            self.engine = Some(self.new_engine(prefs));
        }
        let Some(engine) = self.engine.as_mut() else {
            return;
        };
        for side in [DeckSide::A, DeckSide::B] {
            let (path, offset) = clip_of(prefs, side);
            let reopen = rebuild
                || previous
                    .as_ref()
                    .is_none_or(|(old, n)| *n != reload || clip_of(old, side).0 != path);
            if !reopen {
                engine.set_timing(side, offset, prefs.loop_clips);
            } else if path.is_empty() {
                engine.unload(side);
            } else {
                let mut clip = ClipConfig::new(path);
                clip.offset_seconds = offset;
                clip.loop_clip = prefs.loop_clips;
                // The failure is also the deck's status, which is what the page shows.
                if let Err(error) = engine.load(side, &clip) {
                    tracing::warn!(path, %error, "video clip");
                }
            }
        }
        self.applied = Some((prefs.clone(), reload));
    }

    fn new_engine(&self, prefs: &VideoPrefs) -> VideoEngine {
        // The settings are bounded well inside the engine's limits.
        let config =
            OutputConfig::new(prefs.width, prefs.height, f64::from(prefs.fps)).unwrap_or_default();
        let engine = VideoEngine::new(config);
        match &self.ffmpeg {
            Some(binary) => engine.with_ffmpeg_binary(binary),
            None => engine,
        }
    }

    /// The mixed frame for these positions; `None` while disabled.
    pub fn render(&mut self, inputs: VideoInputs) -> Option<VideoFrame> {
        let engine = self.engine.as_mut()?;
        let frame = engine.tick(
            inputs.deck_a_seconds,
            inputs.deck_b_seconds,
            inputs.crossfader,
        );
        Some(frame.clone())
    }

    pub fn deck_status(&self, prefs: &VideoPrefs, side: DeckSide) -> VideoDeckStatus {
        let path = clip_of(prefs, side).0.to_owned();
        let Some(engine) = &self.engine else {
            return VideoDeckStatus {
                path,
                ..VideoDeckStatus::default()
            };
        };
        let (state, error) = match engine.status(side) {
            DeckStatus::Empty => (VideoDeckState::Empty, String::new()),
            DeckStatus::Idle => (VideoDeckState::Idle, String::new()),
            DeckStatus::Waiting => (VideoDeckState::Waiting, String::new()),
            DeckStatus::Showing { .. } => (VideoDeckState::Showing, String::new()),
            DeckStatus::Ended => (VideoDeckState::Ended, String::new()),
            DeckStatus::Failed(error) => (VideoDeckState::Failed, error.to_string()),
        };
        VideoDeckStatus {
            path,
            ready: !matches!(state, VideoDeckState::Empty | VideoDeckState::Failed),
            state,
            error,
        }
    }

    /// What to tell the user beyond the deck errors; empty when there is nothing.
    pub fn hint(&self) -> &'static str {
        let missing = self.engine.as_ref().is_some_and(|engine| {
            [DeckSide::A, DeckSide::B]
                .into_iter()
                .any(|side| *engine.status(side) == DeckStatus::Failed(VideoError::FfmpegMissing))
        });
        if missing {
            FFMPEG_HINT
        } else {
            ""
        }
    }
}

fn clip_of(prefs: &VideoPrefs, side: DeckSide) -> (&str, f64) {
    match side {
        DeckSide::A => (&prefs.deck_a_path, prefs.deck_a_offset_seconds),
        DeckSide::B => (&prefs.deck_b_path, prefs.deck_b_offset_seconds),
    }
}
