//! The part that owns the [`VideoEngine`]: it brings the engine in line with the settings and
//! renders one frame. No threads, so the service and the tests drive it the same way.
//!
//! Threads: everything here may block (file reads, ffmpeg) and belongs on the video worker.

use om_core::{EngineSnapshot, XfaderAssign};
use om_ui::preferences::VideoPrefs;
use om_video::{
    ClipConfig, DeckInput, DeckSlot, DeckStatus, FadeSide, OutputConfig, VideoEngine, VideoError,
    VideoFrame, DECKS,
};
use std::ffi::OsString;

const FFMPEG_HINT: &str = "Video files need the ffmpeg program: install it or set \
                           OPENMIXER_FFMPEG to its path. PNG clips work without it.";

/// Where the four video decks and the mix stand.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoInputs {
    /// Video decks A to D, following audio decks 1 to 4.
    pub decks: [DeckInput; DECKS],
    /// The mixer crossfader: 0 is all left, 1 all right.
    pub crossfader: f32,
}

impl Default for VideoInputs {
    fn default() -> Self {
        Self {
            decks: std::array::from_fn(|i| DeckInput::at(None, natural_side(i))),
            crossfader: 0.0,
        }
    }
}

/// Decks 1 and 3 sit left and 2 and 4 right, as on a four-deck mixer.
pub fn natural_side(deck: usize) -> FadeSide {
    if deck.is_multiple_of(2) {
        FadeSide::Left
    } else {
        FadeSide::Right
    }
}

impl VideoInputs {
    /// Video deck N follows audio deck N, in seconds of track time
    /// (`position_frames / file_sample_rate`). A channel assigned to a crossfader side shows on
    /// that side; one set to thru (the default) shows on its natural side, so the crossfader
    /// still fades the picture. The crossfader is its `0..=1` position, taken linearly: the
    /// audio curve and the channel faders do not shape the picture.
    pub fn from_snapshot(snapshot: &EngineSnapshot) -> Self {
        let input = |index: usize| {
            let position = snapshot
                .decks
                .get(index)
                .filter(|d| d.loaded && d.file_sample_rate > 0.0)
                .map(|d| d.position_frames as f64 / d.file_sample_rate);
            let side = match snapshot.mixer.channels.get(index).map(|c| c.assign) {
                Some(XfaderAssign::Left) => FadeSide::Left,
                Some(XfaderAssign::Right) => FadeSide::Right,
                _ => natural_side(index),
            };
            DeckInput::at(position, side)
        };
        Self {
            decks: std::array::from_fn(input),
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
    /// The first picture is still being decoded.
    Loading,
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
            Self::Loading => "loading",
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
        for slot in DeckSlot::ALL {
            let (path, offset) = clip_of(prefs, slot);
            let reopen = rebuild
                || previous
                    .as_ref()
                    .is_none_or(|(old, n)| *n != reload || clip_of(old, slot).0 != path);
            if !reopen {
                engine.set_timing(slot, offset, prefs.loop_clips);
            } else if path.is_empty() {
                engine.unload(slot);
            } else {
                let mut clip = ClipConfig::new(path);
                clip.offset_seconds = offset;
                clip.loop_clip = prefs.loop_clips;
                // The failure is also the deck's status, which is what the page shows.
                if let Err(error) = engine.load(slot, &clip) {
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
        let frame = engine.tick(&inputs.decks, inputs.crossfader);
        Some(frame.clone())
    }

    pub fn deck_status(&self, prefs: &VideoPrefs, slot: DeckSlot) -> VideoDeckStatus {
        let path = clip_of(prefs, slot).0.to_owned();
        let Some(engine) = &self.engine else {
            return VideoDeckStatus {
                path,
                ..VideoDeckStatus::default()
            };
        };
        let (state, error) = match engine.status(slot) {
            DeckStatus::Empty => (VideoDeckState::Empty, String::new()),
            DeckStatus::Idle => (VideoDeckState::Idle, String::new()),
            DeckStatus::Loading => (VideoDeckState::Loading, String::new()),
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
            DeckSlot::ALL
                .into_iter()
                .any(|slot| *engine.status(slot) == DeckStatus::Failed(VideoError::FfmpegMissing))
        });
        if missing {
            FFMPEG_HINT
        } else {
            ""
        }
    }
}

fn clip_of(prefs: &VideoPrefs, slot: DeckSlot) -> (&str, f64) {
    let deck = &prefs.decks[slot.index()];
    (&deck.path, deck.offset_seconds)
}
