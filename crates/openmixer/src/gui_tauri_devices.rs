//! The Tauri window's MIDI, mapping and plugins pages: the same `om-ui` page logic the GPUI
//! settings tabs used (`MidiSettingsPage`, `MappingEditorPage`, the plugin host over the
//! composition), turned into the page data the front end draws.

use crate::gui_tauri_settings::PrefsStore;
use om_controllers::midi::{BindingDraft, Conflict, Keep, MapMode, MidiKind, BUILTIN_MAPS};
use om_core::ParamId;
use om_ui::labels::param_label;
use om_ui::mapping_editor::{mode_label, MappingEditorPage, MappingFilter as UiFilter};
use om_ui::preferences::{ClapScan, Preferences};
use om_ui::settings::{
    learn_group, learnable_targets, LearnOptions, MidiHost, MidiInputs, MidiSettingsPage,
    PluginHost, LEARN_CONTROLS,
};
use om_ui::theme::Source;
use om_ui_tauri::{
    Choice, ClapSection, DevicesHost, HidSection, LearnChange, MappingChange, MappingConflict,
    MappingFilter, MappingForm, MappingPage, MappingRow, MidiChange, MidiPage, Notice, PluginParam,
    PluginRow, PluginSlotRow, PluginsChange, PluginsPage, View,
};
use openmixer::composition::AppComposition;
use openmixer::midi::MidiService;
use openmixer::plugin_slots::{
    cost_text, fault_text, put_bypass, put_slot, slot_channels, slot_label,
};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// Lines the MIDI monitor keeps, newest first.
const MONITOR_LINES: usize = 50;

const KINDS: [(MidiKind, &str, &str); 3] = [
    (MidiKind::Cc, "cc", "CC"),
    (MidiKind::Note, "note", "Note"),
    (MidiKind::PitchBend, "pitchBend", "Pitch bend"),
];

const MODES: [MapMode; 6] = [
    MapMode::Absolute,
    MapMode::Relative,
    MapMode::RelativeTwosComplement,
    MapMode::Button,
    MapMode::Toggle,
    MapMode::Absolute14,
];

pub struct Devices {
    store: Rc<PrefsStore>,
    /// The learn that is waiting: its target and the map's generation when it was armed.
    learning: RefCell<Option<(String, u64)>>,
    mapping: RefCell<Option<MappingEditorPage>>,
}

impl Devices {
    pub fn new(store: Rc<PrefsStore>) -> Self {
        Self {
            store,
            learning: RefCell::new(None),
            mapping: RefCell::new(None),
        }
    }

    fn composition(&self) -> &Rc<RefCell<AppComposition>> {
        self.store.composition()
    }

    fn midi_service(&self) -> Option<Arc<MidiService>> {
        self.composition().borrow().services.midi.clone()
    }

    fn prefs(&self) -> Preferences {
        self.composition().borrow().prefs.clone()
    }

    fn edit_prefs(&self, edit: impl FnOnce(&mut Preferences) -> bool) {
        self.store.edit_prefs(edit);
    }

    // ---- MIDI ----

    fn midi_page(&self) -> MidiPage {
        let Some(midi) = self.midi_service() else {
            return MidiPage {
                hid: hid_section(&self.composition().borrow()),
                ..MidiPage::default()
            };
        };
        let composition = self.composition().borrow();
        let prefs = &composition.prefs;
        let decks = composition.engine.num_decks();
        MidiPage {
            available: true,
            inputs: MidiInputs::input_names(&*midi),
            enable_all: prefs.midi.enable_all,
            enabled_inputs: prefs.midi.enabled_inputs.clone(),
            map_file: prefs.effective_map_file().display().to_string(),
            map_error: midi.map_error(&prefs.effective_map_file()),
            unmapped: midi.mapper().num_mappings() == 0,
            builtin_maps: builtin_choices(),
            hid: hid_section(&composition),
            live_targets: live_targets(&midi),
            learn_controls: LEARN_CONTROLS
                .iter()
                .map(|(id, label, _)| Choice::new(*id, *label))
                .collect(),
            targets: learn_choices(&learnable_targets(decks)),
            learning: self.learning.borrow().as_ref().map(|(t, _)| t.clone()),
        }
    }

    /// When the armed learn has ended, says what happened (a saved map, or nothing received).
    fn poll_learn(&self, midi: &MidiService) -> Option<Notice> {
        let (target, generation) = self.learning.borrow().clone()?;
        if midi.is_learning() {
            return None;
        }
        *self.learning.borrow_mut() = None;
        let label = param_label(&target);
        if midi.map_generation() == generation {
            return Some(Notice::error(format!(
                "Learn for {label} ended: no control was received"
            )));
        }
        Some(self.save_learned(midi, &label))
    }

    /// Saves the live map after a learn and makes its file the map in use.
    fn save_learned(&self, midi: &MidiService, label: &str) -> Notice {
        let mut saved = None;
        self.edit_prefs(|prefs| {
            let result = MidiSettingsPage::new(prefs, midi).save_learned_map(midi);
            let changed = matches!(result, Ok((_, true)));
            saved = Some(result);
            changed
        });
        match saved {
            Some(Ok((file, _))) => {
                // The Mapping page's editor still holds the map from before; make it anew.
                *self.mapping.borrow_mut() = None;
                Notice::info(format!(
                    "Learned a control for {label} and saved to {}",
                    file.display()
                ))
            }
            Some(Err(error)) => Notice::error(format!(
                "Learned a control for {label}, but the map was not saved: {error}"
            )),
            None => Notice::error("MIDI is not available"),
        }
    }

    fn set_map_file(&self, file: Option<PathBuf>) {
        // Read before the edit: the edit holds the composition.
        if let Some(midi) = self.midi_service() {
            self.edit_prefs(|prefs| MidiSettingsPage::new(prefs, &*midi).set_map_file(file));
        }
        // The editor keeps the path it was made with.
        *self.mapping.borrow_mut() = None;
    }

    fn apply_midi(&self, midi: &Arc<MidiService>, change: MidiChange) -> Option<Notice> {
        match change {
            MidiChange::EnableAll(all) => {
                self.edit_prefs(|p| MidiSettingsPage::new(p, &**midi).set_enable_all(all));
                None
            }
            MidiChange::ToggleInput(name) => {
                self.edit_prefs(|p| {
                    let on = !p.midi.enabled_inputs.contains(&name);
                    MidiSettingsPage::new(p, &**midi).set_input_enabled(&name, on)
                });
                None
            }
            MidiChange::LoadMap(path) => Some(self.load_map(midi, PathBuf::from(path))),
            MidiChange::LoadCurrentMap => Some(self.load_current(midi)),
            MidiChange::UseDefaultMap => {
                self.set_map_file(None);
                Some(Notice::info(
                    "The default map file is used from the next load",
                ))
            }
            MidiChange::UseBuiltinMap(file) => Some(self.use_builtin(midi, &file)),
            MidiChange::Learn(learn) => Some(self.arm(midi, &learn)),
            MidiChange::CancelLearn => Some(self.cancel_learn(midi)),
        }
    }

    /// Loads `file` as the controller map; the preference is stored only when the file loads.
    fn load_map(&self, midi: &MidiService, file: PathBuf) -> Notice {
        match midi.load_map(&file) {
            Ok(()) => {
                let shown = file.display().to_string();
                self.set_map_file(Some(file));
                Notice::info(format!("Loaded the map {shown}"))
            }
            Err(error) => Notice::error(format!("Map not loaded: {error}")),
        }
    }

    /// Makes the user's copy of the built-in map `file` the map in use.
    fn use_builtin(&self, midi: &MidiService, file: &str) -> Notice {
        let Some(map) = BUILTIN_MAPS.iter().find(|m| m.file == file) else {
            return Notice::error(format!("There is no built-in map {file}"));
        };
        let folder = self.store.folder().to_path_buf();
        let mut used = None;
        self.edit_prefs(|prefs| {
            let result = MidiSettingsPage::new(prefs, midi).use_builtin_map(midi, map, &folder);
            let changed = matches!(result, Ok((_, true)));
            used = Some(result);
            changed
        });
        // The editor keeps the path it was made with.
        *self.mapping.borrow_mut() = None;
        match used {
            Some(Ok((path, _))) => Notice::info(format!("Loaded the map {}", path.display())),
            Some(Err(error)) => Notice::error(format!("Map not loaded: {error}")),
            None => Notice::error("MIDI is not available"),
        }
    }

    fn load_current(&self, midi: &MidiService) -> Notice {
        let file = self.prefs().effective_map_file();
        match midi.load_map(&file) {
            Ok(()) => {
                *self.mapping.borrow_mut() = None;
                Notice::info(format!("Loaded the map {}", file.display()))
            }
            Err(error) => Notice::error(format!("Map not loaded: {error}")),
        }
    }

    /// Stops a waiting learn. A control that bound since the last poll is saved, not dropped.
    fn cancel_learn(&self, midi: &MidiService) -> Notice {
        midi.cancel_learn();
        let armed = self.learning.borrow().as_ref().map(|(_, g)| *g);
        if armed.is_some_and(|g| midi.map_generation() != g) {
            if let Some(notice) = self.poll_learn(midi) {
                return notice;
            }
        }
        *self.learning.borrow_mut() = None;
        Notice::info("Learn cancelled")
    }

    fn arm(&self, midi: &MidiService, learn: &LearnChange) -> Notice {
        let target = learn.target.as_str();
        let control = LEARN_CONTROLS
            .iter()
            .find(|(id, _, _)| *id == learn.control)
            .and_then(|(_, _, control)| *control);
        let generation = midi.map_generation();
        midi.arm_learn(
            target,
            LearnOptions {
                control,
                pickup: learn.pickup,
            },
        );
        *self.learning.borrow_mut() = Some((target.to_owned(), generation));
        Notice::info(format!(
            "Learning {}: move a control on the controller. Cancel stops it.",
            param_label(target)
        ))
    }

    // ---- Mapping ----

    /// The editor, made on first use over the live mapper; `None` without MIDI.
    fn with_mapping<R>(&self, f: impl FnOnce(&mut MappingEditorPage) -> R) -> Option<R> {
        let mut slot = self.mapping.borrow_mut();
        if slot.is_none() {
            *slot = self.composition().borrow().mapping_editor();
        }
        slot.as_mut().map(f)
    }

    fn mapping_page(&self) -> MappingPage {
        let map_file = self.prefs().effective_map_file().display().to_string();
        let learnable = learnable_targets(self.composition().borrow().engine.num_decks());
        self.with_mapping(|page| {
            let _ = page.tick();
            describe_mapping(page, map_file, &learnable)
        })
        .unwrap_or_default()
    }

    fn apply_mapping(&self, change: MappingChange) -> Option<Notice> {
        self.with_mapping(|page| {
            let result = run_mapping(page, change)?;
            Some(match result {
                Ok(()) if page.status().is_empty() => return None,
                Ok(()) => Notice::info(page.status()),
                Err(error) => Notice::error(error),
            })
        })
        .flatten()
    }

    // ---- Plugins ----

    fn plugins_page(&self) -> PluginsPage {
        let composition = self.composition().borrow();
        let prefs = &composition.prefs;
        let loaded = composition
            .plugins
            .plugin_ids()
            .into_iter()
            .map(|id| plugin_row(&composition, id))
            .collect();
        PluginsPage {
            available: true,
            folder: prefs.effective_plugin_folder().display().to_string(),
            disabled: composition.plugins.disabled(),
            slots: slot_rows(&composition),
            slot_choices: slot_choices(&composition),
            errors: composition.plugins.load_errors().to_vec(),
            skipped: composition
                .plugins
                .skipped_files()
                .iter()
                .map(|f| f.display().to_string())
                .collect(),
            loaded,
            builtins: PluginHost::builtins(&*composition)
                .into_iter()
                .map(|(id, name)| Choice::new(id, name))
                .collect(),
            clap: clap_section(&composition),
            theme_count: composition
                .themes
                .themes()
                .iter()
                .filter(|e| e.source == Source::Plugin)
                .count(),
        }
    }

    fn apply_plugins(&self, change: PluginsChange) -> Option<Notice> {
        let outcome = match change {
            PluginsChange::Refresh => return None,
            PluginsChange::Reload => self
                .run_plugin(|c| c.reload(), "Reloaded the plugin folder".into())
                .map(|done| self.with_problem_count(done)),
            PluginsChange::LoadBuiltin(id) => self
                .run_plugin(|c| c.load_builtin(&id), format!("Loaded {id}"))
                .map(|done| self.with_problem_count(done)),
            PluginsChange::Unload(id) => {
                self.run_plugin(|c| c.unload(&id), format!("Unloaded {id}"))
            }
            PluginsChange::SetParam { id, param, value } => {
                let result = self
                    .composition()
                    .borrow_mut()
                    .set_plugin_parameter(&id, &param, value);
                result.map(|()| None).map_err(|e| e.to_string())
            }
            PluginsChange::ClapScan(allow) => Ok(self.set_clap_scan(allow)),
            PluginsChange::ClapAcceptWarning => {
                let done = self.accept_clap_warning();
                Ok(self.with_problem_count(done))
            }
            PluginsChange::ClapRevokeWarning => Ok(self.withdraw_clap_warning()),
            PluginsChange::SetSlot { channel, plugin } => self.set_slot(channel, plugin),
            PluginsChange::SlotBypass { channel, bypass } => {
                self.edit_prefs(|p| put_bypass(p, channel, bypass));
                Ok(None)
            }
            PluginsChange::RetrySkipped(file) => self.retry_skipped(&file),
        };
        match outcome {
            Ok(notice) => notice,
            Err(error) => Some(Notice::error(error)),
        }
    }

    fn run_plugin(
        &self,
        f: impl FnOnce(&mut AppComposition) -> om_ui::settings::SettingsResult<()>,
        done: String,
    ) -> Result<Option<Notice>, String> {
        let result = f(&mut self.composition().borrow_mut());
        result.map_err(|e| e.to_string())?;
        Ok(Some(Notice::info(done)))
    }

    fn set_clap_scan(&self, allow: bool) -> Option<Notice> {
        self.edit_prefs(|p| {
            p.plugins.clap_scan = if allow {
                ClapScan::Allowed
            } else {
                ClapScan::Declined
            };
            true
        });
        Some(Notice::info(if allow {
            "Scanning the standard CLAP folders"
        } else {
            "Only the plugin folder is scanned for CLAP plugins"
        }))
    }

    fn accept_clap_warning(&self) -> Option<Notice> {
        self.edit_prefs(|p| {
            p.plugins.clap_warning_accepted = true;
            true
        });
        Some(Notice::info("Loading CLAP plugins"))
    }

    /// Takes the acceptance back: the policy change unloads the CLAP plugins and lists them as
    /// waiting again.
    fn withdraw_clap_warning(&self) -> Option<Notice> {
        self.edit_prefs(|p| {
            p.plugins.clap_warning_accepted = false;
            true
        });
        Some(Notice::info(
            "CLAP plugins are unloaded and wait until you accept the warning again",
        ))
    }

    /// Says how many plugins failed where a load has just run.
    fn with_problem_count(&self, done: Option<Notice>) -> Option<Notice> {
        let composition = self.composition().borrow();
        let plugins = &composition.plugins;
        match plugins.load_errors().len() + plugins.skipped_files().len() {
            0 => done,
            n => Some(Notice::error(format!(
                "{n} plugin problem(s), listed on this page"
            ))),
        }
    }

    fn set_slot(
        &self,
        channel: Option<usize>,
        plugin: Option<String>,
    ) -> Result<Option<Notice>, String> {
        let plugin = plugin.filter(|p| !p.is_empty());
        {
            let composition = self.composition().borrow();
            let channels = composition.engine.num_decks();
            if !slot_channels(channels).any(|c| c == channel) {
                return Err("there is no such plugin slot".to_owned());
            }
            let offered = slot_choices(&composition);
            if plugin
                .as_ref()
                .is_some_and(|id| !offered.iter().any(|c| &c.id == id))
            {
                return Err("that plugin cannot go in a slot".to_owned());
            }
        }
        self.edit_prefs(|p| {
            put_slot(p, channel, plugin);
            true
        });
        let composition = self.composition().borrow();
        Ok(composition
            .plugin_slot_error(channel)
            .map(|e| Notice::error(e.to_owned())))
    }

    fn retry_skipped(&self, file: &str) -> Result<Option<Notice>, String> {
        {
            let mut composition = self.composition().borrow_mut();
            composition
                .plugins
                .retry_skipped(std::path::Path::new(file))
                .map_err(|e| format!("could not try {file} again: {e}"))?;
            composition.reload_plugins();
        }
        Ok(self.with_problem_count(Some(Notice::info(format!("Tried {file} again")))))
    }
}

impl DevicesHost for Devices {
    fn midi(&self) -> View<MidiPage> {
        let notice = self.midi_service().and_then(|midi| self.poll_learn(&midi));
        View {
            page: self.midi_page(),
            notice,
        }
    }

    fn change_midi(&self, change: MidiChange) -> View<MidiPage> {
        let notice = match self.midi_service() {
            Some(midi) => self.apply_midi(&midi, change),
            None => Some(Notice::error("MIDI is not available")),
        };
        View {
            page: self.midi_page(),
            notice,
        }
    }

    fn mapping(&self) -> View<MappingPage> {
        View {
            page: self.mapping_page(),
            notice: None,
        }
    }

    fn change_mapping(&self, change: MappingChange) -> View<MappingPage> {
        let notice = self.apply_mapping(change);
        View {
            page: self.mapping_page(),
            notice,
        }
    }

    fn plugins(&self) -> View<PluginsPage> {
        View {
            page: self.plugins_page(),
            notice: None,
        }
    }

    fn change_plugins(&self, change: PluginsChange) -> View<PluginsPage> {
        let notice = self.apply_plugins(change);
        View {
            page: self.plugins_page(),
            notice,
        }
    }

    fn plugin_window(&self, id: &str) -> Option<Arc<dyn om_ui::settings::PluginWindow>> {
        PluginHost::plugin_window(&*self.composition().borrow(), id)
    }
}

// ---- Page data ----

fn learn_choices(ids: &[String]) -> Vec<Choice> {
    ids.iter()
        .map(|id| Choice::new(id.clone(), param_label(id)).under(learn_group(id)))
        .collect()
}

fn describe_mapping(
    page: &MappingEditorPage,
    map_file: String,
    learnable: &[String],
) -> MappingPage {
    let filter = page.filter();
    MappingPage {
        available: true,
        map_file,
        dirty: page.is_dirty(),
        learning: page.is_learning(),
        filter: MappingFilter {
            text: filter.text.clone(),
            group: filter.group.clone(),
            channel: filter.channel,
        },
        groups: page.groups(),
        rows: page
            .rows()
            .into_iter()
            .map(|r| MappingRow {
                index: r.index,
                text: r.text,
                group: r.group,
                conflicted: r.conflicted,
            })
            .collect(),
        selected: page.selected(),
        form: page.form().map(form_dto),
        conflicts: page
            .conflicts()
            .into_iter()
            .map(|c| MappingConflict {
                first: c.first,
                second: c.second,
                control: c.control,
            })
            .collect(),
        monitor: page.monitor_lines(MONITOR_LINES),
        kinds: KINDS
            .iter()
            .map(|(_, id, label)| Choice::new(*id, *label))
            .collect(),
        modes: MODES
            .iter()
            .map(|m| Choice::new(m.as_str(), mode_label(*m)))
            .collect(),
        targets: learn_choices(learnable),
    }
}

fn kind_id(kind: MidiKind) -> &'static str {
    KINDS
        .iter()
        .find(|(k, _, _)| *k == kind)
        .map_or("cc", |(_, id, _)| id)
}

fn hid_section(composition: &AppComposition) -> HidSection {
    let report = composition.hid_report();
    HidSection {
        hint: report.hint().map(str::to_owned),
        errors: [report.errors, report.refused].concat(),
        maps: report.maps,
        devices: report.devices,
    }
}

/// The live-affecting targets the map binds, each named once.
fn live_targets(midi: &MidiService) -> Vec<String> {
    let mut ids: Vec<String> = midi
        .mapper()
        .bindings()
        .into_iter()
        .map(|m| m.target)
        .filter(|t| ParamId::is_live_id(t))
        .collect();
    ids.sort();
    ids.dedup();
    ids.iter().map(|id| param_label(id)).collect()
}

fn form_dto(draft: &BindingDraft) -> MappingForm {
    MappingForm {
        kind: kind_id(draft.kind).to_owned(),
        channel: draft.channel.clone(),
        number: draft.number.clone(),
        target: draft.target.clone(),
        mode: draft.mode.as_str().to_owned(),
        min: draft.min.clone(),
        max: draft.max.clone(),
        step: draft.step.clone(),
        initial: draft.initial.clone(),
        invert: draft.invert,
        pickup: draft.pickup,
        shift: draft.shift,
        lsb: draft.lsb.clone(),
        error: draft.to_mapping().err().map(|e| e.to_string()),
    }
}

/// The form's fields onto `draft`; an unknown kind or mode keeps what the draft had.
fn fill_draft(draft: &mut BindingDraft, form: MappingForm) {
    if let Some((kind, _, _)) = KINDS.iter().find(|(_, id, _)| *id == form.kind) {
        draft.kind = *kind;
    }
    if let Some(mode) = MODES.iter().find(|m| m.as_str() == form.mode) {
        draft.mode = *mode;
    }
    draft.channel = form.channel;
    draft.number = form.number;
    draft.target = form.target;
    draft.min = form.min;
    draft.max = form.max;
    draft.step = form.step;
    draft.initial = form.initial;
    draft.invert = form.invert;
    draft.pickup = form.pickup;
    draft.shift = form.shift;
    draft.lsb = form.lsb;
}

/// Runs one mapping edit on the editor; `None` for a change that only re-reads the page.
fn run_mapping(page: &mut MappingEditorPage, change: MappingChange) -> Option<Result<(), String>> {
    Some(match change {
        MappingChange::Refresh => return None,
        MappingChange::SetFilter(f) => {
            page.set_filter(UiFilter {
                text: f.text,
                group: f.group,
                channel: f.channel,
            });
            return None;
        }
        MappingChange::Select(index) => {
            page.select(index);
            return None;
        }
        MappingChange::New => {
            page.new_form();
            return None;
        }
        MappingChange::SetForm(form) => {
            if let Some(draft) = page.form_mut() {
                fill_draft(draft, *form);
            }
            return None;
        }
        MappingChange::Apply => page.apply_form(),
        MappingChange::Duplicate => page.duplicate_selected(),
        MappingChange::Delete => page.delete_selected(),
        MappingChange::LearnSelected => page.learn_selected(),
        MappingChange::LearnNew(target) => page.learn_new(&target),
        MappingChange::CancelLearn => {
            page.cancel_learn();
            Ok(())
        }
        MappingChange::Undo => page.undo(),
        MappingChange::Redo => page.redo(),
        MappingChange::Save => page.save(),
        MappingChange::Import(path) => page.import(&PathBuf::from(path)),
        MappingChange::Export(path) => page.export(&PathBuf::from(path)),
        MappingChange::Reset => page.reset_to_default(),
        MappingChange::Resolve {
            first,
            second,
            keep,
        } => {
            let conflict = Conflict {
                first,
                second,
                control: String::new(),
            };
            let keep = if keep == "second" {
                Keep::Second
            } else {
                Keep::First
            };
            page.resolve_conflict(&conflict, keep)
        }
    })
}

fn plugin_row(composition: &AppComposition, id: String) -> PluginRow {
    let name = composition
        .plugins
        .plugin_name(&id)
        .unwrap_or_else(|| id.clone());
    let (fault, cost) = plugin_health(composition, &id);
    let params = PluginHost::plugin_parameters(composition, &id)
        .into_iter()
        .map(|p| PluginParam {
            text: p.display(),
            id: p.id,
            name: p.name,
            min: p.min,
            max: p.max,
            default: p.default,
            value: p.value,
        })
        .collect();
    PluginRow {
        name,
        fault,
        cost,
        latency: PluginHost::plugin_latency(composition, &id).map(|l| l.labelled()),
        has_window: has_window(composition, &id),
        params,
        id,
    }
}

/// Fault and cost of plugin `id`, as reported by the slots it sits in.
fn plugin_health(composition: &AppComposition, id: &str) -> (Option<String>, Option<String>) {
    let mut fault = None;
    let mut costs = Vec::new();
    for slot in composition
        .prefs
        .plugin_slots
        .iter()
        .filter(|s| s.plugin == id)
    {
        let Some(status) = composition.plugin_slot_status(slot.channel) else {
            continue;
        };
        if let Some(text) = fault_text(&status) {
            fault = Some(text.to_owned());
        }
        if status.fault().is_none() {
            costs.push(format!(
                "{}: {}",
                slot_label(slot.channel),
                cost_text(&status)
            ));
        }
    }
    (fault, (!costs.is_empty()).then(|| costs.join("; ")))
}

fn slot_rows(composition: &AppComposition) -> Vec<PluginSlotRow> {
    let chosen = &composition.prefs.plugin_slots;
    slot_channels(composition.engine.num_decks())
        .map(|channel| {
            let slot = chosen.iter().find(|s| s.channel == channel);
            let status = composition.plugin_slot_status(channel);
            let problem = match (slot, &status) {
                (None, _) => None,
                (Some(_), Some(status)) => fault_text(status).map(str::to_owned),
                (Some(_), None) => Some(composition.plugin_slot_error(channel).map_or_else(
                    || "Not loaded, the sound passes dry.".to_owned(),
                    str::to_owned,
                )),
            };
            PluginSlotRow {
                channel,
                label: slot_label(channel),
                plugin: slot.map(|s| s.plugin.clone()),
                bypass: slot.is_some_and(|s| s.bypass),
                problem,
                cost: status
                    .filter(|s| s.fault().is_none())
                    .map(|s| cost_text(&s)),
            }
        })
        .collect()
}

/// Loaded plugins that have a stage, then the built-ins (choosing one in a slot loads it).
fn slot_choices(composition: &AppComposition) -> Vec<Choice> {
    let plugins = &composition.plugins;
    plugins
        .plugin_ids()
        .into_iter()
        .filter(|id| plugins.has_stage(id))
        .map(|id| {
            let name = plugins.plugin_name(&id).unwrap_or_else(|| id.clone());
            Choice::new(id, name)
        })
        .chain(
            PluginHost::builtins(composition)
                .into_iter()
                .map(|(id, name)| Choice::new(id, name)),
        )
        .collect()
}

#[cfg(feature = "clap")]
fn has_window(composition: &AppComposition, id: &str) -> bool {
    composition.plugins.clap_gui(id).is_some()
}

#[cfg(not(feature = "clap"))]
fn has_window(_composition: &AppComposition, _id: &str) -> bool {
    false
}

fn clap_section(composition: &AppComposition) -> Option<ClapSection> {
    let status = PluginHost::clap_status(composition);
    if !status.supported {
        return None;
    }
    let plugins = &composition.prefs.plugins;
    Some(ClapSection {
        scan: match plugins.clap_scan {
            ClapScan::Unasked => "unasked",
            ClapScan::Allowed => "allowed",
            ClapScan::Declined => "declined",
        }
        .to_owned(),
        standard_folders: status.standard_folders,
        files: status.files,
        waiting: status.waiting,
        warning_accepted: plugins.clap_warning_accepted,
    })
}

fn builtin_choices() -> Vec<Choice> {
    BUILTIN_MAPS
        .iter()
        .map(|m| Choice::new(m.file, m.label))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_core::ParameterTarget;
    use om_ui_tauri::DevicesHost;
    use openmixer::startup::mock_output;
    use tempfile::TempDir;

    /// The pages over a composition with a mock controller, a mock output and a preferences file
    /// in `dir`, so nothing reaches a device or the user's files.
    fn devices(dir: &TempDir) -> Devices {
        let prefs_file = dir.path().join("prefs.json");
        let mut composition = AppComposition::with_defaults();
        let midi = om_controllers::midi::MockBackend::new();
        midi.add_input("Mock controller");
        composition.attach_midi(Box::new(midi));
        composition.prefs.midi.map_file =
            dir.path().join("map.json").to_string_lossy().into_owned();
        let store = PrefsStore::new(
            Rc::new(RefCell::new(composition)),
            mock_output(),
            prefs_file,
        );
        Devices::new(Rc::new(store))
    }

    fn learn(target: &str) -> LearnChange {
        LearnChange {
            target: target.into(),
            ..LearnChange::default()
        }
    }

    fn form(target: &str) -> MappingForm {
        MappingForm {
            kind: "cc".into(),
            channel: "1".into(),
            number: "7".into(),
            target: target.into(),
            mode: "absolute".into(),
            min: "0".into(),
            max: "1".into(),
            ..MappingForm::default()
        }
    }

    /// Each offered target learns into a binding the map checker accepts, over a range the app's
    /// router takes at both ends.
    #[test]
    fn every_learn_target_learns_a_valid_binding_the_router_takes() {
        let dir = TempDir::new().unwrap();
        let d = devices(&dir);
        let composition = d.composition().borrow();
        let router = composition.router.clone();
        let mapper = om_controllers::midi::MidiMapper::new();
        let note = om_controllers::midi::MidiEvent::from_bytes(&[0x90, 1, 127]).unwrap();
        for id in learnable_targets(composition.engine.num_decks()) {
            let request = om_controllers::midi::LearnRequest::for_target(&id);
            assert!(
                request.min <= request.initial && request.initial <= request.max,
                "{id}: {request:?}"
            );
            mapper.arm_learn(request.clone());
            mapper.handle_event(&note);
            let learned = mapper.bindings().pop().expect("a binding");
            assert_eq!(learned.target, id);
            let map = om_controllers::midi::MidiMap {
                name: "test".into(),
                mappings: vec![learned],
                ..om_controllers::midi::MidiMap::default()
            };
            assert_eq!(
                om_controllers::midi::check_map(&map),
                Vec::<String>::new(),
                "{id}"
            );
            // Services without a configuration, and a loop with no beat grid, may refuse.
            // Library ids are routed by the window's loop and shift by the mapper itself.
            let may_refuse = [
                "loop.quantized",
                "broadcast.",
                "video.",
                "discord.",
                "dvs.",
                "library.",
                "controller.",
            ];
            if !may_refuse.iter().any(|part| id.contains(part)) {
                for value in [request.min, request.max] {
                    assert!(router.set_parameter(&id, value), "{id} = {value}");
                }
            }
        }
    }

    #[test]
    fn the_midi_page_lists_the_controller_and_stores_the_input_choice() {
        let dir = TempDir::new().unwrap();
        let d = devices(&dir);
        let page = d.midi().page;
        assert!(page.available && page.enable_all);
        assert_eq!(page.inputs, vec!["Mock controller"]);
        assert!(page.targets.iter().any(|t| t.id == "mixer.crossfader"));
        assert!(page
            .targets
            .iter()
            .any(|t| { t.id == "sampler.pad0.mode" && t.label == "Sampler Pad 1 Mode" }));
        assert!(page.targets.iter().any(|t| t.id == "sampler.pad7.volume"));
        assert!(page.targets.iter().any(|t| t.id == "sampler.pad7.pitch"));
        assert!(page.targets.iter().any(|t| t.id == "sampler.pad7.gate"));
        d.change_midi(MidiChange::EnableAll(false));
        let page = d
            .change_midi(MidiChange::ToggleInput("Mock controller".into()))
            .page;
        assert!(!page.enable_all);
        assert_eq!(page.enabled_inputs, vec!["Mock controller"]);
        assert!(
            dir.path().join("prefs.json").exists(),
            "the choice is saved"
        );
    }

    #[test]
    fn learn_arms_a_target_and_cancel_clears_it() {
        let dir = TempDir::new().unwrap();
        let d = devices(&dir);
        let view = d.change_midi(MidiChange::Learn(learn("mixer.crossfader")));
        assert_eq!(view.page.learning.as_deref(), Some("mixer.crossfader"));
        assert!(view.notice.is_some_and(|n| !n.error));
        let view = d.change_midi(MidiChange::CancelLearn);
        assert_eq!(view.page.learning, None);
    }

    #[test]
    fn a_map_that_does_not_load_changes_nothing_and_says_why() {
        let dir = TempDir::new().unwrap();
        let d = devices(&dir);
        let before = d.midi().page.map_file;
        let missing = dir.path().join("nope.json").to_string_lossy().into_owned();
        let view = d.change_midi(MidiChange::LoadMap(missing));
        assert!(view.notice.is_some_and(|n| n.error));
        assert_eq!(view.page.map_file, before);
    }

    #[test]
    fn a_binding_is_typed_validated_applied_and_saved() {
        let dir = TempDir::new().unwrap();
        let d = devices(&dir);
        d.change_mapping(MappingChange::New);
        let view = d.change_mapping(MappingChange::SetForm(Box::new(form(""))));
        assert!(
            view.page.form.is_some_and(|f| f.error.is_some()),
            "no target yet"
        );
        d.change_mapping(MappingChange::SetForm(Box::new(form("mixer.crossfader"))));
        let view = d.change_mapping(MappingChange::Apply);
        assert_eq!(view.page.rows.len(), 1);
        assert!(view.page.rows[0].text.contains("Crossfader"));
        assert!(view.page.dirty);
        let view = d.change_mapping(MappingChange::Save);
        assert!(!view.page.dirty);
        assert!(dir.path().join("map.json").exists());
        let view = d.change_mapping(MappingChange::Undo);
        assert!(view.page.rows.is_empty());
    }

    #[test]
    fn the_form_round_trips_through_a_draft() {
        let mut draft = BindingDraft::from_mapping(&om_controllers::midi::Mapping {
            kind: MidiKind::Note,
            channel: 2,
            number: 36,
            target: "deck.0.play".into(),
            mode: MapMode::Button,
            min: 0.0,
            max: 1.0,
            step: 0.0,
            initial: 0.0,
            invert: false,
            center: None,
            lsb_number: -1,
            pickup: false,
            shift: false,
        });
        let mut dto = form_dto(&draft);
        assert_eq!((dto.kind.as_str(), dto.mode.as_str()), ("note", "button"));
        dto.kind = "pitchBend".into();
        dto.mode = "absolute14".into();
        dto.lsb = "39".into();
        fill_draft(&mut draft, dto);
        assert_eq!(
            (draft.kind, draft.mode),
            (MidiKind::PitchBend, MapMode::Absolute14)
        );
        assert_eq!(draft.lsb, "39");
        let mut bogus = form_dto(&draft);
        bogus.kind = "x".into();
        fill_draft(&mut draft, bogus);
        assert_eq!(
            draft.kind,
            MidiKind::PitchBend,
            "an unknown kind changes nothing"
        );
    }

    #[test]
    fn a_map_that_did_not_load_is_shown_and_survives_a_learn() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("map.json");
        std::fs::write(&file, "{ broken").unwrap();
        let d = devices(&dir);
        let midi = d.midi_service().unwrap();
        assert!(MidiHost::load_map(&*midi, &file).is_err());
        let error = d.midi().page.map_error.expect("the page says why");
        assert!(error.contains("did not load"), "{error}");
        assert!(d.composition().borrow().midi_map_banner().is_some());

        d.change_midi(MidiChange::Learn(learn("deck.0.play")));
        midi.mapper().handle_message(&[0x90, 36, 100]);
        let view = d.midi();
        assert!(view.notice.is_some_and(|n| !n.error), "learned and saved");
        let kept = dir.path().join("map.json.bad");
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "{ broken");
        let error = view.page.map_error.expect("still says where the file went");
        assert!(error.contains("kept as"), "{error}");
    }

    #[test]
    fn cancelling_after_a_control_moved_still_saves_the_binding() {
        let dir = TempDir::new().unwrap();
        let d = devices(&dir);
        let midi = d.midi_service().unwrap();
        d.change_midi(MidiChange::Learn(learn("deck.0.play")));
        midi.mapper().handle_message(&[0x90, 36, 100]);
        let view = d.change_midi(MidiChange::CancelLearn);
        assert!(view.notice.is_some_and(|n| n.text.contains("saved")));
        let saved = std::fs::read_to_string(dir.path().join("map.json")).unwrap();
        assert!(saved.contains("deck.0.play"), "{saved}");
    }

    #[test]
    fn a_learn_on_the_midi_page_shows_on_the_mapping_page_without_looking_unsaved() {
        let dir = TempDir::new().unwrap();
        let d = devices(&dir);
        assert!(d.mapping().page.rows.is_empty(), "the editor exists now");
        d.change_midi(MidiChange::Learn(LearnChange {
            target: "mixer.ch0.fader".into(),
            control: "relative".into(),
            pickup: true,
        }));
        d.midi_service()
            .unwrap()
            .mapper()
            .handle_message(&[0xB0, 7, 65]);
        d.midi();

        let page = d.mapping().page;
        assert_eq!(page.rows.len(), 1);
        assert!(!page.dirty, "the learn was saved");
        let form = d
            .change_mapping(MappingChange::Select(Some(page.rows[0].index)))
            .page
            .form
            .expect("a form");
        assert_eq!(form.mode, "relative");
        assert!(!form.pickup, "soft takeover is for knobs and faders");
    }

    #[test]
    fn the_midi_page_names_what_a_loaded_map_can_start_or_stop() {
        let dir = TempDir::new().unwrap();
        let d = devices(&dir);
        let file = dir.path().join("live.json");
        let map = r#"{"version":2,"mappings":[
            {"type":"note","number":1,"target":"record.toggle","mode":"button"},
            {"type":"note","number":2,"target":"deck.0.play","mode":"button"}]}"#;
        std::fs::write(&file, map).unwrap();
        let view = d.change_midi(MidiChange::LoadMap(file.to_string_lossy().into_owned()));
        assert_eq!(view.page.live_targets, ["Record Toggle"]);
        assert_eq!(view.page.hid, HidSection::default());
    }

    #[test]
    fn a_fresh_install_can_load_a_built_in_map_from_the_midi_page() {
        let dir = TempDir::new().unwrap();
        let d = devices(&dir);
        let page = d.midi().page;
        assert!(page.unmapped);
        for choice in page.builtin_maps {
            let view = d.change_midi(MidiChange::UseBuiltinMap(choice.id.clone()));
            assert!(view.notice.is_some_and(|n| !n.error), "{}", choice.id);
            assert!(!view.page.unmapped && view.page.map_error.is_none());
            assert_eq!(
                view.page.map_file,
                dir.path().join(&choice.id).display().to_string()
            );
        }
    }

    #[test]
    fn a_built_in_plugin_loads_and_unloads_and_a_bad_edit_says_why() {
        let dir = TempDir::new().unwrap();
        let d = devices(&dir);
        let page = d.plugins().page;
        let id = page.builtins.first().expect("a built-in plugin").id.clone();
        let page = d
            .change_plugins(PluginsChange::LoadBuiltin(id.clone()))
            .page;
        assert!(page.loaded.iter().any(|p| p.id == id), "loaded");
        assert!(
            page.builtins.iter().all(|b| b.id != id),
            "no longer offered"
        );
        let view = d.change_plugins(PluginsChange::Unload(id.clone()));
        assert!(view.page.loaded.is_empty() && view.page.builtins.iter().any(|b| b.id == id));
        let view = d.change_plugins(PluginsChange::Unload(id));
        assert!(
            view.notice.is_some_and(|n| n.error),
            "unloading what is not loaded says so"
        );
        let bad = PluginsChange::SetParam {
            id: "nope".into(),
            param: "x".into(),
            value: 1.0,
        };
        assert!(d.change_plugins(bad).notice.is_some_and(|n| n.error));
    }

    /// Pages over a fresh preferences file in `dir`, so slots and errors stay out of the user's.
    fn devices_in(dir: &TempDir) -> Devices {
        let prefs_file = dir.path().join("prefs.json");
        let composition = AppComposition::new(&prefs_file, None);
        let store = PrefsStore::new(
            Rc::new(RefCell::new(composition)),
            mock_output(),
            prefs_file,
        );
        Devices::new(Rc::new(store))
    }

    #[test]
    fn slots_hold_bypass_and_clear_a_plugin_and_have_names_and_cost() {
        let dir = TempDir::new().unwrap();
        let d = devices_in(&dir);
        let page = d.plugins().page;
        assert_eq!(
            page.slots
                .iter()
                .map(|s| s.label.as_str())
                .collect::<Vec<_>>(),
            ["Deck A", "Deck B", "Master"]
        );
        let gain = page
            .slot_choices
            .iter()
            .find(|c| c.id == "org.openmixer.example.gain")
            .expect("built-in offered")
            .id
            .clone();

        let view = d.change_plugins(PluginsChange::SetSlot {
            channel: Some(1),
            plugin: Some(gain.clone()),
        });
        assert!(view.notice.is_none(), "{:?}", view.notice);
        let deck_b = view
            .page
            .slots
            .iter()
            .find(|s| s.channel == Some(1))
            .expect("deck B");
        assert_eq!(deck_b.plugin.as_deref(), Some(gain.as_str()));
        assert!(deck_b.problem.is_none());
        assert!(deck_b.cost.is_some(), "cost shown for a running stage");
        assert!(view
            .page
            .loaded
            .iter()
            .any(|p| p.id == gain && p.name == "Example Gain"));

        let view = d.change_plugins(PluginsChange::SlotBypass {
            channel: Some(1),
            bypass: true,
        });
        assert!(view
            .page
            .slots
            .iter()
            .find(|s| s.channel == Some(1))
            .is_some_and(|s| s.bypass));

        let view = d.change_plugins(PluginsChange::SetSlot {
            channel: Some(1),
            plugin: None,
        });
        assert!(view
            .page
            .slots
            .iter()
            .find(|s| s.channel == Some(1))
            .is_some_and(|s| s.plugin.is_none()));
    }

    #[test]
    fn a_slot_refuses_a_channel_or_plugin_it_does_not_have_and_says_why() {
        let dir = TempDir::new().unwrap();
        let d = devices_in(&dir);
        let bad_channel = d.change_plugins(PluginsChange::SetSlot {
            channel: Some(9),
            plugin: None,
        });
        assert!(bad_channel.notice.is_some_and(|n| n.error));
        let bad_plugin = d.change_plugins(PluginsChange::SetSlot {
            channel: None,
            plugin: Some("no.such.plugin".into()),
        });
        assert!(bad_plugin.notice.is_some_and(|n| n.error));
    }

    #[test]
    fn a_failed_load_shows_its_error_and_the_notice_counts_it() {
        let dir = TempDir::new().unwrap();
        let bad = dir.path().join("bad.so");
        std::fs::write(&bad, "not a library").expect("write");
        let prefs_file = dir.path().join("prefs.json");
        let mut composition = AppComposition::new(&prefs_file, None);
        composition.prefs.plugin_folder = dir.path().display().to_string();
        let (_router, pairs) = om_audio::OutputRouter::new();
        composition.apply_preferences(&pairs, None, None);
        assert_eq!(composition.plugins.load_errors().len(), 1);
        let store = PrefsStore::new(
            Rc::new(RefCell::new(composition)),
            mock_output(),
            prefs_file,
        );
        let d = Devices::new(Rc::new(store));
        let view = d.change_plugins(PluginsChange::Reload);
        let notice = view.notice.expect("a notice");
        assert!(
            notice.error && notice.text.contains("1 plugin problem"),
            "{}",
            notice.text
        );
        assert_eq!(view.page.errors.len(), 1);
        assert!(
            view.page.errors[0].contains("bad.so"),
            "{:?}",
            view.page.errors
        );
    }

    #[test]
    fn the_page_says_when_plugins_are_off_for_the_run() {
        let dir = TempDir::new().unwrap();
        let prefs_file = dir.path().join("prefs.json");
        let mut composition = AppComposition::new(&prefs_file, None);
        composition.disable_plugins();
        let store = PrefsStore::new(
            Rc::new(RefCell::new(composition)),
            mock_output(),
            prefs_file,
        );
        let d = Devices::new(Rc::new(store));
        let page = d.plugins().page;
        assert!(page.disabled);
        let view = d.change_plugins(PluginsChange::LoadBuiltin(
            "org.openmixer.example.gain".into(),
        ));
        assert!(view.notice.is_some_and(|n| n.error), "nothing loads");
        assert!(view.page.loaded.is_empty());
    }
}
