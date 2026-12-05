//! The live tiers on offer (`live-tiers.json` in the model folder): each tier has an id, a rank
//! (higher is better quality) and either the manifest of an openly licensed model that the
//! licence-gated `ModelInstaller` downloads, or a reason it is unavailable. Nothing is bundled:
//! a tier with no hosted model stays an empty slot until a manifest is published for it.

use crate::manifest::{ManifestError, ModelManifest};
use serde_json::{json, Value};
use thiserror::Error;

/// File name of the tier catalogue in the model folder.
pub const LIVE_TIERS_FILE: &str = "live-tiers.json";

/// Format version of [`LIVE_TIERS_FILE`].
pub const LIVE_TIERS_FORMAT: u64 = 1;

/// The reason a proposed tier slot carries until a model is hosted for it.
pub const UNHOSTED: &str = "unavailable until a model is hosted";

/// Where a tier's model comes from.
#[derive(Debug, Clone, PartialEq)]
pub enum TierModel {
    /// Downloaded through the installer; its contract says the segment length.
    Hosted(Box<ModelManifest>),
    /// No model to download; the text says why.
    Unavailable(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct LiveTier {
    /// Letters, digits, `.`, `_` and `-`.
    pub id: String,
    /// Higher is better quality; unique in a catalogue.
    pub rank: u32,
    pub model: TierModel,
}

/// Tiers best first.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveTierCatalog {
    tiers: Vec<LiveTier>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CatalogError {
    #[error("invalid JSON: {0}")]
    Json(String),
    #[error("unsupported tier catalogue format {0}")]
    Format(u64),
    #[error("tier catalogue has no tier list")]
    NoTiers,
    #[error("invalid tier id")]
    InvalidId,
    #[error("tier {0}: missing rank")]
    MissingRank(String),
    #[error("tier {0}: duplicate id or rank")]
    Duplicate(String),
    #[error("tier {0}: needs a model manifest or an unavailable reason")]
    NoModel(String),
    #[error("tier {id}: {error}")]
    Manifest { id: String, error: ManifestError },
}

fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

impl LiveTierCatalog {
    /// Sorts best first and checks ids and ranks are safe and unique.
    pub fn new(mut tiers: Vec<LiveTier>) -> Result<Self, CatalogError> {
        tiers.sort_by_key(|t| std::cmp::Reverse(t.rank));
        for (i, tier) in tiers.iter().enumerate() {
            if !is_safe_id(&tier.id) {
                return Err(CatalogError::InvalidId);
            }
            let clash = tiers[..i]
                .iter()
                .any(|t| t.id == tier.id || t.rank == tier.rank);
            if clash {
                return Err(CatalogError::Duplicate(tier.id.clone()));
            }
        }
        Ok(Self { tiers })
    }

    /// The design's proposed ladder: htdemucs at its full 7.8 s segment (`full`, hosted when the
    /// app has its manifest), htdemucs exported at a shorter segment (`short-segment`) and a light
    /// model (`light`). The last two are slots without a model until one is hosted.
    pub fn proposed(full: Option<ModelManifest>) -> Self {
        let slot = |id: &str, rank, model| LiveTier {
            id: id.into(),
            rank,
            model,
        };
        let full = full.map_or_else(
            || TierModel::Unavailable(UNHOSTED.into()),
            |m| TierModel::Hosted(Box::new(m)),
        );
        Self {
            tiers: vec![
                slot("full", 3, full),
                slot("short-segment", 2, TierModel::Unavailable(UNHOSTED.into())),
                slot("light", 1, TierModel::Unavailable(UNHOSTED.into())),
            ],
        }
    }

    pub fn tiers(&self) -> &[LiveTier] {
        &self.tiers
    }

    pub fn get(&self, id: &str) -> Option<&LiveTier> {
        self.tiers.iter().find(|t| t.id == id)
    }

    /// Tiers with a model to download, best first.
    pub fn hosted(&self) -> impl Iterator<Item = (&LiveTier, &ModelManifest)> {
        self.tiers.iter().filter_map(|t| match &t.model {
            TierModel::Hosted(m) => Some((t, &**m)),
            TierModel::Unavailable(_) => None,
        })
    }

    /// The best hosted tier ranked below `id`.
    pub fn next_below(&self, id: &str) -> Option<&LiveTier> {
        let rank = self.get(id)?.rank;
        self.hosted().map(|(t, _)| t).find(|t| t.rank < rank)
    }

    pub fn from_json(text: &str) -> Result<Self, CatalogError> {
        let value: Value =
            serde_json::from_str(text).map_err(|e| CatalogError::Json(e.to_string()))?;
        let format = value["format"].as_u64().unwrap_or(LIVE_TIERS_FORMAT);
        if format != LIVE_TIERS_FORMAT {
            return Err(CatalogError::Format(format));
        }
        let list = value["tiers"].as_array().ok_or(CatalogError::NoTiers)?;
        Self::new(list.iter().map(tier_from_json).collect::<Result<_, _>>()?)
    }

    pub fn to_json(&self) -> String {
        let tiers: Vec<Value> = self.tiers.iter().map(tier_to_json).collect();
        json!({ "format": LIVE_TIERS_FORMAT, "tiers": tiers }).to_string()
    }
}

fn tier_from_json(value: &Value) -> Result<LiveTier, CatalogError> {
    let id = value["id"].as_str().unwrap_or_default().to_owned();
    if !is_safe_id(&id) {
        return Err(CatalogError::InvalidId);
    }
    let rank = value["rank"]
        .as_u64()
        .and_then(|r| u32::try_from(r).ok())
        .ok_or_else(|| CatalogError::MissingRank(id.clone()))?;
    let model = match (
        value.get("model").filter(|m| !m.is_null()),
        value["unavailable"].as_str(),
    ) {
        (Some(m), _) => TierModel::Hosted(Box::new(
            ModelManifest::from_json(&m.to_string()).map_err(|error| CatalogError::Manifest {
                id: id.clone(),
                error,
            })?,
        )),
        (None, Some(why)) if !why.is_empty() => TierModel::Unavailable(why.into()),
        _ => return Err(CatalogError::NoModel(id)),
    };
    Ok(LiveTier { id, rank, model })
}

fn tier_to_json(tier: &LiveTier) -> Value {
    let mut value = json!({ "id": tier.id, "rank": tier.rank });
    match &tier.model {
        TierModel::Hosted(m) => {
            // The manifest's own JSON is valid by construction.
            value["model"] = serde_json::from_str(&m.to_json()).unwrap_or(Value::Null);
        }
        TierModel::Unavailable(why) => value["unavailable"] = json!(why),
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> ModelManifest {
        ModelManifest::htdemucs(
            "https://example.invalid/htdemucs.onnx",
            &"ab".repeat(32),
            42,
        )
    }

    #[test]
    fn proposed_ladder_hosts_only_what_has_a_manifest() {
        let none = LiveTierCatalog::proposed(None);
        assert_eq!(none.hosted().count(), 0);
        let some = LiveTierCatalog::proposed(Some(manifest()));
        let hosted: Vec<&str> = some.hosted().map(|(t, _)| t.id.as_str()).collect();
        assert_eq!(hosted, ["full"]);
        for t in &some.tiers()[1..] {
            assert_eq!(t.model, TierModel::Unavailable(UNHOSTED.into()));
        }
        assert_eq!(some.next_below("full"), None);
    }

    #[test]
    fn json_round_trip() {
        let short = ModelManifest {
            id: "htdemucs-short.onnx".into(),
            ..manifest()
        };
        let catalog = LiveTierCatalog::new(vec![
            LiveTier {
                id: "light".into(),
                rank: 1,
                model: TierModel::Unavailable(UNHOSTED.into()),
            },
            LiveTier {
                id: "full".into(),
                rank: 3,
                model: TierModel::Hosted(Box::new(manifest())),
            },
            LiveTier {
                id: "short-segment".into(),
                rank: 2,
                model: TierModel::Hosted(Box::new(short)),
            },
        ])
        .expect("valid");
        assert_eq!(catalog.tiers()[0].id, "full", "best first");
        let back = LiveTierCatalog::from_json(&catalog.to_json()).expect("parses");
        assert_eq!(back, catalog);
        assert_eq!(
            back.next_below("full").map(|t| t.id.as_str()),
            Some("short-segment")
        );
        assert_eq!(
            back.next_below("short-segment"),
            None,
            "light is not hosted"
        );
        let proposed = LiveTierCatalog::proposed(Some(manifest()));
        assert_eq!(
            LiveTierCatalog::from_json(&proposed.to_json()),
            Ok(proposed)
        );
    }

    #[test]
    fn rejects_bad_catalogues() {
        let cases = [
            (
                r#"{"tiers":[{"id":"../x","rank":1,"unavailable":"y"}]}"#,
                CatalogError::InvalidId,
            ),
            (
                r#"{"tiers":[{"id":"a","unavailable":"y"}]}"#,
                CatalogError::MissingRank("a".into()),
            ),
            (
                r#"{"tiers":[{"id":"a","rank":1}]}"#,
                CatalogError::NoModel("a".into()),
            ),
            (
                r#"{"tiers":[{"id":"a","rank":1,"unavailable":"y"},{"id":"b","rank":1,"unavailable":"y"}]}"#,
                CatalogError::Duplicate("b".into()),
            ),
            (r#"{"format":9,"tiers":[]}"#, CatalogError::Format(9)),
            (r#"{}"#, CatalogError::NoTiers),
        ];
        for (text, want) in cases {
            assert_eq!(LiveTierCatalog::from_json(text), Err(want), "{text}");
        }
        let bad_model = r#"{"tiers":[{"id":"a","rank":1,"model":{"id":"m"}}]}"#;
        assert!(matches!(
            LiveTierCatalog::from_json(bad_model),
            Err(CatalogError::Manifest { .. })
        ));
    }
}
