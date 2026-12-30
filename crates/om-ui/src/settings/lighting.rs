//! The Lighting section: the WLED device, how it is driven and the manual spectrum. Each accepted
//! edit is stored in the `lighting` preferences section and pushed to the app through
//! [`LightingHost`]. Nothing here touches the network.

use super::{set_if_changed, SettingsError, SettingsResult};
use crate::preferences::{
    validate_lighting_host, LightingPrefs, Preferences, MAX_LIGHTING_FPS, MAX_LIGHTING_GAMMA,
    MAX_LIGHTING_SENSITIVITY, MIN_LIGHTING_FPS, MIN_LIGHTING_GAMMA, MIN_LIGHTING_SENSITIVITY,
};
use om_lighting::{LightingMode, LightingPattern, BAND_COUNT, MAX_LED_COUNT};
use std::ops::RangeInclusive;

/// What the Lighting section needs from the app.
pub trait LightingHost {
    /// Pushes the stored settings.
    fn apply(&mut self, prefs: &LightingPrefs);
    /// Starts or stops the output now.
    fn set_enabled(&mut self, on: bool);
}

pub struct LightingSettingsPage<'a> {
    prefs: &'a mut Preferences,
    host: &'a mut dyn LightingHost,
}

impl<'a> LightingSettingsPage<'a> {
    pub fn new(prefs: &'a mut Preferences, host: &'a mut dyn LightingHost) -> Self {
        Self { prefs, host }
    }

    pub fn settings(&self) -> &LightingPrefs {
        &self.prefs.lighting
    }

    /// Turning on needs a usable host. True when the stored value changed; the output follows
    /// either way.
    pub fn set_enabled(&mut self, on: bool) -> SettingsResult<bool> {
        if on {
            validate_lighting_host(&self.prefs.lighting.host).map_err(SettingsError::Lighting)?;
        }
        let changed = self.edit(|l| set_if_changed(&mut l.enabled, on))?;
        self.host.set_enabled(on);
        Ok(changed)
    }

    /// A host name or IP address, optionally with `:port`.
    pub fn set_host(&mut self, host: &str) -> SettingsResult<bool> {
        let host = host.trim();
        validate_lighting_host(host).map_err(SettingsError::Lighting)?;
        self.edit(|l| set_if_changed(&mut l.host, host.to_owned()))
    }

    pub fn set_ddp_port(&mut self, port: u32) -> SettingsResult<bool> {
        let port = within(port, 1..=u16::MAX, "DDP port")?;
        self.edit(|l| set_if_changed(&mut l.ddp_port, port))
    }

    pub fn set_sync_port(&mut self, port: u32) -> SettingsResult<bool> {
        let port = within(port, 1..=u16::MAX, "sound sync port")?;
        self.edit(|l| set_if_changed(&mut l.sync_port, port))
    }

    pub fn set_mode(&mut self, mode: LightingMode) -> SettingsResult<bool> {
        self.edit(|l| set_if_changed(&mut l.mode, mode))
    }

    pub fn set_pattern(&mut self, pattern: LightingPattern) -> SettingsResult<bool> {
        self.edit(|l| set_if_changed(&mut l.pattern, pattern))
    }

    /// 0 takes the count from the device.
    pub fn set_led_count(&mut self, count: u32) -> SettingsResult<bool> {
        let count = within(count, 0..=MAX_LED_COUNT, "LED count")?;
        self.edit(|l| set_if_changed(&mut l.led_count, count))
    }

    pub fn set_brightness(&mut self, brightness: u32) -> SettingsResult<bool> {
        let brightness = within(brightness, 0..=u8::MAX, "brightness")?;
        self.edit(|l| set_if_changed(&mut l.brightness, brightness))
    }

    pub fn set_fps(&mut self, fps: u32) -> SettingsResult<bool> {
        let fps = within(fps, MIN_LIGHTING_FPS..=MAX_LIGHTING_FPS, "frame rate")?;
        self.edit(|l| set_if_changed(&mut l.fps, fps))
    }

    pub fn set_gamma(&mut self, gamma: f32) -> SettingsResult<bool> {
        // NaN is in no range, so it is refused too.
        if !(MIN_LIGHTING_GAMMA..=MAX_LIGHTING_GAMMA).contains(&gamma) {
            return Err(SettingsError::InvalidValue { field: "gamma" });
        }
        self.edit(|l| set_if_changed(&mut l.gamma, gamma))
    }

    /// Percent.
    pub fn set_sensitivity(&mut self, percent: u32) -> SettingsResult<bool> {
        let range = MIN_LIGHTING_SENSITIVITY..=MAX_LIGHTING_SENSITIVITY;
        let percent = within(percent, range, "sensitivity")?;
        self.edit(|l| set_if_changed(&mut l.sensitivity, percent))
    }

    pub fn set_max_flashes(&mut self, flashes: u32) -> SettingsResult<bool> {
        let range = om_lighting::MIN_FLASHES..=om_lighting::MAX_FLASHES;
        let flashes = within(flashes, range, "maximum flashes")?;
        self.edit(|l| set_if_changed(&mut l.max_flashes, flashes))
    }

    pub fn set_auto_gain(&mut self, on: bool) -> SettingsResult<bool> {
        self.edit(|l| set_if_changed(&mut l.auto_gain, on))
    }

    pub fn set_sync_multicast(&mut self, on: bool) -> SettingsResult<bool> {
        self.edit(|l| set_if_changed(&mut l.sync_multicast, on))
    }

    pub fn set_mirror(&mut self, on: bool) -> SettingsResult<bool> {
        self.edit(|l| set_if_changed(&mut l.mirror, on))
    }

    pub fn set_reverse(&mut self, on: bool) -> SettingsResult<bool> {
        self.edit(|l| set_if_changed(&mut l.reverse, on))
    }

    pub fn set_manual_spectrum(&mut self, on: bool) -> SettingsResult<bool> {
        self.edit(|l| set_if_changed(&mut l.manual_spectrum, on))
    }

    pub fn set_band_level(&mut self, index: usize, level: u32) -> SettingsResult<bool> {
        check_band(index)?;
        let level = within(level, 0..=u8::MAX, "band level")?;
        self.edit(|l| set_if_changed(&mut l.band_levels[index], level))
    }

    /// `color` is `#rrggbb`.
    pub fn set_band_color(&mut self, index: usize, color: &str) -> SettingsResult<bool> {
        check_band(index)?;
        let color = parse_color(color)
            .ok_or_else(|| SettingsError::Lighting("band color must be #rrggbb".to_owned()))?;
        self.edit(|l| set_if_changed(&mut l.band_colors[index], color))
    }

    fn edit(&mut self, f: impl FnOnce(&mut LightingPrefs) -> bool) -> SettingsResult<bool> {
        let changed = f(&mut self.prefs.lighting);
        if changed {
            self.host.apply(&self.prefs.lighting);
        }
        Ok(changed)
    }
}

/// `value` in the stored type, when it lies in `range`.
fn within<T>(value: u32, range: RangeInclusive<T>, field: &'static str) -> SettingsResult<T>
where
    T: TryFrom<u32> + PartialOrd,
{
    T::try_from(value)
        .ok()
        .filter(|v| range.contains(v))
        .ok_or(SettingsError::InvalidValue { field })
}

fn check_band(index: usize) -> SettingsResult<()> {
    if index < BAND_COUNT {
        Ok(())
    } else {
        Err(SettingsError::InvalidValue { field: "band" })
    }
}

pub(super) fn parse_color(text: &str) -> Option<[u8; 3]> {
    let hex = text.strip_prefix('#')?;
    // `from_str_radix` alone would take a sign.
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let [_, r, g, b] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some([r, g, b])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Host {
        applied: Vec<LightingPrefs>,
        switched: Vec<bool>,
    }

    impl LightingHost for Host {
        fn apply(&mut self, prefs: &LightingPrefs) {
            self.applied.push(prefs.clone());
        }

        fn set_enabled(&mut self, on: bool) {
            self.switched.push(on);
        }
    }

    #[test]
    fn edits_store_and_apply_only_on_change() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = LightingSettingsPage::new(&mut prefs, &mut host);
        assert!(page.set_host(" wled.local ").unwrap());
        assert!(!page.set_host("wled.local").unwrap());
        assert!(page.set_ddp_port(1).unwrap());
        assert!(page.set_sync_port(65_535).unwrap());
        assert!(page.set_mode(LightingMode::Pixels).unwrap());
        assert!(page.set_pattern(LightingPattern::Pulse).unwrap());
        assert!(page.set_led_count(2_048).unwrap());
        assert!(page.set_brightness(0).unwrap());
        assert!(page.set_fps(60).unwrap());
        assert!(page.set_gamma(0.5).unwrap());
        assert!(page.set_sensitivity(25).unwrap());
        assert!(page.set_auto_gain(false).unwrap());
        assert!(page.set_sync_multicast(false).unwrap());
        assert!(page.set_mirror(true).unwrap());
        assert!(page.set_reverse(true).unwrap());
        assert!(page.set_manual_spectrum(true).unwrap());
        assert!(!page.set_manual_spectrum(true).unwrap());
        assert_eq!(host.applied.len(), 15);
        assert_eq!(host.applied.last(), Some(&prefs.lighting));
        assert!(host.switched.is_empty());
        assert_eq!(prefs.lighting.host, "wled.local");
    }

    #[test]
    fn enabling_needs_a_host_and_always_tells_the_app() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = LightingSettingsPage::new(&mut prefs, &mut host);
        assert!(page.set_enabled(true).is_err());
        assert!(!page.settings().enabled);
        assert!(!page.set_enabled(false).unwrap());
        page.set_host("10.0.0.2").unwrap();
        assert!(page.set_enabled(true).unwrap());
        assert!(!page.set_enabled(true).unwrap());
        assert_eq!(host.switched, [false, true, true]);
        assert_eq!(host.applied.len(), 2);
        assert!(prefs.lighting.enabled);
    }

    #[test]
    fn refused_values_change_nothing() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = LightingSettingsPage::new(&mut prefs, &mut host);
        for bad in ["", "  ", "not a host", "http://x", "a/b", "x:0"] {
            let error = page.set_host(bad).unwrap_err();
            assert!(!error.to_string().is_empty(), "{bad}");
        }
        for bad in [0, 65_536, u32::MAX] {
            assert!(page.set_ddp_port(bad).is_err(), "{bad}");
            assert!(page.set_sync_port(bad).is_err(), "{bad}");
        }
        assert!(page.set_led_count(2_049).is_err());
        assert!(page.set_brightness(256).is_err());
        assert!(page.set_fps(0).is_err() && page.set_fps(61).is_err());
        for bad in [0.4, 4.1, f32::NAN, f32::INFINITY] {
            assert!(page.set_gamma(bad).is_err(), "{bad}");
        }
        assert!(page.set_sensitivity(24).is_err() && page.set_sensitivity(201).is_err());
        assert!(page.set_max_flashes(0).is_err() && page.set_max_flashes(11).is_err());
        assert!(page.set_band_level(16, 1).is_err());
        assert!(page.set_band_level(0, 256).is_err());
        assert!(page.set_band_color(16, "#000000").is_err());
        for bad in [
            "", "000000", "#00000", "#0000000", "#+00000", "#gggggg", "#ééé",
        ] {
            assert!(page.set_band_color(0, bad).is_err(), "{bad}");
        }
        assert_eq!(prefs.lighting, LightingPrefs::default());
        assert!(host.applied.is_empty() && host.switched.is_empty());
    }

    #[test]
    fn band_edits_touch_only_their_slot() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = LightingSettingsPage::new(&mut prefs, &mut host);
        assert!(page.set_band_level(15, 255).unwrap());
        assert!(page.set_band_color(2, "#0aBcFf").unwrap());
        assert!(!page.set_band_color(2, "#0ABCFF").unwrap());
        let mut expected = LightingPrefs::default();
        expected.band_levels[15] = 255;
        expected.band_colors[2] = [0x0a, 0xbc, 0xff];
        assert_eq!(prefs.lighting, expected);
        assert_eq!(host.applied.len(), 2);
    }
}
