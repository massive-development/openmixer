//! The compute device a separation network runs on, and the fall back to CPU.
//!
//! - [`Device`] is the setting: `auto`, `cpu`, or one GPU execution provider, each gated behind
//!   its own off-by-default cargo feature (`ep-cuda`, `ep-rocm`, `ep-coreml`, `ep-directml`).
//!   Only CUDA on Linux is registered so far ([`Device::is_wired`]); asking for any other is a
//!   typed [`DeviceError`] that [`open_on_device`] turns into a CPU network.
//! - [`open_on_device`] builds a network on the requested device and, when that fails, on CPU:
//!   audio never stops over a device. It logs one line naming the requested device, the reason
//!   and the fallback, and reports a [`DeviceOutcome`] for the app to show.
//! - [`DEVICE_ENV`] (`OPENMIXER_STEMS_DEVICE`) overrides the setting for debugging.

use crate::pipeline::StemInference;
use crate::separator::StemError;
use std::fmt;
use std::str::FromStr;
use thiserror::Error;

/// Environment variable that overrides the device setting for the session (debugging): one of the
/// [`Device::id`] names, case-insensitive. An unknown value is ignored with a warning.
pub const DEVICE_ENV: &str = "OPENMIXER_STEMS_DEVICE";

/// Where a separation network runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Device {
    /// The best device this build can use: CUDA in a Linux `ep-cuda` build, else CPU.
    #[default]
    Auto,
    Cpu,
    /// NVIDIA CUDA (registered on Linux only so far). Cargo feature `ep-cuda`.
    Cuda,
    /// AMD ROCm (Linux). Cargo feature `ep-rocm`.
    Rocm,
    /// Apple Core ML (macOS). Cargo feature `ep-coreml`.
    CoreMl,
    /// DirectML (Windows). Cargo feature `ep-directml`.
    DirectMl,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DeviceError {
    #[error("unknown compute device {0:?} (expected auto, cpu, cuda, rocm, coreml or directml)")]
    Unknown(String),
    #[error("the {device} execution provider is not built in (cargo feature `{feature}`)")]
    NotBuilt {
        device: Device,
        feature: &'static str,
    },
    #[error("the {0} execution provider is built in but not supported on this platform yet")]
    NotWired(Device),
}

impl Device {
    pub const ALL: [Device; 6] = [
        Device::Auto,
        Device::Cpu,
        Device::Cuda,
        Device::Rocm,
        Device::CoreMl,
        Device::DirectMl,
    ];

    /// The stable name used in preferences, [`DEVICE_ENV`] and the benchmark cache key.
    pub fn id(self) -> &'static str {
        match self {
            Device::Auto => "auto",
            Device::Cpu => "cpu",
            Device::Cuda => "cuda",
            Device::Rocm => "rocm",
            Device::CoreMl => "coreml",
            Device::DirectMl => "directml",
        }
    }

    /// The cargo feature that builds this device's execution provider; `None` for `auto` and `cpu`.
    pub fn cargo_feature(self) -> Option<&'static str> {
        match self {
            Device::Auto | Device::Cpu => None,
            Device::Cuda => Some("ep-cuda"),
            Device::Rocm => Some("ep-rocm"),
            Device::CoreMl => Some("ep-coreml"),
            Device::DirectMl => Some("ep-directml"),
        }
    }

    /// True when this build has the device's execution provider compiled in.
    pub fn is_built(self) -> bool {
        match self {
            Device::Auto | Device::Cpu => true,
            Device::Cuda => cfg!(feature = "ep-cuda"),
            Device::Rocm => cfg!(feature = "ep-rocm"),
            Device::CoreMl => cfg!(feature = "ep-coreml"),
            Device::DirectMl => cfg!(feature = "ep-directml"),
        }
    }

    /// True when this build registers the device's provider with ONNX Runtime. It says nothing
    /// about the hardware: a missing GPU or driver only shows when the session is built.
    pub fn is_wired(self) -> bool {
        match self {
            Device::Auto | Device::Cpu => true,
            Device::Cuda => cfg!(all(feature = "ep-cuda", target_os = "linux")),
            Device::Rocm | Device::CoreMl | Device::DirectMl => false,
        }
    }

    /// Whether a network can be built on this device in this build: a provider is
    /// [`DeviceError::NotBuilt`] without its feature and [`DeviceError::NotWired`] when it has
    /// the feature but `onnx.rs` does not register it on this platform.
    pub fn check_supported(self) -> Result<(), DeviceError> {
        match self.cargo_feature() {
            Some(feature) if !self.is_built() => Err(DeviceError::NotBuilt {
                device: self,
                feature,
            }),
            _ if !self.is_wired() => Err(DeviceError::NotWired(self)),
            _ => Ok(()),
        }
    }

    /// The concrete device `auto` stands for: the registered GPU provider, else CPU.
    pub fn resolve(self) -> Device {
        match self {
            Device::Auto if Device::Cuda.is_wired() => Device::Cuda,
            Device::Auto => Device::Cpu,
            other => other,
        }
    }
}

impl fmt::Display for Device {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

impl FromStr for Device {
    type Err = DeviceError;

    /// Parses a [`Device::id`] name, ignoring case and surrounding spaces.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let wanted = s.trim();
        Device::ALL
            .into_iter()
            .find(|d| d.id().eq_ignore_ascii_case(wanted))
            .ok_or_else(|| DeviceError::Unknown(s.to_owned()))
    }
}

/// Where a network was asked to run and where it runs, for the app to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceOutcome {
    pub requested: Device,
    /// Always concrete (never `auto`).
    pub used: Device,
    /// Why the requested device was not used; `None` when it was (or `auto` chose).
    pub fallback_reason: Option<String>,
}

impl DeviceOutcome {
    /// A network built on the device asked for, `auto` resolved.
    pub fn direct(requested: Device) -> Self {
        Self {
            requested,
            used: requested.resolve(),
            fallback_reason: None,
        }
    }

    /// A network built on CPU because `requested` failed with `reason`.
    pub fn fell_back(requested: Device, reason: String) -> Self {
        Self {
            requested,
            used: Device::Cpu,
            fallback_reason: Some(reason),
        }
    }

    pub fn is_fallback(&self) -> bool {
        self.fallback_reason.is_some()
    }
}

/// Builds a network with `build` on `requested` (`auto` resolved) and, when that fails on a
/// device other than CPU, on CPU, logging the fallback once. `build` builds on exactly the device
/// it is given; a network that falls back on its own says so through
/// [`StemInference::device_outcome`], which the result then reports.
///
/// # Errors
/// The CPU build's error when CPU fails too, or when CPU was asked for and failed.
pub fn open_on_device<I, F>(
    requested: Device,
    mut build: F,
) -> Result<(I, DeviceOutcome), StemError>
where
    I: StemInference,
    F: FnMut(Device) -> Result<I, StemError>,
{
    let target = requested.resolve();
    match build(target) {
        Ok(net) => {
            let outcome = match net.device_outcome() {
                Some(own) => DeviceOutcome { requested, ..own },
                None => DeviceOutcome::direct(requested),
            };
            Ok((net, outcome))
        }
        Err(e) if target == Device::Cpu => Err(e),
        Err(e) => {
            let reason = e.to_string();
            log_fallback(requested, &reason);
            let net = build(Device::Cpu)?;
            Ok((net, DeviceOutcome::fell_back(requested, reason)))
        }
    }
}

/// The one log line of a fall back to CPU: a warning when the user chose the device, `info` when
/// `auto` tried it.
pub(crate) fn log_fallback(requested: Device, reason: &str) {
    if requested == Device::Auto {
        tracing::info!(requested = %requested, reason, fallback = "cpu", "stems: compute device unavailable, using CPU");
    } else {
        tracing::warn!(requested = %requested, reason, fallback = "cpu", "stems: compute device unavailable, using CPU");
    }
}

/// The [`DEVICE_ENV`] override in `value`: `None` when unset or empty; an unknown name is ignored
/// with a warning.
pub fn device_override(value: Option<&str>) -> Option<Device> {
    let value = value.filter(|v| !v.trim().is_empty())?;
    match value.parse() {
        Ok(device) => Some(device),
        Err(e) => {
            tracing::warn!(variable = DEVICE_ENV, error = %e, "stems: ignoring the device override");
            None
        }
    }
}

/// `preference`, unless [`DEVICE_ENV`] overrides it. A value that is not UTF-8 is ignored with a
/// warning like an unknown name.
pub fn effective_device(preference: Device) -> Device {
    let raw = std::env::var_os(DEVICE_ENV);
    let text = raw.as_ref().map(|v| v.to_string_lossy());
    device_override(text.as_deref()).unwrap_or(preference)
}

/// Captures `tracing` events on the current thread, for tests that count log lines.
#[cfg(test)]
pub(crate) mod log_capture {
    use std::fmt::Write as _;
    use std::sync::{Arc, Mutex, PoisonError};
    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Level, Metadata, Subscriber};

    type Lines = Arc<Mutex<Vec<(Level, String)>>>;

    struct Capture(Lines);

    struct Fields(String);

    impl Visit for Fields {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            let _ = write!(self.0, "{}={value:?} ", field.name());
        }
    }

    impl Subscriber for Capture {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &Attributes<'_>) -> Id {
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, event: &Event<'_>) {
            let mut fields = Fields(String::new());
            event.record(&mut fields);
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((*event.metadata().level(), fields.0));
        }
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }

    /// Runs `f` and returns its result with every event it logged on this thread.
    pub(crate) fn capture<T>(f: impl FnOnce() -> T) -> (T, Vec<(Level, String)>) {
        let lines = Lines::default();
        let out = tracing::subscriber::with_default(Capture(Arc::clone(&lines)), f);
        let logged = std::mem::take(&mut *lines.lock().unwrap_or_else(PoisonError::into_inner));
        (out, logged)
    }
}

#[cfg(test)]
mod tests {
    use super::log_capture::capture;
    use super::*;
    use crate::live::{ControlledInference, Latency};
    use tracing::Level;

    /// A factory that builds on CPU only, recording every device it was asked for.
    fn cpu_only(
        calls: &mut Vec<Device>,
    ) -> impl FnMut(Device) -> Result<ControlledInference, StemError> + '_ {
        move |d| {
            calls.push(d);
            if d == Device::Cpu {
                Ok(ControlledInference::new(Latency::Gate).0)
            } else {
                Err(StemError::Inference(format!("no {d} session here")))
            }
        }
    }

    #[test]
    fn m9_a_failing_device_falls_back_to_cpu_with_its_reason_and_one_log_line() {
        let mut calls = Vec::new();
        let (result, logged) = capture(|| open_on_device(Device::Cuda, cpu_only(&mut calls)));
        let (_, outcome) = result.expect("CPU builds");
        assert_eq!(calls, [Device::Cuda, Device::Cpu]);
        assert_eq!(outcome.requested, Device::Cuda);
        assert_eq!(outcome.used, Device::Cpu);
        let reason = outcome.fallback_reason.expect("a reason");
        assert!(reason.contains("no cuda session here"), "{reason}");
        assert_eq!(logged.len(), 1, "{logged:?}");
        let (level, line) = &logged[0];
        assert_eq!(*level, Level::WARN);
        for needle in ["requested=cuda", "no cuda session here", "fallback=\"cpu\""] {
            assert!(line.contains(needle), "{needle} in {line}");
        }
    }

    #[test]
    fn cpu_and_auto_without_a_provider_build_once_and_log_nothing() {
        let mut quiet = vec![Device::Cpu];
        if !Device::Cuda.is_wired() {
            quiet.push(Device::Auto);
        }
        for requested in quiet {
            let mut calls = Vec::new();
            let (result, logged) = capture(|| open_on_device(requested, cpu_only(&mut calls)));
            let (_, outcome) = result.expect("builds");
            assert_eq!(calls, [Device::Cpu]);
            assert_eq!(outcome, DeviceOutcome::direct(requested));
            assert_eq!(outcome.used, Device::Cpu);
            assert!(logged.is_empty(), "{logged:?}");
        }
    }

    #[test]
    fn a_cpu_failure_is_the_error_and_is_not_retried() {
        let mut calls = Vec::new();
        let fail = |d: Device| -> Result<ControlledInference, StemError> {
            calls.push(d);
            Err(StemError::Invalid(format!("broken model on {d}")))
        };
        let (result, logged) = capture(|| open_on_device(Device::Cpu, fail));
        assert_eq!(
            result.err(),
            Some(StemError::Invalid("broken model on cpu".into()))
        );
        assert_eq!(calls, [Device::Cpu]);
        assert!(logged.is_empty());

        let mut calls = Vec::new();
        let fail = |d: Device| -> Result<ControlledInference, StemError> {
            calls.push(d);
            Err(StemError::Invalid(format!("broken model on {d}")))
        };
        let (result, logged) = capture(|| open_on_device(Device::Rocm, fail));
        assert_eq!(
            result.err(),
            Some(StemError::Invalid("broken model on cpu".into())),
            "the CPU error is the one reported"
        );
        assert_eq!(calls, [Device::Rocm, Device::Cpu]);
        assert_eq!(logged.len(), 1, "the fallback was logged once");
    }

    #[test]
    fn auto_resolves_to_the_wired_provider_else_cpu() {
        let cuda = cfg!(all(feature = "ep-cuda", target_os = "linux"));
        let want = if cuda { Device::Cuda } else { Device::Cpu };
        assert_eq!(Device::Auto.resolve(), want);
        assert_eq!(Device::default(), Device::Auto);
        assert_eq!(DeviceOutcome::direct(Device::Auto).used, want);
        assert_eq!(Device::Auto.check_supported(), Ok(()));
        assert_eq!(Device::Cpu.check_supported(), Ok(()));
    }

    #[test]
    fn every_provider_is_a_typed_error_until_wired() {
        for device in [Device::Cuda, Device::Rocm, Device::CoreMl, Device::DirectMl] {
            let feature = device.cargo_feature().expect("a provider has a feature");
            let want = if !device.is_built() {
                Err(DeviceError::NotBuilt { device, feature })
            } else if !device.is_wired() {
                Err(DeviceError::NotWired(device))
            } else {
                Ok(())
            };
            assert_eq!(device.check_supported(), want);
            assert_eq!(device.resolve(), device, "only auto resolves");
        }
        let text = DeviceError::NotBuilt {
            device: Device::Cuda,
            feature: "ep-cuda",
        }
        .to_string();
        assert!(text.contains("cuda") && text.contains("ep-cuda"), "{text}");
    }

    #[test]
    fn auto_tries_a_wired_provider_and_falls_back_to_cpu_at_info_level() {
        let mut calls = Vec::new();
        let (result, logged) = capture(|| open_on_device(Device::Auto, cpu_only(&mut calls)));
        let (_, outcome) = result.expect("CPU builds");
        assert_eq!(
            (outcome.requested, outcome.used),
            (Device::Auto, Device::Cpu)
        );
        if Device::Cuda.is_wired() {
            assert_eq!(calls, [Device::Cuda, Device::Cpu]);
            assert!(outcome.is_fallback());
            assert_eq!(logged.len(), 1, "{logged:?}");
            assert_eq!(logged[0].0, Level::INFO);
        } else {
            assert_eq!(calls, [Device::Cpu]);
            assert!(logged.is_empty(), "{logged:?}");
        }
    }

    #[test]
    fn ids_round_trip_and_parse_loosely() {
        for device in Device::ALL {
            assert_eq!(device.id().parse::<Device>(), Ok(device));
            assert_eq!(device.to_string(), device.id());
        }
        assert_eq!(" CPU ".parse::<Device>(), Ok(Device::Cpu));
        assert_eq!("DirectML".parse::<Device>(), Ok(Device::DirectMl));
        assert_eq!(
            "gpu".parse::<Device>(),
            Err(DeviceError::Unknown("gpu".into()))
        );
    }

    #[test]
    fn env_override_parses_valid_values_and_ignores_others_with_a_warning() {
        let (valid, logged) = capture(|| {
            [
                device_override(Some("cpu")),
                device_override(Some("Auto")),
                device_override(Some("cuda")),
                device_override(None),
                device_override(Some("")),
                device_override(Some("  ")),
            ]
        });
        assert_eq!(
            valid,
            [
                Some(Device::Cpu),
                Some(Device::Auto),
                Some(Device::Cuda),
                None,
                None,
                None
            ]
        );
        assert!(logged.is_empty(), "{logged:?}");

        let (invalid, logged) = capture(|| device_override(Some("gpu-please")));
        assert_eq!(invalid, None);
        assert_eq!(logged.len(), 1, "{logged:?}");
        assert_eq!(logged[0].0, Level::WARN);
        assert!(
            logged[0].1.contains(DEVICE_ENV) && logged[0].1.contains("gpu-please"),
            "{}",
            logged[0].1
        );
    }

    /// A network that fell back by itself (as `OrtInference::load` does) is reported as such,
    /// and the outer call neither builds again nor logs again.
    #[test]
    fn a_network_that_reports_its_own_fallback_is_trusted() {
        struct SelfFallback(ControlledInference);
        impl StemInference for SelfFallback {
            fn run(
                &mut self,
                input: &crate::pipeline::SegmentInput<'_>,
                output: &mut crate::pipeline::SegmentOutput,
            ) -> Result<(), StemError> {
                self.0.run(input, output)
            }
            fn device_outcome(&self) -> Option<DeviceOutcome> {
                Some(DeviceOutcome::fell_back(Device::Cuda, "inner".into()))
            }
        }
        let mut calls = 0;
        let (result, logged) = capture(|| {
            open_on_device(Device::Cuda, |_| {
                calls += 1;
                Ok(SelfFallback(ControlledInference::new(Latency::Gate).0))
            })
        });
        let (_, outcome) = result.expect("builds");
        assert_eq!(calls, 1);
        assert_eq!(
            outcome,
            DeviceOutcome::fell_back(Device::Cuda, "inner".into())
        );
        assert!(logged.is_empty());
    }
}
