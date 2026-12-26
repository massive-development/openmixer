//! Benchmark results kept between runs (`live-bench.json` in the model folder), so start-up does
//! not measure again. A result is reused only for the same model file, device, thread count,
//! runtime version and app version; anything else, or an explicit re-test, measures again.

use super::tier::BenchResult;
use crate::device::Device;
use serde_json::{json, Value};
use std::path::Path;
use thiserror::Error;

/// File name of the cache in the model folder.
pub const LIVE_BENCH_FILE: &str = "live-bench.json";

/// Format version of [`LIVE_BENCH_FILE`].
pub const LIVE_BENCH_FORMAT: u64 = 1;

/// What a measurement depends on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BenchKey {
    /// SHA-256 of the model file.
    pub model_sha256: String,
    /// [`Device::id`] of the device the measurement ran on (its [`DeviceOutcome::used`]), so a
    /// device change or a fallback to CPU measures again. Set it with [`Self::on_device`].
    ///
    /// [`DeviceOutcome::used`]: crate::DeviceOutcome::used
    pub device: String,
    pub threads: u32,
    /// Inference runtime version (ONNX Runtime).
    pub runtime_version: String,
    pub app_version: String,
}

impl BenchKey {
    /// This key for a measurement on `used` (`auto` is resolved, as a network never runs on it).
    pub fn on_device(self, used: Device) -> Self {
        Self {
            device: used.resolve().id().to_owned(),
            ..self
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BenchCache {
    entries: Vec<(BenchKey, BenchResult)>,
}

#[derive(Debug, Error)]
pub enum BenchCacheError {
    #[error("cannot read or write the benchmark cache: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid benchmark cache: {0}")]
    Invalid(String),
}

impl BenchCache {
    pub fn get(&self, key: &BenchKey) -> Option<&BenchResult> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, r)| r)
    }

    /// Stores `result`, replacing any for the same key.
    pub fn insert(&mut self, key: BenchKey, result: BenchResult) {
        self.entries.retain(|(k, _)| k != &key);
        self.entries.push((key, result));
    }

    /// Forgets every result (an explicit re-test).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn from_json(text: &str) -> Result<Self, BenchCacheError> {
        let value: Value =
            serde_json::from_str(text).map_err(|e| BenchCacheError::Invalid(e.to_string()))?;
        let format = value["format"].as_u64().unwrap_or(0);
        if format != LIVE_BENCH_FORMAT {
            return Err(BenchCacheError::Invalid(format!("format {format}")));
        }
        let list = value["entries"]
            .as_array()
            .ok_or_else(|| BenchCacheError::Invalid("no entries".into()))?;
        let entries = list
            .iter()
            .map(entry_from_json)
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| BenchCacheError::Invalid("malformed entry".into()))?;
        Ok(Self { entries })
    }

    pub fn to_json(&self) -> String {
        let entries: Vec<Value> = self.entries.iter().map(entry_to_json).collect();
        json!({ "format": LIVE_BENCH_FORMAT, "entries": entries }).to_string()
    }

    /// Reads the cache; a missing file is an empty cache.
    pub fn read(path: &Path) -> Result<Self, BenchCacheError> {
        match std::fs::read_to_string(path) {
            Ok(text) => Self::from_json(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes beside `path` and renames over it, so a crash never leaves half a file.
    pub fn write(&self, path: &Path) -> Result<(), BenchCacheError> {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, self.to_json())?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

fn entry_from_json(v: &Value) -> Option<(BenchKey, BenchResult)> {
    let text = |key: &str| v[key].as_str().map(str::to_owned);
    let number = |key: &str| v[key].as_f64().filter(|x| x.is_finite() && *x >= 0.0);
    let key = BenchKey {
        model_sha256: text("modelSha256")?,
        device: text("device")?,
        threads: u32::try_from(v["threads"].as_u64()?).ok()?,
        runtime_version: text("runtimeVersion")?,
        app_version: text("appVersion")?,
    };
    let result = BenchResult {
        tier: text("tier")?,
        rank: u32::try_from(v["rank"].as_u64()?).ok()?,
        load_ms: number("loadMs")?,
        t_ms: number("tMs")?,
        hop_ms: number("hopMs")?,
    };
    Some((key, result))
}

fn entry_to_json((k, r): &(BenchKey, BenchResult)) -> Value {
    json!({
        "modelSha256": k.model_sha256,
        "device": k.device,
        "threads": k.threads,
        "runtimeVersion": k.runtime_version,
        "appVersion": k.app_version,
        "tier": r.tier,
        "rank": r.rank,
        "loadMs": r.load_ms,
        "tMs": r.t_ms,
        "hopMs": r.hop_ms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(threads: u32) -> BenchKey {
        BenchKey {
            model_sha256: "ab".repeat(32),
            device: "cpu".into(),
            threads,
            runtime_version: "1.22".into(),
            app_version: "0.1.0".into(),
        }
    }

    fn result(t_ms: f64) -> BenchResult {
        BenchResult {
            tier: "full".into(),
            rank: 3,
            load_ms: 812.5,
            t_ms,
            hop_ms: 5_850.0,
        }
    }

    #[test]
    fn json_round_trip_and_keyed_lookup() {
        let mut cache = BenchCache::default();
        cache.insert(key(6), result(1_250.0));
        cache.insert(key(2), result(3_900.0));
        cache.insert(key(6), result(1_100.0));
        assert_eq!(cache.len(), 2);
        let back = BenchCache::from_json(&cache.to_json()).expect("parses");
        assert_eq!(back, cache);
        assert_eq!(back.get(&key(6)).map(|r| r.t_ms), Some(1_100.0));
        let other_app = BenchKey {
            app_version: "0.2.0".into(),
            ..key(6)
        };
        assert_eq!(
            back.get(&other_app),
            None,
            "a new app version measures again"
        );
    }

    #[test]
    fn a_device_change_misses_the_cache() {
        let mut cache = BenchCache::default();
        cache.insert(key(6).on_device(Device::Cpu), result(1_000.0));
        assert_eq!(key(6).on_device(Device::Cpu).device, "cpu");
        assert!(cache.get(&key(6).on_device(Device::Cpu)).is_some());
        assert_eq!(
            cache.get(&key(6).on_device(Device::Cuda)),
            None,
            "a new device measures again"
        );
        assert_eq!(
            cache.get(&key(6).on_device(Device::Auto)).is_some(),
            Device::Auto.resolve() == Device::Cpu,
            "auto shares the key of the device it resolves to"
        );
    }

    #[test]
    fn file_round_trip_missing_and_bad() {
        let dir = om_testing::fs::TempDir::new("live-bench");
        let path = dir.path().join(LIVE_BENCH_FILE);
        assert!(BenchCache::read(&path)
            .expect("missing is empty")
            .is_empty());
        let mut cache = BenchCache::default();
        cache.insert(key(6), result(1_000.0));
        cache.write(&path).expect("writes");
        assert_eq!(BenchCache::read(&path).expect("reads"), cache);
        std::fs::write(&path, r#"{"format":1,"entries":[{"tier":"full"}]}"#).expect("writes");
        assert!(matches!(
            BenchCache::read(&path),
            Err(BenchCacheError::Invalid(_))
        ));
        assert!(BenchCache::from_json(r#"{"format":2,"entries":[]}"#).is_err());
    }
}
