use crate::DvsError;
use std::fmt;
use std::str::FromStr;

/// How a deck follows the record.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DvsMode {
    /// The deck follows the needle's absolute position and speed.
    Absolute,
    /// The deck follows speed only; needle drops do not jump.
    Relative,
    /// The timecode is ignored.
    #[default]
    Internal,
    /// The input is passed through to the mixer channel (playing ordinary records).
    Thru,
}

impl DvsMode {
    const ALL: [Self; 4] = [Self::Absolute, Self::Relative, Self::Internal, Self::Thru];

    /// Stable numeric value, 0..=3.
    pub fn index(self) -> u8 {
        self as u8
    }

    /// Inverse of [`Self::index`].
    pub fn from_index(index: u8) -> Option<Self> {
        Self::ALL.get(usize::from(index)).copied()
    }

    /// From a control value, rounded; `None` outside 0..=3.
    pub fn from_value(value: f64) -> Option<Self> {
        let rounded = value.round();
        (0.0..=3.0)
            .contains(&rounded)
            .then(|| Self::from_index(rounded as u8))
            .flatten()
    }

    /// Lower-case name used in settings.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Absolute => "absolute",
            Self::Relative => "relative",
            Self::Internal => "internal",
            Self::Thru => "thru",
        }
    }
}

impl fmt::Display for DvsMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for DvsMode {
    type Err = DvsError;

    fn from_str(s: &str) -> Result<Self, DvsError> {
        Self::ALL
            .into_iter()
            .find(|m| m.as_str().eq_ignore_ascii_case(s.trim()))
            .ok_or_else(|| DvsError::Mode(s.to_owned()))
    }
}
