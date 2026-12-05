//! ONNX Runtime session settings that trade memory against speed ([`OrtOptions`]), applied by
//! `OrtInference` (feature `onnx`). Parsing lives here, outside the feature, so it is tested in
//! every build.
//!
//! [`ORT_OPTIONS_ENV`] (`OPENMIXER_STEMS_ORT`) overrides single settings for debugging and
//! measurement, as a comma-separated `key=value` list over the defaults, for example
//! `arena=on,shrink=off,threads=8`. Keys: `threads` (a count or `auto`), `opt` (`off`, `basic`,
//! `extended`, `layout`, `all`), and the switches `arena`, `pattern`, `shrink` and
//! `init-device-alloc` (`on`/`off`, `true`/`false`, `1`/`0`).

use std::fmt;
use std::str::FromStr;
use thiserror::Error;

/// Environment variable that overrides [`OrtOptions`] for the process (debugging, measurement).
/// An invalid value is ignored with a warning.
pub const ORT_OPTIONS_ENV: &str = "OPENMIXER_STEMS_ORT";

/// ONNX Runtime's graph optimisation level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GraphOptimization {
    Off,
    Basic,
    Extended,
    /// Extended plus memory layout changes (NCHWc); what the measurements in Todo 59 used.
    #[default]
    Layout,
    All,
}

impl GraphOptimization {
    const ALL: [GraphOptimization; 5] = [
        GraphOptimization::Off,
        GraphOptimization::Basic,
        GraphOptimization::Extended,
        GraphOptimization::Layout,
        GraphOptimization::All,
    ];

    pub fn id(self) -> &'static str {
        match self {
            GraphOptimization::Off => "off",
            GraphOptimization::Basic => "basic",
            GraphOptimization::Extended => "extended",
            GraphOptimization::Layout => "layout",
            GraphOptimization::All => "all",
        }
    }
}

/// How an ONNX Runtime session uses memory and threads. Measured with htdemucs on CPU (Todo 59
/// memory follow-up in `PROGRESS.md`; full 7.8 s segment, 12 threads): the defaults keep the arena
/// and turn the memory pattern off, which holds a running session at about 3.5 GB instead of
/// 4.9 GB with the same run time and output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrtOptions {
    /// Threads inside one node; `None` is `default_threads()` (half the cores). Capped at the
    /// number of cores. No effect on memory.
    pub threads: Option<usize>,
    /// No effect on memory; `layout` (default) and `extended` are the fastest.
    pub optimization: GraphOptimization,
    /// ONNX Runtime's CPU memory arena (default on). Off, every tensor goes to the system
    /// allocator: a session between runs then holds 0.5 to 1.7 GB, depending on what the C
    /// allocator keeps, but each run is 20 to 30% slower.
    pub cpu_arena: bool,
    /// Plans every intermediate tensor into one block from the second run on (default off). On,
    /// that block (about 2.3 GB) comes on top of what the arena already holds.
    pub memory_pattern: bool,
    /// Gives the CPU arena's free regions back after every run
    /// (`memory.enable_memory_arena_shrinkage`; default off; only with `cpu_arena`). A session
    /// between runs then holds about 0.6 GB instead of 3.5 GB, but every run first faults its
    /// working set in again: about 0.25 s, 20 to 25% slower.
    pub shrink_arena: bool,
    /// Weights through the device allocator instead of the arena
    /// (`session.use_device_allocator_for_initializers`; default off). No measurable effect.
    pub device_allocator_for_initializers: bool,
}

impl Default for OrtOptions {
    fn default() -> Self {
        Self {
            threads: None,
            optimization: GraphOptimization::Layout,
            cpu_arena: true,
            memory_pattern: false,
            shrink_arena: false,
            device_allocator_for_initializers: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum OrtOptionsError {
    #[error("ONNX Runtime option {0:?} is not key=value")]
    NotKeyValue(String),
    #[error("unknown ONNX Runtime option {0:?} (expected threads, opt, arena, pattern, shrink or init-device-alloc)")]
    UnknownKey(String),
    #[error("ONNX Runtime option {key}: {value:?} is not {expected}")]
    BadValue {
        key: String,
        value: String,
        expected: &'static str,
    },
}

impl OrtOptions {
    /// These options with each `key=value` of `overrides` applied in order.
    ///
    /// # Errors
    /// The first entry that is not `key=value`, names an unknown key or has a bad value.
    pub fn with_overrides(mut self, overrides: &str) -> Result<Self, OrtOptionsError> {
        for entry in overrides
            .split(',')
            .map(str::trim)
            .filter(|e| !e.is_empty())
        {
            let (key, value) = entry
                .split_once('=')
                .ok_or_else(|| OrtOptionsError::NotKeyValue(entry.to_owned()))?;
            self.set(&key.trim().to_ascii_lowercase(), value.trim())?;
        }
        Ok(self)
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), OrtOptionsError> {
        match key {
            "threads" => self.threads = parse_threads(value)?,
            "opt" => self.optimization = parse_level(value)?,
            "arena" => self.cpu_arena = parse_switch(key, value)?,
            "pattern" => self.memory_pattern = parse_switch(key, value)?,
            "shrink" => self.shrink_arena = parse_switch(key, value)?,
            "init-device-alloc" => {
                self.device_allocator_for_initializers = parse_switch(key, value)?;
            }
            _ => return Err(OrtOptionsError::UnknownKey(key.to_owned())),
        }
        Ok(())
    }
}

fn bad(key: &str, value: &str, expected: &'static str) -> OrtOptionsError {
    OrtOptionsError::BadValue {
        key: key.to_owned(),
        value: value.to_owned(),
        expected,
    }
}

fn parse_switch(key: &str, value: &str) -> Result<bool, OrtOptionsError> {
    match value.to_ascii_lowercase().as_str() {
        "on" | "true" | "1" => Ok(true),
        "off" | "false" | "0" => Ok(false),
        _ => Err(bad(key, value, "on or off")),
    }
}

fn parse_threads(value: &str) -> Result<Option<usize>, OrtOptionsError> {
    if value.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    match value.parse::<usize>() {
        Ok(n) if n > 0 => Ok(Some(n)),
        _ => Err(bad("threads", value, "a positive count or auto")),
    }
}

fn parse_level(value: &str) -> Result<GraphOptimization, OrtOptionsError> {
    GraphOptimization::ALL
        .into_iter()
        .find(|l| l.id().eq_ignore_ascii_case(value))
        .ok_or_else(|| bad("opt", value, "off, basic, extended, layout or all"))
}

impl FromStr for OrtOptions {
    type Err = OrtOptionsError;

    /// The defaults with `s` applied ([`OrtOptions::with_overrides`]).
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        OrtOptions::default().with_overrides(s)
    }
}

impl fmt::Display for OrtOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let on = |b: bool| if b { "on" } else { "off" };
        let threads = self
            .threads
            .map_or_else(|| "auto".to_owned(), |n| n.to_string());
        write!(
            f,
            "threads={threads},opt={},arena={},pattern={},shrink={},init-device-alloc={}",
            self.optimization.id(),
            on(self.cpu_arena),
            on(self.memory_pattern),
            on(self.shrink_arena),
            on(self.device_allocator_for_initializers)
        )
    }
}

/// `base` with the [`ORT_OPTIONS_ENV`] overrides in `value` applied; an invalid value is ignored
/// with a warning and `base` returned.
pub fn ort_options_override(base: OrtOptions, value: Option<&str>) -> OrtOptions {
    let Some(value) = value.filter(|v| !v.trim().is_empty()) else {
        return base;
    };
    match base.clone().with_overrides(value) {
        Ok(options) => options,
        Err(e) => {
            tracing::warn!(variable = ORT_OPTIONS_ENV, error = %e, "stems: ignoring the ONNX Runtime options override");
            base
        }
    }
}

/// `base` unless [`ORT_OPTIONS_ENV`] overrides some of it.
pub fn effective_ort_options(base: OrtOptions) -> OrtOptions {
    let raw = std::env::var_os(ORT_OPTIONS_ENV);
    let text = raw.as_ref().map(|v| v.to_string_lossy());
    ort_options_override(base, text.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_string_is_the_defaults() {
        assert_eq!("".parse::<OrtOptions>(), Ok(OrtOptions::default()));
        assert_eq!(" , ".parse::<OrtOptions>(), Ok(OrtOptions::default()));
    }

    #[test]
    fn every_key_parses_and_later_entries_win() {
        let o: OrtOptions =
            "threads=8, opt=ALL, arena=off, pattern=false, shrink=1, init-device-alloc=on, threads=6"
                .parse()
                .expect("valid");
        assert_eq!(
            o,
            OrtOptions {
                threads: Some(6),
                optimization: GraphOptimization::All,
                cpu_arena: false,
                memory_pattern: false,
                shrink_arena: true,
                device_allocator_for_initializers: true,
            }
        );
        assert_eq!(
            "threads=auto".parse::<OrtOptions>().map(|o| o.threads),
            Ok(None)
        );
    }

    #[test]
    fn display_round_trips() {
        let o: OrtOptions = "threads=4,opt=basic,arena=off,shrink=on"
            .parse()
            .expect("valid");
        assert_eq!(o.to_string().parse::<OrtOptions>(), Ok(o.clone()));
        assert_eq!(
            OrtOptions::default().to_string().parse::<OrtOptions>(),
            Ok(OrtOptions::default())
        );
    }

    #[test]
    fn bad_entries_are_typed_errors() {
        assert_eq!(
            "arena".parse::<OrtOptions>(),
            Err(OrtOptionsError::NotKeyValue("arena".into()))
        );
        assert_eq!(
            "colour=red".parse::<OrtOptions>(),
            Err(OrtOptionsError::UnknownKey("colour".into()))
        );
        for bad in [
            "threads=0",
            "threads=-1",
            "threads=many",
            "opt=max",
            "shrink=maybe",
        ] {
            assert!(
                matches!(
                    bad.parse::<OrtOptions>(),
                    Err(OrtOptionsError::BadValue { .. })
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn the_override_applies_over_the_base_and_ignores_bad_values() {
        let base = OrtOptions {
            threads: Some(3),
            ..OrtOptions::default()
        };
        assert_eq!(ort_options_override(base.clone(), None), base);
        assert_eq!(ort_options_override(base.clone(), Some("  ")), base);
        assert_eq!(
            ort_options_override(base.clone(), Some("arena=maybe")),
            base
        );
        let o = ort_options_override(base, Some("arena=off"));
        assert_eq!((o.threads, o.cpu_arena), (Some(3), false));
    }
}
