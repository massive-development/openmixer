//! The DMX section: the node, the fixture patch and what the fixtures show. Edits are stored in
//! the `dmx` preferences section and pushed to the app through [`DmxHost`]. No network here.

use super::lighting::parse_color;
use super::{set_if_changed, SettingsError, SettingsResult};
use crate::preferences::{
    DmxPrefs, Preferences, MAX_DMX_PRIORITY, MAX_LIGHTING_SENSITIVITY, MIN_DMX_FPS,
    MIN_LIGHTING_SENSITIVITY,
};
use om_lighting::dmx::{validate_patch, DmxProtocol, Fixture, MAX_DMX_FPS};
use std::hash::{BuildHasher, RandomState};
use std::ops::RangeInclusive;

/// What the DMX section needs from the app.
pub trait DmxHost {
    /// Pushes the stored settings; a changed `enabled` starts or stops the output.
    fn apply(&mut self, prefs: &DmxPrefs);
}

pub struct DmxSettingsPage<'a> {
    prefs: &'a mut Preferences,
    host: &'a mut dyn DmxHost,
}

impl<'a> DmxSettingsPage<'a> {
    pub fn new(prefs: &'a mut Preferences, host: &'a mut dyn DmxHost) -> Self {
        Self { prefs, host }
    }

    pub fn set_enabled(&mut self, on: bool) -> SettingsResult<bool> {
        self.edit(|d| {
            if on && d.cid.is_empty() {
                d.cid = new_cid();
            }
            set_if_changed(&mut d.enabled, on);
        })
    }

    pub fn set_protocol(&mut self, protocol: DmxProtocol) -> SettingsResult<bool> {
        self.edit(|d| d.protocol = protocol)
    }

    pub fn set_host(&mut self, host: &str) -> SettingsResult<bool> {
        let host = host.trim();
        if !host.is_empty() {
            om_lighting::udp_host(host).map_err(|e| SettingsError::Lighting(e.to_string()))?;
        }
        self.edit(|d| host.clone_into(&mut d.host))
    }

    pub fn set_multicast(&mut self, on: bool) -> SettingsResult<bool> {
        self.edit(|d| d.multicast = on)
    }

    pub fn set_priority(&mut self, priority: u32) -> SettingsResult<bool> {
        let priority = within(priority, 0..=MAX_DMX_PRIORITY, "priority")?;
        self.edit(|d| d.priority = priority)
    }

    pub fn set_fps(&mut self, fps: u32) -> SettingsResult<bool> {
        let fps = within(fps, MIN_DMX_FPS..=MAX_DMX_FPS, "frame rate")?;
        self.edit(|d| d.fps = fps)
    }

    pub fn set_brightness(&mut self, brightness: u32) -> SettingsResult<bool> {
        let brightness = within(brightness, 0..=255, "brightness")?;
        self.edit(|d| d.brightness = brightness)
    }

    pub fn set_sensitivity(&mut self, percent: u32) -> SettingsResult<bool> {
        let range = MIN_LIGHTING_SENSITIVITY..=MAX_LIGHTING_SENSITIVITY;
        let percent = within(percent, range, "sensitivity")?;
        self.edit(|d| d.sensitivity = percent)
    }

    pub fn set_max_flashes(&mut self, flashes: u32) -> SettingsResult<bool> {
        let range = om_lighting::MIN_FLASHES..=om_lighting::MAX_FLASHES;
        let flashes = within(flashes, range, "maximum flashes")?;
        self.edit(|d| d.max_flashes = flashes)
    }

    pub fn set_auto_gain(&mut self, on: bool) -> SettingsResult<bool> {
        self.edit(|d| d.auto_gain = on)
    }

    /// `color` is `#rrggbb`.
    pub fn set_deck_color(&mut self, deck: usize, color: &str) -> SettingsResult<bool> {
        let color = parse_color(color)
            .ok_or_else(|| SettingsError::Lighting("deck color must be #rrggbb".into()))?;
        if deck >= self.prefs.dmx.deck_colors.len() {
            return Err(SettingsError::Lighting("no such deck".into()));
        }
        self.edit(|d| d.deck_colors[deck] = color)
    }

    /// Replaces the whole patch.
    pub fn set_fixtures(&mut self, fixtures: Vec<Fixture>) -> SettingsResult<bool> {
        validate_patch(&fixtures).map_err(SettingsError::Lighting)?;
        self.edit(|d| d.fixtures = fixtures)
    }

    /// An edit that would leave an enabled output unable to run is refused.
    fn edit(&mut self, f: impl FnOnce(&mut DmxPrefs)) -> SettingsResult<bool> {
        let mut next = self.prefs.dmx.clone();
        f(&mut next);
        if next.enabled {
            next.ready().map_err(SettingsError::Lighting)?;
        }
        let changed = next != self.prefs.dmx;
        if changed {
            self.prefs.dmx = next;
        }
        self.host.apply(&self.prefs.dmx);
        Ok(changed)
    }
}

/// Random enough to tell one sender from another on a lighting network; not a secret.
fn new_cid() -> String {
    let word = |n: u64| RandomState::new().hash_one(n);
    format!("{:016x}{:016x}", word(1), word(2))
}

fn within<T>(value: u32, range: RangeInclusive<T>, what: &str) -> SettingsResult<T>
where
    T: TryFrom<u32> + PartialOrd + Copy + std::fmt::Display,
{
    T::try_from(value)
        .ok()
        .filter(|v| range.contains(v))
        .ok_or_else(|| {
            let (lo, hi) = (range.start(), range.end());
            SettingsError::Lighting(format!("{what} must be between {lo} and {hi}"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preferences::valid_cid;

    #[derive(Default)]
    struct Host(Vec<DmxPrefs>);

    impl DmxHost for Host {
        fn apply(&mut self, prefs: &DmxPrefs) {
            self.0.push(prefs.clone());
        }
    }

    #[test]
    fn enabling_needs_a_node_unless_sacn_multicasts() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = DmxSettingsPage::new(&mut prefs, &mut host);
        assert!(page.set_enabled(true).is_err());
        assert!(page.set_protocol(DmxProtocol::Sacn).unwrap());
        assert!(page.set_enabled(true).unwrap());
        // Switching to unicast without a host would leave a dead output.
        assert!(page.set_multicast(false).is_err());
        assert!(page.set_host("10.0.0.9").unwrap());
        assert!(page.set_multicast(false).unwrap());
        assert!(valid_cid(&prefs.dmx.cid));
    }

    #[test]
    fn out_of_range_edits_are_refused_and_store_nothing() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = DmxSettingsPage::new(&mut prefs, &mut host);
        assert!(page.set_fps(45).is_err());
        assert!(page.set_priority(201).is_err());
        assert!(page.set_brightness(256).is_err());
        assert!(page.set_max_flashes(11).is_err());
        assert!(page.set_deck_color(4, "#000000").is_err());
        assert!(page.set_host("http://x").is_err());
        let bad = Fixture {
            address: 513,
            ..Fixture::default()
        };
        assert!(page.set_fixtures(vec![bad]).is_err());
        assert_eq!(prefs.dmx, DmxPrefs::default());
        assert!(host.0.is_empty());
    }

    #[test]
    fn the_patch_is_replaced_whole() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = DmxSettingsPage::new(&mut prefs, &mut host);
        assert!(page.set_fixtures(Vec::new()).unwrap());
        assert!(page.set_deck_color(1, "#ff0080").unwrap());
        assert!(prefs.dmx.fixtures.is_empty());
        assert_eq!(prefs.dmx.deck_colors[1], [255, 0, 128]);
    }
}
