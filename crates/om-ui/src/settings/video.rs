//! The Video section: enable, a clip and offset per deck, looping and the output size and rate.
//! Each accepted edit is stored in the `video` preferences section and pushed to the app through
//! [`VideoHost::apply`], which applies it live. Live status and frames come from the app.

use super::{set_if_changed, SettingsError, SettingsResult};
use crate::preferences::{
    Preferences, VideoPrefs, MAX_VIDEO_FPS, MAX_VIDEO_HEIGHT, MAX_VIDEO_OFFSET_SECONDS,
    MAX_VIDEO_WIDTH, MIN_VIDEO_FPS, MIN_VIDEO_HEIGHT, MIN_VIDEO_WIDTH, VIDEO_DECKS,
};

/// What the Video section needs from the app.
pub trait VideoHost {
    /// Pushes the stored settings; called after every change.
    fn apply(&mut self, prefs: &VideoPrefs);
}

pub struct VideoSettingsPage<'a> {
    prefs: &'a mut Preferences,
    host: &'a mut dyn VideoHost,
}

impl<'a> VideoSettingsPage<'a> {
    pub fn new(prefs: &'a mut Preferences, host: &'a mut dyn VideoHost) -> Self {
        Self { prefs, host }
    }

    pub fn settings(&self) -> &VideoPrefs {
        &self.prefs.video
    }

    pub fn set_enabled(&mut self, enabled: bool) -> SettingsResult<bool> {
        self.edit(|v| set_if_changed(&mut v.enabled, enabled))
    }

    /// `deck` counts from 0 (deck A). Empty removes the clip; a missing file is kept, so it
    /// loads when it appears.
    pub fn set_deck_path(&mut self, deck: usize, path: &str) -> SettingsResult<bool> {
        let deck = valid_deck(deck)?;
        let path = valid_path(path)?;
        self.edit(|v| set_if_changed(&mut v.decks[deck].path, path))
    }

    pub fn set_deck_offset_seconds(&mut self, deck: usize, seconds: f64) -> SettingsResult<bool> {
        let deck = valid_deck(deck)?;
        let seconds = valid_offset(seconds)?;
        self.edit(|v| set_if_changed(&mut v.decks[deck].offset_seconds, seconds))
    }

    pub fn set_loop_clips(&mut self, loop_clips: bool) -> SettingsResult<bool> {
        self.edit(|v| set_if_changed(&mut v.loop_clips, loop_clips))
    }

    pub fn set_width(&mut self, width: u32) -> SettingsResult<bool> {
        let width = within("width", width, MIN_VIDEO_WIDTH, MAX_VIDEO_WIDTH)?;
        self.edit(|v| set_if_changed(&mut v.width, width))
    }

    pub fn set_height(&mut self, height: u32) -> SettingsResult<bool> {
        let height = within("height", height, MIN_VIDEO_HEIGHT, MAX_VIDEO_HEIGHT)?;
        self.edit(|v| set_if_changed(&mut v.height, height))
    }

    pub fn set_fps(&mut self, fps: u32) -> SettingsResult<bool> {
        let fps = within("frame rate", fps, MIN_VIDEO_FPS, MAX_VIDEO_FPS)?;
        self.edit(|v| set_if_changed(&mut v.fps, fps))
    }

    /// Empty is automatic. A display that is not connected is kept and waited for.
    pub fn set_output_display(&mut self, id: &str) -> SettingsResult<bool> {
        if id.contains('\0') {
            return Err(SettingsError::InvalidValue { field: "display" });
        }
        let id = id.to_owned();
        self.edit(|v| set_if_changed(&mut v.output_display, id))
    }

    pub fn set_output_fullscreen(&mut self, fullscreen: bool) -> SettingsResult<bool> {
        self.edit(|v| set_if_changed(&mut v.output_fullscreen, fullscreen))
    }

    fn edit(&mut self, f: impl FnOnce(&mut VideoPrefs) -> bool) -> SettingsResult<bool> {
        let changed = f(&mut self.prefs.video);
        if changed {
            self.host.apply(&self.prefs.video);
        }
        Ok(changed)
    }
}

fn valid_deck(deck: usize) -> SettingsResult<usize> {
    if deck < VIDEO_DECKS {
        Ok(deck)
    } else {
        Err(SettingsError::InvalidValue { field: "deck" })
    }
}

/// Surrounding white space is dropped (a pasted path often carries a newline).
fn valid_path(path: &str) -> SettingsResult<String> {
    if path.contains('\0') {
        return Err(SettingsError::InvalidValue { field: "clip path" });
    }
    Ok(path.trim().to_owned())
}

fn valid_offset(seconds: f64) -> SettingsResult<f64> {
    if seconds.is_finite() && (0.0..=MAX_VIDEO_OFFSET_SECONDS).contains(&seconds) {
        Ok(seconds)
    } else {
        Err(SettingsError::InvalidValue { field: "offset" })
    }
}

fn within(field: &'static str, value: u32, lo: u32, hi: u32) -> SettingsResult<u32> {
    if (lo..=hi).contains(&value) {
        Ok(value)
    } else {
        Err(SettingsError::InvalidValue { field })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Host(Vec<VideoPrefs>);
    impl VideoHost for Host {
        fn apply(&mut self, prefs: &VideoPrefs) {
            self.0.push(prefs.clone());
        }
    }

    #[test]
    fn edits_store_and_apply_only_on_change() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = VideoSettingsPage::new(&mut prefs, &mut host);
        assert!(page.set_enabled(true).unwrap());
        assert!(!page.set_enabled(true).unwrap());
        assert!(page.set_deck_path(0, " /clips/a.png\n").unwrap());
        assert!(!page.set_deck_path(0, "/clips/a.png").unwrap());
        assert!(page.set_deck_path(3, "/clips/d").unwrap());
        assert!(page.set_deck_offset_seconds(0, 2.5).unwrap());
        assert!(page.set_deck_offset_seconds(2, 4.0).unwrap());
        assert!(page.set_loop_clips(false).unwrap());
        assert!(page.set_width(1_280).unwrap());
        assert!(page.set_height(720).unwrap());
        assert!(page.set_fps(25).unwrap());
        assert!(page.set_output_display("HDMI-1@1920,0").unwrap());
        assert!(page.set_output_fullscreen(true).unwrap());
        assert!(!page.set_output_fullscreen(true).unwrap());
        assert_eq!(host.0.len(), 11);
        assert_eq!(prefs.video.decks[0].path, "/clips/a.png");
        assert_eq!(host.0.last(), Some(&prefs.video));
    }

    #[test]
    fn hostile_values_are_refused_and_change_nothing() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = VideoSettingsPage::new(&mut prefs, &mut host);
        assert!(page.set_deck_path(0, "a\0b").is_err());
        assert!(page.set_deck_path(VIDEO_DECKS, "a").is_err());
        assert!(page.set_deck_offset_seconds(VIDEO_DECKS, 1.0).is_err());
        for bad in [-1.0, f64::NAN, f64::INFINITY, 86_401.0] {
            assert!(page.set_deck_offset_seconds(0, bad).is_err(), "{bad}");
        }
        assert!(page.set_output_display("a\0b").is_err());
        assert!(page.set_width(159).is_err());
        assert!(page.set_width(1_921).is_err());
        assert!(page.set_height(119).is_err());
        assert!(page.set_height(1_081).is_err());
        assert!(page.set_fps(0).is_err());
        assert!(page.set_fps(61).is_err());
        assert!(host.0.is_empty());
        assert_eq!(prefs.video, VideoPrefs::default());
    }
}
