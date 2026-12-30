//! The plugin slot of each channel strip and of the master bus: keeps the mixer's inserts matching
//! the preferences (after a load, a folder reload and a restart), and watches the stages in them so
//! the DJ hears about one that stopped or cannot keep up.

use crate::composition::AppComposition;
use crate::plugins::builtin_catalog;
use om_core::sync::LockExt;
use om_plugins::{InsertAt, InsertPoint, StageFault, StageStatus, FIRST_PLUGIN_SLOT};
use om_ui::preferences::{PluginSlot, Preferences};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long "too slow" stays on the header after a block ran over.
const SLOW_HOLD: Duration = Duration::from_secs(8);

/// Every slot, channels first, the master (`None`) last.
pub fn slot_channels(channels: usize) -> impl Iterator<Item = Option<usize>> {
    (0..channels).map(Some).chain([None])
}

/// `Deck A`, `Deck B` ... and `Master`.
pub fn slot_label(channel: Option<usize>) -> String {
    match channel {
        Some(index) => {
            let letter = char::from(b'A' + u8::try_from(index).unwrap_or(0).min(25));
            format!("Deck {letter}")
        }
        None => "Master".to_owned(),
    }
}

/// Empties the slots that name the built-in plugin `id`; true when there were any. Unloading a
/// built-in has to do this, or the slot would load it straight back.
pub fn drop_builtin_slots(prefs: &mut Preferences, id: &str) -> bool {
    if !builtin_catalog().iter().any(|b| b.id == id) {
        return false;
    }
    let before = prefs.plugin_slots.len();
    prefs.plugin_slots.retain(|s| s.plugin != id);
    prefs.plugin_slots.len() != before
}

/// Puts `plugin` in a slot (not bypassed), or empties it. The caller saves and applies.
pub fn put_slot(prefs: &mut Preferences, channel: Option<usize>, plugin: Option<String>) {
    prefs.plugin_slots.retain(|s| s.channel != channel);
    if let Some(plugin) = plugin {
        prefs.plugin_slots.push(PluginSlot {
            channel,
            plugin,
            bypass: false,
        });
    }
}

/// Sets the bypass of a slot; false when it is empty.
pub fn put_bypass(prefs: &mut Preferences, channel: Option<usize>, bypass: bool) -> bool {
    let slot = prefs.plugin_slots.iter_mut().find(|s| s.channel == channel);
    slot.map(|s| s.bypass = bypass).is_some()
}

/// Why a stage stopped processing, and what to do about it.
pub fn fault_text(status: &StageStatus) -> Option<&'static str> {
    status.fault().map(|fault| match fault {
        StageFault::Failed => "Failed, the sound passes dry. Set None and back to restart it.",
        StageFault::NotFinite => {
            "Wrote invalid audio, the sound passes dry. Set None and back to restart it."
        }
    })
}

/// `0.12 ms a block, 0.40 ms at most`, with the late blocks once there are any.
pub fn cost_text(status: &StageStatus) -> String {
    if status.fault().is_some() {
        return "stopped".to_owned();
    }
    if status.bypassed() {
        return "bypassed".to_owned();
    }
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let mut text = format!(
        "{:.2} ms a block, {:.2} ms at most",
        ms(status.last_cost()),
        ms(status.peak_cost())
    );
    if status.overruns() > 0 {
        text += &format!(", {} late", status.overruns());
    }
    text
}

fn insert_at(channel: Option<usize>) -> InsertAt {
    channel.map_or(InsertAt::Master, InsertAt::Channel)
}

struct Watched {
    place: String,
    name: String,
    status: Arc<StageStatus>,
    overruns: u64,
    slow_until: Option<Instant>,
}

/// The stages in the slots, readable from any thread.
#[derive(Default)]
pub struct PluginHealth {
    watched: Mutex<Vec<Watched>>,
}

impl PluginHealth {
    /// Replaces what is watched; a stage already watched keeps what was seen of it.
    fn watch(&self, stages: Vec<(String, String, Arc<StageStatus>)>) {
        let mut watched = self.watched.lock_unpoisoned();
        let next = stages
            .into_iter()
            .map(|(place, name, status)| {
                let old = watched.iter().find(|w| Arc::ptr_eq(&w.status, &status));
                Watched {
                    overruns: old.map_or_else(|| status.overruns(), |w| w.overruns),
                    slow_until: old.and_then(|w| w.slow_until),
                    place,
                    name,
                    status,
                }
            })
            .collect();
        *watched = next;
    }

    /// The header's line about a plugin that stopped, else one that ran over its block just now.
    pub fn notice(&self) -> Option<String> {
        self.notice_at(Instant::now())
    }

    fn notice_at(&self, now: Instant) -> Option<String> {
        let mut watched = self.watched.lock_unpoisoned();
        for w in watched.iter_mut() {
            let overruns = w.status.overruns();
            if overruns > w.overruns {
                w.overruns = overruns;
                w.slow_until = Some(now + SLOW_HOLD);
            }
        }
        let stopped = watched.iter().find(|w| w.status.fault().is_some());
        if let Some(w) = stopped {
            return Some(format!("{} stopped on {}: dry signal", w.name, w.place));
        }
        let slow = watched
            .iter()
            .find(|w| !w.status.bypassed() && w.slow_until.is_some_and(|until| now < until));
        slow.map(|w| format!("{} is too slow on {}", w.name, w.place))
    }
}

impl AppComposition {
    /// Puts the plugin each preference slot names into the mixer, sets its bypass, and clears the
    /// slots that name none. A plugin that is not loaded keeps its preference for later. Cheap and
    /// safe to call after any change.
    pub fn sync_plugin_slots(&mut self) {
        self.load_slotted_builtins();
        let point: Arc<dyn InsertPoint> = self.engine.mixer_handle();
        let mut watched = Vec::new();
        let mut changed = false;
        self.slot_errors.clear();
        for channel in slot_channels(self.engine.num_decks()) {
            let at = insert_at(channel);
            let wanted = self
                .prefs
                .plugin_slots
                .iter()
                .find(|s| s.channel == channel)
                .cloned();
            let target = wanted
                .as_ref()
                .filter(|w| self.plugins.has_stage(&w.plugin))
                .map(|w| w.plugin.clone());
            let current = self
                .plugins
                .slot(&point, at, FIRST_PLUGIN_SLOT)
                .map(|(owner, _)| owner.to_owned());
            let bypass = wanted.as_ref().is_some_and(|w| w.bypass);
            if current != target {
                changed = true;
                if current.is_some() {
                    self.plugins.detach_stage(&point, at, FIRST_PLUGIN_SLOT);
                }
                if let Some(id) = &target {
                    let attached =
                        self.plugins
                            .attach_plugin(id, &point, at, FIRST_PLUGIN_SLOT, bypass);
                    if let Err(error) = attached {
                        self.slot_errors.insert(channel, error.to_string());
                    }
                }
            }
            if let Some((owner, status)) = self.plugins.slot(&point, at, FIRST_PLUGIN_SLOT) {
                status.set_bypass(bypass);
                let name = self
                    .plugins
                    .plugin_name(owner)
                    .unwrap_or_else(|| owner.to_owned());
                watched.push((slot_label(channel), name, Arc::clone(status)));
            }
        }
        self.plugin_health.watch(watched);
        if changed {
            self.persist_plugin_states();
        }
    }

    /// Built-in plugins are not loaded at start-up; one that a slot names is loaded for it.
    fn load_slotted_builtins(&mut self) {
        if self.plugins.disabled() {
            return;
        }
        let loaded = self.plugins.plugin_ids();
        let mut added = false;
        for builtin in builtin_catalog() {
            let slots = &self.prefs.plugin_slots;
            let wanted = slots.iter().any(|s| s.plugin == builtin.id);
            if wanted && !loaded.contains(&builtin.id) {
                match self.plugins.add_plugin(builtin.create()) {
                    Ok(()) => added = true,
                    Err(error) => tracing::warn!(%error, "built-in plugin not loaded"),
                }
            }
        }
        if added {
            self.refresh_plugin_themes();
        }
    }

    /// The stages in the slots, for the header.
    pub fn plugin_health(&self) -> Arc<PluginHealth> {
        Arc::clone(&self.plugin_health)
    }

    /// What the stage in a slot reports, `None` for an empty slot.
    pub fn plugin_slot_status(&self, channel: Option<usize>) -> Option<Arc<StageStatus>> {
        let point: Arc<dyn InsertPoint> = self.engine.mixer_handle();
        self.plugins
            .slot(&point, insert_at(channel), FIRST_PLUGIN_SLOT)
            .map(|(_, status)| Arc::clone(status))
    }

    /// Why the plugin of a slot could not be put in, from the last sync.
    pub fn plugin_slot_error(&self, channel: Option<usize>) -> Option<&str> {
        self.slot_errors.get(&channel).map(String::as_str)
    }

    /// The start-up banner when something did not load, so it is not found out mid-set.
    pub fn plugin_banner(&self) -> Option<String> {
        let problems = self.plugins.load_errors().len() + self.plugins.skipped_files().len();
        (problems > 0)
            .then(|| format!("{problems} plugin problem(s) at start: see Settings, Plugins."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_plugins::{Plugin, PluginHost, PluginInfo, ProcessStage, StageKind};

    const ID: &str = "test.halve";

    struct Halve;

    impl ProcessStage for Halve {
        fn process(&mut self, left: &mut [f32], right: &mut [f32]) {
            left.iter_mut().chain(right).for_each(|s| *s *= 0.5);
        }
    }

    struct HalvePlugin;

    impl Plugin for HalvePlugin {
        fn info(&self) -> PluginInfo {
            PluginInfo {
                id: ID.into(),
                name: "Halve".into(),
                version: "1".into(),
            }
        }

        fn on_load(&mut self, host: &mut dyn PluginHost) {
            host.register_stage(ID, StageKind::Fx, Box::new(|| Box::new(Halve)))
                .expect("stage");
        }
    }

    fn composition() -> (tempfile::TempDir, AppComposition) {
        let dir = tempfile::tempdir().expect("temp dir");
        let app = AppComposition::new(&dir.path().join("prefs.json"), None);
        (dir, app)
    }

    #[test]
    fn a_stored_slot_fills_once_its_plugin_loads_and_empties_when_it_goes() {
        let (_dir, mut app) = composition();
        put_slot(&mut app.prefs, Some(1), Some(ID.into()));
        app.sync_plugin_slots();
        assert!(app.plugin_slot_status(Some(1)).is_none(), "not loaded yet");

        app.plugins
            .add_plugin(Box::new(HalvePlugin))
            .expect("loads");
        app.sync_plugin_slots();
        assert!(app.plugin_slot_status(Some(1)).is_some());
        assert!(app.plugin_slot_status(None).is_none());

        assert!(put_bypass(&mut app.prefs, Some(1), true));
        app.sync_plugin_slots();
        assert!(app.plugin_slot_status(Some(1)).expect("slot").bypassed());
        assert!(!put_bypass(&mut app.prefs, None, true), "empty slot");

        app.plugins.unload(ID);
        app.sync_plugin_slots();
        assert!(app.plugin_slot_status(Some(1)).is_none());
        assert_eq!(app.prefs.plugin_slots.len(), 1, "kept for the next load");

        app.plugins
            .add_plugin(Box::new(HalvePlugin))
            .expect("loads");
        app.sync_plugin_slots();
        let status = app.plugin_slot_status(Some(1)).expect("attached again");
        assert!(status.bypassed(), "the bypass came back too");

        put_slot(&mut app.prefs, Some(1), None);
        app.sync_plugin_slots();
        assert!(app.plugin_slot_status(Some(1)).is_none());
    }

    const GAIN: &str = "org.openmixer.example.gain";

    #[test]
    fn a_slotted_builtin_comes_back_after_a_reload_and_a_restart() {
        let (dir, mut app) = composition();
        put_slot(&mut app.prefs, None, Some(GAIN.into()));
        app.sync_plugin_slots();
        assert!(app.plugin_slot_status(None).is_some());
        app.reload_plugins();
        assert!(app.plugin_slot_status(None).is_some(), "after a reload");

        let file = dir.path().join("prefs.json");
        app.prefs.save(&file).expect("saved");
        drop(app);
        let mut next = AppComposition::new(&file, None);
        next.sync_plugin_slots();
        assert!(next.plugin_slot_status(None).is_some(), "after a restart");
    }

    #[test]
    fn nothing_is_loaded_when_plugins_are_off() {
        let (_dir, mut app) = composition();
        app.disable_plugins();
        put_slot(&mut app.prefs, None, Some(GAIN.into()));
        app.sync_plugin_slots();
        assert!(app.plugin_slot_status(None).is_none());
        assert!(om_ui::settings::PluginHost::load_builtin(&mut app, GAIN).is_err());
        assert!(om_ui::settings::PluginHost::builtins(&app).is_empty());
        assert_eq!(app.prefs.plugin_slots.len(), 1, "kept for the next start");
    }

    #[test]
    fn unloading_a_slotted_builtin_empties_its_slot_and_it_stays_unloaded() {
        use om_ui::settings::PluginHost as Page;
        let (_dir, mut app) = composition();
        put_slot(&mut app.prefs, Some(0), Some(GAIN.into()));
        app.sync_plugin_slots();
        Page::unload(&mut app, GAIN).expect("unloads");
        assert!(app.prefs.plugin_slots.is_empty());
        assert!(app.plugin_slot_status(Some(0)).is_none());
        assert!(Page::loaded_plugins(&app).is_empty());
    }

    #[test]
    fn a_marker_left_by_a_crashed_load_skips_that_file_and_the_banner_counts_it() {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = dir.path().join("crashy.clap");
        std::fs::write(&file, "x").expect("write");
        let (guard, _) = om_plugins::LoadGuard::open(dir.path());
        guard.begin(&file).expect("marker");
        drop(guard);
        let mut app = AppComposition::new(&dir.path().join("prefs.json"), None);
        let (_router, pairs) = om_audio::OutputRouter::new();
        app.apply_preferences(&pairs, None, None);
        assert_eq!(app.plugins.skipped_files(), vec![file.clone()]);
        assert!(app
            .plugin_banner()
            .is_some_and(|b| b.contains("1 plugin problem")));
        app.plugins.retry_skipped(&file).expect("forgiven");
        assert!(app.plugins.skipped_files().is_empty());
    }

    #[test]
    fn labels_name_the_decks_and_the_master() {
        let slots: Vec<String> = slot_channels(2).map(slot_label).collect();
        assert_eq!(slots, ["Deck A", "Deck B", "Master"]);
    }
}
