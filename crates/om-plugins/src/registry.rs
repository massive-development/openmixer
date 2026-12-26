//! Loads plugins and keeps what they register: stages, MIDI maps, parameter targets and themes.
//! Control thread only.
//!
//! Plugins are added in-process ([`PluginRegistry::add_plugin`]) or loaded from a shared library
//! over the C ABI ([`PluginRegistry::load_library`], see [`crate::loader`]). The rules: ids are unique, a second
//! registration of a stage, map, prefix or theme id is refused, and unloading removes everything
//! the plugin registered, then calls its `on_unload`.

use crate::api::{
    ParameterInfo, Plugin, PluginError, PluginHost, PluginInfo, StageFactory, StageKind,
    API_VERSION,
};
use crate::catalog::{InsertAt, InsertPoint, StageCatalog};
use crate::loader::{builtin_plugins, PluginLoader};
use om_controllers::midi::{MidiMap, MidiMapper};
use om_core::{ParameterRouter, ParameterTarget};
use std::collections::BTreeMap;
use std::path::Path;
#[cfg(feature = "clap")]
use std::path::PathBuf;
use std::sync::Arc;

/// A theme a plugin provided, ready for the UI registry. `owner` is the plugin id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProvidedTheme {
    pub id: String,
    pub json: String,
    pub owner: String,
}

struct Entry {
    id: String,
    plugin: Box<dyn Plugin>,
}

struct MapEntry {
    json: String,
    owner: String,
}

struct TargetEntry {
    prefix: String,
    target: Arc<dyn ParameterTarget>,
    owner: String,
}

/// Everything plugins register. Kept apart from the loaded plugins so a plugin can be handed a
/// registration context while it is itself borrowed for `on_load`.
#[derive(Default)]
struct Registrations {
    stages: StageCatalog,
    maps: BTreeMap<String, MapEntry>,
    targets: Vec<TargetEntry>,
    themes: Vec<ProvidedTheme>,
    router: Option<Arc<ParameterRouter>>,
}

#[derive(Default)]
pub struct PluginRegistry {
    entries: Vec<Entry>,
    regs: Registrations,
    /// The user accepted the first-load warning for third-party CLAP plugins.
    #[cfg(feature = "clap")]
    clap_acknowledged: bool,
    /// The user allowed scanning the standard CLAP folders (the first-run prompt).
    #[cfg(feature = "clap")]
    clap_scan_standard: bool,
    /// The `.clap` files the last folder load found, and those of them not loaded for want of the
    /// first-load acceptance.
    #[cfg(feature = "clap")]
    clap_found: Vec<PathBuf>,
    #[cfg(feature = "clap")]
    clap_waiting: Vec<PathBuf>,
    /// Saved plugin state by plugin id: handed to a plugin when it loads, refreshed when it unloads.
    saved_states: BTreeMap<String, Vec<u8>>,
    /// Why a state could not be saved or restored, until [`PluginRegistry::take_state_errors`].
    state_errors: Vec<String>,
}

/// The host side of one `on_load` call. Exists only for the duration of the call.
struct LoadContext<'a> {
    owner: &'a str,
    regs: &'a mut Registrations,
}

impl PluginHost for LoadContext<'_> {
    fn register_stage(
        &mut self,
        stage_id: &str,
        kind: StageKind,
        factory: StageFactory,
    ) -> Result<(), PluginError> {
        self.regs.stages.add(self.owner, stage_id, kind, factory)
    }

    fn register_midi_map(&mut self, map_name: &str, json: &str) -> Result<(), PluginError> {
        if map_name.is_empty() || self.regs.maps.contains_key(map_name) {
            return Err(PluginError::Rejected(format!(
                "MIDI map {map_name:?} is taken or unnamed"
            )));
        }
        MidiMap::parse(json).map_err(|e| PluginError::InvalidMap {
            name: map_name.to_owned(),
            reason: e.to_string(),
        })?;
        self.regs.maps.insert(
            map_name.to_owned(),
            MapEntry {
                json: json.to_owned(),
                owner: self.owner.to_owned(),
            },
        );
        Ok(())
    }

    fn register_parameter_target(
        &mut self,
        prefix: &str,
        target: Arc<dyn ParameterTarget>,
    ) -> Result<(), PluginError> {
        if prefix.is_empty() || self.regs.targets.iter().any(|t| t.prefix == prefix) {
            return Err(PluginError::Rejected(format!(
                "parameter prefix {prefix:?} is taken or empty"
            )));
        }
        if om_core::param_id::is_reserved_prefix(prefix) {
            return Err(PluginError::Rejected(format!(
                "parameter prefix {prefix:?} is reserved for the engine"
            )));
        }
        if let Some(router) = &self.regs.router {
            router
                .register_target(prefix, Arc::clone(&target))
                .map_err(|e| PluginError::Rejected(e.to_string()))?;
        }
        self.regs.targets.push(TargetEntry {
            prefix: prefix.to_owned(),
            target,
            owner: self.owner.to_owned(),
        });
        Ok(())
    }

    fn register_theme(&mut self, theme_json: &str) -> Result<(), PluginError> {
        // Only the envelope is checked here: a JSON object with a unique, non-empty string id.
        let value: serde_json::Value = serde_json::from_str(theme_json)
            .map_err(|e| PluginError::Rejected(format!("theme is not JSON: {e}")))?;
        let id = value
            .as_object()
            .and_then(|o| o.get("id"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        if id.is_empty() {
            return Err(PluginError::Rejected("theme has no string id".into()));
        }
        if self.regs.themes.iter().any(|t| t.id == id) {
            return Err(PluginError::Rejected(format!(
                "theme {id} is already provided"
            )));
        }
        self.regs.themes.push(ProvidedTheme {
            id: id.to_owned(),
            json: theme_json.to_owned(),
            owner: self.owner.to_owned(),
        });
        Ok(())
    }
}

impl Registrations {
    /// Removes what `owner` registered. Returns the targets it held: the caller drops them after
    /// `on_unload`, so a target outlives the plugin's unload hook.
    fn remove_owner(&mut self, owner: &str) -> Vec<Arc<dyn ParameterTarget>> {
        self.stages.remove_owner(owner);
        self.maps.retain(|_, m| m.owner != owner);
        self.themes.retain(|t| t.owner != owner);
        let mut held = Vec::new();
        let mut index = 0;
        while index < self.targets.len() {
            if self.targets[index].owner == owner {
                let entry = self.targets.remove(index);
                if let Some(router) = &self.router {
                    router.unregister_target(&entry.prefix);
                }
                held.push(entry.target);
            } else {
                index += 1;
            }
        }
        held
    }
}

impl PluginRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds an in-process plugin and runs its `on_load`. Refused for an unsupported API version or
    /// an id that is empty or already loaded.
    pub fn add_plugin(&mut self, mut plugin: Box<dyn Plugin>) -> Result<(), PluginError> {
        if plugin.api_version() != API_VERSION {
            return Err(PluginError::UnsupportedApi(plugin.api_version()));
        }
        let info: PluginInfo = plugin.info();
        if info.id.is_empty() || self.entries.iter().any(|e| e.id == info.id) {
            return Err(PluginError::DuplicateId(info.id));
        }
        plugin.on_load(&mut LoadContext {
            owner: &info.id,
            regs: &mut self.regs,
        });
        if let Some(bytes) = self.saved_states.get(&info.id) {
            if let Err(error) = plugin.restore_state(bytes) {
                self.state_errors.push(error.to_string());
            }
        }
        self.entries.push(Entry {
            id: info.id,
            plugin,
        });
        Ok(())
    }

    /// Loads a shared-library plugin over the C ABI (see [`crate::loader`]) and adds it.
    pub fn load_library(&mut self, path: &Path) -> Result<(), PluginError> {
        let plugin = PluginLoader::load(path)?;
        self.add_plugin(plugin)
    }

    /// Records that the user accepted the first-load warning: CLAP plugins run native code in this
    /// process. Until then [`Self::load_clap`] refuses.
    #[cfg(feature = "clap")]
    pub fn acknowledge_clap_warning(&mut self) {
        self.clap_acknowledged = true;
    }

    #[cfg(feature = "clap")]
    pub fn clap_warning_acknowledged(&self) -> bool {
        self.clap_acknowledged
    }

    /// Sets what the user agreed to: scanning the standard CLAP folders (first-run prompt) and the
    /// first-load warning. Takes effect on the next [`Self::load_clap_folders`]; a withdrawn
    /// acceptance does not unload what is loaded.
    #[cfg(feature = "clap")]
    pub fn set_clap_policy(&mut self, scan_standard_folders: bool, warning_accepted: bool) {
        self.clap_scan_standard = scan_standard_folders;
        self.clap_acknowledged = warning_accepted;
    }

    /// Finds the `.clap` files in the plugin folder (and the standard CLAP folders when the user
    /// allowed them) and loads them, if the first-load warning was accepted. Listing the files runs
    /// no plugin code; loading does, so before the acceptance the files are only remembered as
    /// waiting. Failures are appended to `errors`. Returns how many plugins loaded.
    #[cfg(feature = "clap")]
    pub fn load_clap_folders(
        &mut self,
        folder: &Path,
        home: Option<&Path>,
        errors: &mut Vec<String>,
    ) -> usize {
        let search = crate::clap::ClapSearch {
            user_folder: Some(folder.to_owned()),
            scan_standard_paths: self.clap_scan_standard,
        };
        self.clap_found = search.candidates(home);
        if !self.clap_acknowledged {
            self.clap_waiting.clone_from(&self.clap_found);
            return 0;
        }
        self.clap_waiting.clear();
        let mut loaded = 0;
        for path in self.clap_found.clone() {
            match self.load_clap(&path, errors) {
                Ok(count) => loaded += count,
                Err(error) => errors.push(error.to_string()),
            }
        }
        loaded
    }

    /// The `.clap` files the last [`Self::load_clap_folders`] found.
    #[cfg(feature = "clap")]
    pub fn clap_files_found(&self) -> &[PathBuf] {
        &self.clap_found
    }

    /// The found files that were not loaded because the first-load warning is not accepted.
    #[cfg(feature = "clap")]
    pub fn clap_files_waiting(&self) -> &[PathBuf] {
        &self.clap_waiting
    }

    /// Loads every plugin in the `.clap` file at `path` and adds it. Refused with
    /// [`PluginError::NotAcknowledged`] before the warning is accepted. A plugin the host cannot use
    /// (other port layout, duplicate id) is appended to `errors` and the rest still load. Returns how
    /// many loaded.
    #[cfg(feature = "clap")]
    pub fn load_clap(
        &mut self,
        path: &Path,
        errors: &mut Vec<String>,
    ) -> Result<usize, PluginError> {
        if !self.clap_acknowledged {
            return Err(PluginError::NotAcknowledged(path.display().to_string()));
        }
        let mut loaded = 0;
        for plugin in crate::clap::ClapLoader::load_all(path)? {
            match plugin.and_then(|p| self.add_plugin(p)) {
                Ok(()) => loaded += 1,
                Err(error) => errors.push(format!("{}: {error}", path.display())),
            }
        }
        Ok(loaded)
    }

    /// Loads every shared library in `dir` and every built-in plugin. Failures are appended to
    /// `errors`. Returns how many plugins loaded.
    pub fn load_directory(&mut self, dir: &Path, errors: &mut Vec<String>) -> usize {
        let mut loaded = 0;
        for file in PluginLoader::candidates(dir) {
            match self.load_library(&file) {
                Ok(()) => loaded += 1,
                Err(error) => errors.push(error.to_string()),
            }
        }
        for plugin in builtin_plugins() {
            let id = plugin.info().id;
            match self.add_plugin(plugin) {
                Ok(()) => loaded += 1,
                Err(error) => errors.push(format!("{id}: {error}")),
            }
        }
        loaded
    }

    /// Unloads the plugin with `id`: removes its registrations, calls `on_unload`, then drops it.
    /// False when no such plugin is loaded.
    pub fn unload(&mut self, id: &str) -> bool {
        let Some(index) = self.entries.iter().position(|e| e.id == id) else {
            return false;
        };
        // Before the stages go: a live instance is where the current state is.
        match self.entries[index].plugin.save_state() {
            Ok(Some(bytes)) => {
                self.saved_states.insert(id.to_owned(), bytes);
            }
            Ok(None) => {}
            Err(error) => self.state_errors.push(error.to_string()),
        }
        let held = self.regs.remove_owner(id);
        let mut entry = self.entries.remove(index);
        entry.plugin.on_unload();
        drop(entry);
        drop(held);
        true
    }

    /// Unloads everything, most recently loaded first.
    pub fn unload_all(&mut self) {
        while let Some(last) = self.entries.last() {
            let id = last.id.clone();
            self.unload(&id);
        }
    }

    /// Sets the states plugins get when they load (read from the app's store). Replaces what was set.
    pub fn set_saved_states(&mut self, states: BTreeMap<String, Vec<u8>>) {
        self.saved_states = states;
    }

    /// Restores `state` into loaded plugin `id` now (live instances included) and keeps it for the
    /// next load. Fails when the plugin is not loaded or refuses the bytes.
    pub fn restore_plugin_state(&mut self, id: &str, state: &[u8]) -> Result<(), PluginError> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.id == id)
            .ok_or_else(|| PluginError::UnknownStage(id.to_owned()))?;
        self.saved_states.insert(id.to_owned(), state.to_vec());
        entry.plugin.restore_state(state)
    }

    /// The state of every plugin that has one: loaded plugins as they are now, unloaded ones as they
    /// were when they unloaded (or as they were set). Control thread.
    pub fn plugin_states(&mut self) -> BTreeMap<String, Vec<u8>> {
        let mut states = self.saved_states.clone();
        for entry in &self.entries {
            match entry.plugin.save_state() {
                Ok(Some(bytes)) => {
                    states.insert(entry.id.clone(), bytes);
                }
                Ok(None) => {}
                Err(error) => self.state_errors.push(error.to_string()),
            }
        }
        states
    }

    /// The reasons states could not be saved or restored since the last call.
    pub fn take_state_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.state_errors)
    }

    pub fn plugin_ids(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.id.clone()).collect()
    }

    /// The parameters plugin `id` declares. Empty for an unknown plugin or one without any.
    pub fn plugin_parameters(&self, id: &str) -> Vec<ParameterInfo> {
        self.find(id).map(|p| p.parameters()).unwrap_or_default()
    }

    /// The window handle of CLAP plugin `id`'s first live stage. `None` for any other plugin or when
    /// no stage is attached (a stage is what owns the plugin instance).
    #[cfg(feature = "clap")]
    pub fn clap_gui(&self, id: &str) -> Option<crate::clap::PluginGui> {
        self.find(id)?.clap_gui()
    }

    /// The latency plugin `id` reports, for display (no delay compensation exists).
    pub fn plugin_latency(&self, id: &str) -> Option<crate::LatencyReport> {
        self.find(id)?.latency()
    }

    /// Sets parameter `parameter` of plugin `id` through the plugin's own parameter target. False
    /// when the plugin is not loaded or refuses the id or value.
    pub fn set_plugin_parameter(&self, id: &str, parameter: &str, value: f64) -> bool {
        self.regs
            .targets
            .iter()
            .filter(|t| t.owner == id)
            .any(|t| t.target.set_parameter(parameter, value))
    }

    /// The current value of parameter `parameter` of plugin `id`.
    pub fn plugin_parameter(&self, id: &str, parameter: &str) -> Option<f64> {
        self.find(id)?.parameter(parameter)
    }

    fn find(&self, id: &str) -> Option<&dyn Plugin> {
        let entry = self.entries.iter().find(|e| e.id == id)?;
        Some(entry.plugin.as_ref())
    }

    pub fn stage_ids(&self, kind: Option<StageKind>) -> Vec<String> {
        self.regs.stages.ids(kind)
    }

    pub fn midi_map_names(&self) -> Vec<String> {
        self.regs.maps.keys().cloned().collect()
    }

    /// Routes the plugins' parameter targets through `router`, now and for later registrations.
    /// The previous router (if any) loses them first; `None` detaches them from all routers.
    pub fn bind_router(&mut self, router: Option<Arc<ParameterRouter>>) {
        if let Some(old) = self.regs.router.take() {
            for target in &self.regs.targets {
                old.unregister_target(&target.prefix);
            }
        }
        if let Some(new) = &router {
            for target in &self.regs.targets {
                // Prefixes were checked when the plugin registered them.
                new.register_target(&target.prefix, Arc::clone(&target.target))
                    .expect("plugin prefixes are validated at registration");
            }
        }
        self.regs.router = router;
    }

    /// Creates the stage `stage_id` and inserts it at `at`/`slot`. The stage is removed when its
    /// plugin unloads.
    pub fn attach_stage(
        &mut self,
        stage_id: &str,
        point: &Arc<dyn InsertPoint>,
        at: InsertAt,
        slot: usize,
    ) -> Result<(), PluginError> {
        self.regs.stages.attach(stage_id, point, at, slot)
    }

    /// Clears a slot a stage was attached to. Does nothing if the slot is empty.
    pub fn detach_stage(&mut self, point: &Arc<dyn InsertPoint>, at: InsertAt, slot: usize) {
        self.regs.stages.detach(point, at, slot);
    }

    /// Themes the plugins registered, in registration order.
    pub fn themes(&self) -> &[ProvidedTheme] {
        &self.regs.themes
    }

    /// Replaces the MIDI mappings with the plugin's named map.
    pub fn apply_midi_map(&self, map_name: &str, mapper: &MidiMapper) -> Result<(), PluginError> {
        let entry = self
            .regs
            .maps
            .get(map_name)
            .ok_or_else(|| PluginError::UnknownMap(map_name.to_owned()))?;
        mapper
            .load_from_json(&entry.json)
            .map_err(|e| PluginError::InvalidMap {
                name: map_name.to_owned(),
                reason: e.to_string(),
            })
    }
}

impl Drop for PluginRegistry {
    fn drop(&mut self) {
        self.unload_all();
    }
}
