//! The stems section of the library page: the model state and its licence, the cache size and cap,
//! the auto-prepare preference, clearing the cache, and the live stems settings (on/off, compute
//! device, tier) with their state and the choices the Tauri page offers. Downloads go through the
//! [`StemHost`], and only after [`StemsSettingsPage::accept_and_download`] (the user's acceptance).

use super::{set_if_changed, SettingsResult};
use crate::preferences::{valid_live_tier, valid_stem_device, Preferences, STEM_DEVICES};
use crate::stems::{LiveStemsState, ModelState, StemHost};
use om_stems::Device;

const GIB: u64 = 1024 * 1024 * 1024;

/// Stems page logic over the shared preferences and the app's host.
pub struct StemsSettingsPage<'a> {
    prefs: &'a mut Preferences,
    host: &'a mut dyn StemHost,
}

impl<'a> StemsSettingsPage<'a> {
    pub const MAX_CACHE_GB: i32 = 1000;

    pub fn new(prefs: &'a mut Preferences, host: &'a mut dyn StemHost) -> Self {
        Self { prefs, host }
    }

    pub fn state(&self) -> ModelState {
        self.host.model_state()
    }

    /// The licence name and text the dialog shows, when there is a model to license.
    pub fn licence(&self) -> Option<(String, String)> {
        self.host.licence()
    }

    /// The user accepted the licence: the download starts. Nothing is fetched before this call.
    pub fn accept_and_download(&mut self) -> SettingsResult<()> {
        self.host.accept_and_download()
    }

    pub fn cancel_download(&mut self) {
        self.host.cancel_download();
    }

    pub fn max_cache_gb(&self) -> i32 {
        self.prefs.stems.max_cache_gb
    }

    /// Clamped to `1..=MAX_CACHE_GB`. The host applies the new cap to the next committed job.
    pub fn set_max_cache_gb(&mut self, gb: i32) -> bool {
        let clamped = gb.clamp(1, Self::MAX_CACHE_GB);
        let changed = set_if_changed(&mut self.prefs.stems.max_cache_gb, clamped);
        if changed {
            self.host
                .set_max_cache_bytes(u64::from(clamped as u32) * GIB);
        }
        changed
    }

    pub fn auto_prepare(&self) -> bool {
        self.prefs.stems.auto_prepare
    }

    /// Stored, and pushed to the host so the analysis trigger sees it.
    pub fn set_auto_prepare(&mut self, on: bool) -> bool {
        let changed = set_if_changed(&mut self.prefs.stems.auto_prepare, on);
        if changed {
            self.host.set_auto_prepare(on);
        }
        changed
    }

    /// Live stems on (the default) or off.
    pub fn live(&self) -> bool {
        self.prefs.stems.live
    }

    /// Stored, and pushed to the host: on starts the benchmark and the worker, off drops them.
    pub fn set_live(&mut self, on: bool) -> bool {
        let changed = set_if_changed(&mut self.prefs.stems.live, on);
        if changed {
            self.host.set_live(on);
        }
        changed
    }

    /// The live stems compute device, one of [`STEM_DEVICES`].
    pub fn live_device(&self) -> &str {
        &self.prefs.stems.device
    }

    /// The device choices, as stored ([`STEM_DEVICES`]).
    pub fn live_devices(&self) -> &'static [&'static str] {
        &STEM_DEVICES
    }

    /// Stored and pushed to the host, which measures again on the new device. An unknown name is
    /// refused (returns false, nothing changes).
    pub fn set_live_device(&mut self, device: &str) -> bool {
        let Some(device) = valid_stem_device(device) else {
            return false;
        };
        let changed = set_if_changed(&mut self.prefs.stems.device, device.to_owned());
        if changed {
            self.host.set_live_device(device);
        }
        changed
    }

    /// The live tier preference: `auto` or a tier id.
    pub fn live_tier(&self) -> &str {
        &self.prefs.stems.live_tier
    }

    /// Tiers on offer here, best first; `auto` is always allowed too.
    pub fn live_tiers(&self) -> Vec<String> {
        self.host.live_tiers()
    }

    /// Stored and pushed to the host (used from the next track load). A malformed id is refused.
    pub fn set_live_tier(&mut self, tier: &str) -> bool {
        if !valid_live_tier(tier) {
            return false;
        }
        let changed = set_if_changed(&mut self.prefs.stems.live_tier, tier.to_owned());
        if changed {
            self.host.set_live_tier(tier);
        }
        changed
    }

    /// Where live stems stand (off, starting, ready, or unavailable with the reason).
    pub fn live_state(&self) -> LiveStemsState {
        self.host.live_state()
    }

    /// Bytes the cache holds now.
    pub fn cache_bytes(&self) -> u64 {
        self.host.cache_bytes()
    }

    /// The cap in bytes.
    pub fn cap_bytes(&self) -> u64 {
        u64::from(self.max_cache_gb() as u32) * GIB
    }

    /// `"1.2 GB of 20 GB used"`.
    pub fn usage_text(&self) -> String {
        format!(
            "{} of {} used",
            format_gib(self.cache_bytes()),
            format_gib(self.cap_bytes())
        )
    }

    /// Cancels the running prepare jobs, removes every stem set and index row, and returns how many
    /// sets were removed. The caller confirms first.
    pub fn clear_cache(&mut self) -> SettingsResult<usize> {
        self.host.clear_cache()
    }
}

/// One choice of the live stems device or quality select: the stored id, its words, whether it
/// can be picked here, and why not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveChoice {
    pub id: &'static str,
    pub label: &'static str,
    pub available: bool,
    pub note: Option<&'static str>,
}

/// Why a graphics device cannot be picked: this build does not register its provider (ADR 0010).
pub const GPU_NOTE: &str = "Graphics card options need a build that supports them.";
/// Why a tier without a hosted model cannot be picked.
pub const UNHOSTED_NOTE: &str = "not available yet";

/// Words for each of [`STEM_DEVICES`], in that order.
const DEVICE_LABELS: [(&str, &str); 7] = [
    ("auto", "Automatic"),
    ("cpu", "CPU"),
    ("gpu", "Graphics card"),
    ("cuda", "CUDA (NVIDIA)"),
    ("rocm", "ROCm (AMD)"),
    ("coreml", "Core ML (Apple)"),
    ("directml", "DirectML (Windows)"),
];

/// The quality ladder the page names: the select's label and the words of the status line.
const TIER_LABELS: [(&str, &str, &str); 2] = [
    ("full", "Full", "full quality"),
    (
        "short-segment",
        "Shorter segments, less memory",
        "shorter segments",
    ),
];

/// The device choices: automatic, CPU, and the graphics devices this build registers. The rest are
/// listed but cannot be picked.
pub fn live_device_choices() -> Vec<LiveChoice> {
    DEVICE_LABELS
        .iter()
        .map(|&(id, label)| {
            let available = device_available(id);
            LiveChoice {
                id,
                label,
                available,
                note: (!available).then_some(GPU_NOTE),
            }
        })
        .collect()
}

/// `gpu` is the platform's provider; only Linux's (CUDA) is registered anywhere so far.
fn device_available(id: &str) -> bool {
    match id {
        "gpu" => cfg!(target_os = "linux") && Device::Cuda.is_wired(),
        _ => id.parse().is_ok_and(Device::is_wired),
    }
}

/// The quality choices: automatic, full (the model the app has a manifest for), and the shorter
/// tier, which can be picked only once a model for it is `hosted`.
pub fn live_tier_choices(hosted: &[String]) -> Vec<LiveChoice> {
    let automatic = LiveChoice {
        id: crate::preferences::AUTOMATIC,
        label: "Automatic",
        available: true,
        note: None,
    };
    let tiers = TIER_LABELS.iter().map(|&(id, label, _)| {
        let available = id == "full" || hosted.iter().any(|h| h == id);
        LiveChoice {
            id,
            label,
            available,
            note: (!available).then_some(UNHOSTED_NOTE),
        }
    });
    std::iter::once(automatic).chain(tiers).collect()
}

/// The words for a device in a status line (`CPU`); an unknown id reads as itself.
pub fn device_words(id: &str) -> String {
    DEVICE_LABELS
        .iter()
        .find(|(d, _)| d.eq_ignore_ascii_case(id))
        .map_or_else(|| id.to_owned(), |(_, label)| (*label).to_owned())
}

/// The words for a tier in a status line (`full quality`); an unknown id reads as itself.
pub fn tier_words(id: &str) -> String {
    TIER_LABELS
        .iter()
        .find(|(t, _, _)| *t == id)
        .map_or_else(|| id.to_owned(), |(_, _, words)| (*words).to_owned())
}

/// Bytes as gigabytes with one decimal, for the page (`0.0 GB` for an empty cache).
pub fn format_gib(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / GIB as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stems::StemJob;
    use om_core::jobs::JobHandle;

    #[derive(Default)]
    struct Host {
        cap: u64,
        downloads: usize,
        cleared: usize,
        state: Option<ModelState>,
        auto: bool,
        live: Vec<String>,
    }

    impl StemHost for Host {
        fn model_state(&self) -> ModelState {
            self.state.clone().unwrap_or(ModelState::LicenceNotAccepted)
        }
        fn licence(&self) -> Option<(String, String)> {
            Some(("MIT".into(), "licence text".into()))
        }
        fn accept_and_download(&mut self) -> SettingsResult<()> {
            self.downloads += 1;
            Ok(())
        }
        fn cancel_download(&mut self) {}
        fn separator(&self) -> (String, i32) {
            ("htdemucs".into(), 1)
        }
        fn cache_bytes(&self) -> u64 {
            3 * GIB / 2
        }
        fn clear_cache(&mut self) -> SettingsResult<usize> {
            self.cleared += 1;
            Ok(4)
        }
        fn set_max_cache_bytes(&mut self, bytes: u64) {
            self.cap = bytes;
        }
        fn auto_prepare(&self) -> bool {
            self.auto
        }
        fn set_auto_prepare(&mut self, on: bool) {
            self.auto = on;
        }
        fn submit(&mut self, _job: StemJob) -> SettingsResult<JobHandle> {
            unreachable!("the page never submits")
        }
        fn set_live(&mut self, on: bool) {
            self.live.push(format!("live {on}"));
        }
        fn set_live_device(&mut self, device: &str) {
            self.live.push(format!("device {device}"));
        }
        fn set_live_tier(&mut self, tier: &str) {
            self.live.push(format!("tier {tier}"));
        }
    }

    #[test]
    fn live_settings_are_stored_validated_and_pushed_to_the_host() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        {
            let mut page = StemsSettingsPage::new(&mut prefs, &mut host);
            assert!(page.live(), "on by default");
            assert_eq!((page.live_device(), page.live_tier()), ("auto", "auto"));
            assert_eq!(
                page.live_state(),
                LiveStemsState::Off,
                "a host without live stems"
            );
            assert!(page.set_live(false));
            assert!(!page.set_live(false));
            assert!(page.set_live_device("GPU"));
            assert!(!page.set_live_device("tpu"), "unknown names are refused");
            assert!(page.set_live_tier("short-segment"));
            assert!(!page.set_live_tier("../x"));
            assert!(page.live_devices().contains(&"cpu"));
        }
        assert!(!prefs.stems.live);
        assert_eq!(prefs.stems.device, "gpu");
        assert_eq!(prefs.stems.live_tier, "short-segment");
        assert_eq!(
            host.live,
            ["live false", "device gpu", "tier short-segment"]
        );
    }

    #[test]
    fn every_device_has_a_choice_and_only_cpu_ones_can_be_picked() {
        let choices = live_device_choices();
        let ids: Vec<&str> = choices.iter().map(|c| c.id).collect();
        assert_eq!(ids, STEM_DEVICES);
        for choice in &choices {
            // A CUDA build (`ep-cuda`, Linux) also offers CUDA and the generic graphics card.
            let cuda = matches!(choice.id, "gpu" | "cuda") && Device::Cuda.is_wired();
            let want = cuda || matches!(choice.id, "auto" | "cpu");
            assert_eq!(choice.available, want, "{}", choice.id);
            assert_eq!(choice.note.is_some(), !want);
        }
        assert_eq!(device_words("cpu"), "CPU");
        assert_eq!(device_words("npu"), "npu");
    }

    #[test]
    fn the_shorter_tier_waits_for_a_hosted_model() {
        let none = live_tier_choices(&[]);
        assert_eq!(
            none.iter().map(|c| (c.id, c.available)).collect::<Vec<_>>(),
            [("auto", true), ("full", true), ("short-segment", false)]
        );
        assert_eq!(none[2].note, Some(UNHOSTED_NOTE));
        let hosted = live_tier_choices(&["full".into(), "short-segment".into()]);
        assert!(hosted.iter().all(|c| c.available));
        assert_eq!(tier_words("full"), "full quality");
        assert_eq!(tier_words("light"), "light");
    }

    #[test]
    fn the_cap_is_clamped_stored_and_pushed_to_the_host() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = StemsSettingsPage::new(&mut prefs, &mut host);
        assert!(page.set_max_cache_gb(0));
        assert_eq!(page.max_cache_gb(), 1);
        assert!(page.set_max_cache_gb(100_000));
        assert_eq!(page.max_cache_gb(), StemsSettingsPage::MAX_CACHE_GB);
        assert!(!page.set_max_cache_gb(StemsSettingsPage::MAX_CACHE_GB));
        assert_eq!(host.cap, 1000 * GIB);
    }

    #[test]
    fn auto_prepare_is_off_by_default_and_toggles() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        {
            let mut page = StemsSettingsPage::new(&mut prefs, &mut host);
            assert!(!page.auto_prepare());
            assert!(page.set_auto_prepare(true));
            assert!(!page.set_auto_prepare(true));
            assert!(page.auto_prepare());
        }
        assert!(host.auto, "the host sees the preference");
    }

    #[test]
    fn usage_reads_bytes_against_the_cap() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let page = StemsSettingsPage::new(&mut prefs, &mut host);
        assert_eq!(page.usage_text(), "1.5 GB of 20.0 GB used");
    }

    #[test]
    fn clearing_and_licence_reach_the_host_without_downloads() {
        let mut prefs = Preferences::default();
        let mut host = Host::default();
        let mut page = StemsSettingsPage::new(&mut prefs, &mut host);
        assert_eq!(page.licence().expect("licence").0, "MIT");
        assert_eq!(page.clear_cache().expect("clear"), 4);
        assert_eq!(host.cleared, 1);
        assert_eq!(host.downloads, 0);
    }
}
