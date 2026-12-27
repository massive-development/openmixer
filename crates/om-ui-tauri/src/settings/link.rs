//! The Link page's wire formats.

use serde::{Deserialize, Serialize};

/// What the Ableton Link output is doing.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkStatusDto {
    pub running: bool,
    /// Other apps in the session.
    pub peers: u64,
    pub bpm: f64,
    /// 1-based deck leading the session.
    pub deck: Option<usize>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LinkPage {
    pub enabled: bool,
    /// Milliseconds the beat is moved later (negative = earlier).
    pub offset_ms: i16,
    pub max_offset_ms: i16,
    pub status: LinkStatusDto,
}

/// One edit of the Link page.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "field", rename_all = "camelCase", deny_unknown_fields)]
pub enum LinkChange {
    Enable { value: bool },
    Offset { value: i32 },
}

#[cfg(test)]
mod tests {
    use super::*;

    // The same literals are sent by `web/src/lib/settings/LinkPage.svelte`.
    #[test]
    fn every_change_the_page_sends_reads() {
        let read = |json: &str| serde_json::from_str::<LinkChange>(json);
        assert_eq!(
            read(r#"{"field":"enable","value":true}"#).unwrap(),
            LinkChange::Enable { value: true }
        );
        assert_eq!(
            read(r#"{"field":"offset","value":-20}"#).unwrap(),
            LinkChange::Offset { value: -20 }
        );
        assert!(read(r#"{"field":"offset","value":1.5}"#).is_err());
    }
}
