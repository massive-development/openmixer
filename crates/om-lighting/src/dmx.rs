//! DMX over the network: fixture patching, what each fixture follows, and the Art-Net and sACN
//! (E1.31) packets. Written from the public Art-Net 4 and ANSI E1.31 descriptions; no third-party
//! code. Pure: the app owns the sockets.

mod packet;
mod show;

pub use packet::{artnet_dmx, sacn_data, sacn_multicast, SacnSource, ARTNET_PORT, SACN_PORT};
pub use show::{render_universes, ShowInput};

use serde::{Deserialize, Serialize};

/// Slots in a DMX universe.
pub const UNIVERSE_SIZE: usize = 512;
/// Universes are numbered from 1; Art-Net's 15-bit Port-Address is one less.
pub const MAX_UNIVERSE: u16 = 32_768;
pub const MAX_FIXTURES: usize = 64;
pub const MAX_FIXTURE_COUNT: u16 = 170;
/// DMX512 refreshes at most 44 times a second over a full universe.
pub const MAX_DMX_FPS: u8 = 44;

/// The wire protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum DmxProtocol {
    #[default]
    ArtNet,
    Sacn,
}

/// The channels a fixture has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum FixtureProfile {
    Dimmer,
    #[default]
    Rgb,
    Rgbw,
    DimmerRgb,
}

impl FixtureProfile {
    pub const fn channels(self) -> u16 {
        match self {
            Self::Dimmer => 1,
            Self::Rgb => 3,
            Self::Rgbw | Self::DimmerRgb => 4,
        }
    }
}

/// What drives a fixture's intensity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum FixtureFollow {
    /// The overall master level.
    #[default]
    Level,
    Bass,
    Mid,
    High,
    /// A pulse on each beat of the loudest deck; on peaks without a beat grid.
    Beat,
    /// The 16 spectrum bands, spread low to high across the fixtures of the patch entry.
    Spectrum,
}

/// `count` identical fixtures, back to back from `address`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fixture {
    pub universe: u16,
    /// The first channel, 1 to 512.
    pub address: u16,
    pub count: u16,
    pub profile: FixtureProfile,
    pub follow: FixtureFollow,
}

impl Default for Fixture {
    fn default() -> Self {
        Self {
            universe: 1,
            address: 1,
            count: 1,
            profile: FixtureProfile::default(),
            follow: FixtureFollow::default(),
        }
    }
}

impl Fixture {
    /// The last channel the entry uses.
    pub fn last_channel(&self) -> u32 {
        let width = u32::from(self.count) * u32::from(self.profile.channels());
        (u32::from(self.address) + width).saturating_sub(1)
    }

    fn overlaps(&self, other: &Self) -> bool {
        self.universe == other.universe
            && u32::from(self.address) <= other.last_channel()
            && u32::from(other.address) <= self.last_channel()
    }
}

/// Why a patch cannot be used, in words for the settings page.
pub fn validate_patch(patch: &[Fixture]) -> Result<(), String> {
    if patch.len() > MAX_FIXTURES {
        return Err(format!("At most {MAX_FIXTURES} patch entries."));
    }
    for (index, fixture) in patch.iter().enumerate() {
        let row = index + 1;
        if !(1..=MAX_UNIVERSE).contains(&fixture.universe) {
            return Err(format!("Row {row}: the universe is 1 to {MAX_UNIVERSE}."));
        }
        if !(1..=MAX_FIXTURE_COUNT).contains(&fixture.count) {
            return Err(format!("Row {row}: the count is 1 to {MAX_FIXTURE_COUNT}."));
        }
        if fixture.address == 0 || fixture.last_channel() > UNIVERSE_SIZE as u32 {
            return Err(format!(
                "Row {row}: the channels must stay within 1 to {UNIVERSE_SIZE}."
            ));
        }
        if let Some(other) = patch[..index].iter().position(|f| f.overlaps(fixture)) {
            return Err(format!("Row {row} overlaps row {}.", other + 1));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(address: u16, count: u16, profile: FixtureProfile) -> Fixture {
        Fixture {
            address,
            count,
            profile,
            ..Fixture::default()
        }
    }

    #[test]
    fn a_patch_stays_inside_its_universe() {
        assert!(validate_patch(&[at(510, 1, FixtureProfile::Rgb)]).is_ok());
        assert!(validate_patch(&[at(511, 1, FixtureProfile::Rgb)]).is_err());
        assert!(validate_patch(&[at(0, 1, FixtureProfile::Dimmer)]).is_err());
        assert!(validate_patch(&[at(1, 0, FixtureProfile::Dimmer)]).is_err());
        let mut far = at(1, 1, FixtureProfile::Dimmer);
        far.universe = 0;
        assert!(validate_patch(&[far]).is_err());
    }

    #[test]
    fn entries_must_not_share_channels() {
        let a = at(1, 2, FixtureProfile::Rgb);
        assert!(validate_patch(&[a, at(7, 1, FixtureProfile::Rgb)]).is_ok());
        let error = validate_patch(&[a, at(6, 1, FixtureProfile::Dimmer)]).unwrap_err();
        assert_eq!(error, "Row 2 overlaps row 1.");
        let mut other = a;
        other.universe = 2;
        assert!(validate_patch(&[a, other]).is_ok());
    }

    #[test]
    fn the_choices_serialize_in_camel_case() {
        let fixture = Fixture {
            profile: FixtureProfile::DimmerRgb,
            ..Fixture::default()
        };
        assert_eq!(
            serde_json::to_string(&fixture).unwrap(),
            r#"{"universe":1,"address":1,"count":1,"profile":"dimmerRgb","follow":"level"}"#
        );
        assert_eq!(
            serde_json::to_string(&DmxProtocol::ArtNet).unwrap(),
            r#""artNet""#
        );
    }
}
