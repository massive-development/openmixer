//! A demo run (any `--demo-*` flag) must never write the user's preferences file: its settings
//! changes go to a scratch file instead.

use om_plugins::{Plugin, PluginError, PluginInfo};
use om_ui::preferences::Preferences;
use om_ui::settings::PluginHost;
use openmixer::composition::{prefs_save_target, AppComposition};
use openmixer::plugin_state::state_file_for;
use openmixer::startup::{scope_demo_writes, stage_demo_lighting};
use std::path::PathBuf;

/// A plugin with state, so unloading writes `plugin-state.json`.
struct Stateful;

impl Plugin for Stateful {
    fn info(&self) -> PluginInfo {
        PluginInfo {
            id: "test.demo-state".into(),
            name: "Stateful".into(),
            version: "1".into(),
        }
    }

    fn on_load(&mut self, _host: &mut dyn om_plugins::PluginHost) {}

    fn save_state(&self) -> Result<Option<Vec<u8>>, PluginError> {
        Ok(Some(vec![7]))
    }
}

#[test]
fn a_demo_run_points_record_map_and_plugin_state_at_scratch() {
    let home = tempfile::tempdir().expect("tempdir");
    let scratch = tempfile::tempdir().expect("tempdir");
    let user_prefs = home.path().join("OpenMixer").join("preferences.json");
    let user_recordings = home.path().join("recordings");
    let user_map = home.path().join("controller_map.json");
    let mut prefs = Preferences::default();
    prefs.record.folder = user_recordings.to_string_lossy().into_owned();
    prefs.midi.map_file = user_map.to_string_lossy().into_owned();
    prefs.save(&user_prefs).expect("seed user prefs");
    let before = std::fs::read(&user_prefs).expect("read seeded file");

    let mut composition = AppComposition::new(&user_prefs, None);
    assert_eq!(
        composition.prefs.record.folder,
        user_recordings.to_string_lossy()
    );
    scope_demo_writes(&mut composition, scratch.path(), true);

    let record = PathBuf::from(&composition.prefs.record.folder);
    let map = PathBuf::from(&composition.prefs.midi.map_file);
    assert!(
        record.starts_with(scratch.path()),
        "record: {}",
        record.display()
    );
    assert!(map.starts_with(scratch.path()), "map: {}", map.display());
    assert_eq!(
        map.file_name().and_then(|n| n.to_str()),
        Some("demo-map.json")
    );
    assert!(
        map.is_file(),
        "the demo map is written into the scratch folder"
    );

    // Loading and saving a plugin's state stays beside the scratch preferences.
    composition
        .plugins
        .add_plugin(Box::new(Stateful))
        .expect("loads");
    PluginHost::unload(&mut composition, "test.demo-state").expect("unloads and saves state");
    let scratch_state = state_file_for(&scratch.path().join("preferences.json"));
    let user_state = state_file_for(&user_prefs);
    assert!(scratch_state.is_file(), "plugin state in scratch");
    assert!(!user_state.exists(), "user plugin state untouched");

    // A demo without --demo-map still points its map at scratch, not the user's map.
    let plain = scratch.path().join("plain-demo");
    scope_demo_writes(&mut composition, &plain, false);
    let plain_map = PathBuf::from(&composition.prefs.midi.map_file);
    let plain_record = PathBuf::from(&composition.prefs.record.folder);
    assert!(
        plain_map.starts_with(&plain),
        "map: {}",
        plain_map.display()
    );
    assert!(
        plain_record.starts_with(&plain),
        "record: {}",
        plain_record.display()
    );
    assert!(!plain_map.exists());

    assert_eq!(std::fs::read(&user_prefs).expect("read user file"), before);
    assert!(!user_map.exists(), "the user's map was never touched");
    assert!(
        !user_recordings.exists(),
        "the user's recordings folder was never touched"
    );
}

#[test]
fn a_demo_run_saves_settings_away_from_the_user_file() {
    let home = tempfile::tempdir().expect("tempdir");
    let scratch = tempfile::tempdir().expect("tempdir");
    let real = home.path().join("OpenMixer").join("preferences.json");
    Preferences::default()
        .save(&real)
        .expect("seed the user's file");
    let before = std::fs::read(&real).expect("read seeded file");

    // The composition loads the user's file (read only), as the demo window does.
    let composition = AppComposition::new(&real, None);
    let mut changed = composition.prefs.clone();
    changed.theme = "demo-only-change".into();

    // The window's save path for a demo run.
    let target = prefs_save_target(true, real.clone(), scratch.path());
    changed.save(&target).expect("demo save");

    assert_eq!(
        std::fs::read(&real).expect("read user file"),
        before,
        "a demo run must not write the user's preferences file"
    );
    let saved = std::fs::read_to_string(&target).expect("scratch file written");
    assert!(saved.contains("demo-only-change"));
}

#[test]
fn a_normal_run_saves_to_the_user_file() {
    let home = tempfile::tempdir().expect("tempdir");
    let scratch = tempfile::tempdir().expect("tempdir");
    let real = home.path().join("preferences.json");
    assert_eq!(prefs_save_target(false, real.clone(), scratch.path()), real);
}

#[test]
fn demo_lighting_drives_only_the_stand_in_and_leaves_the_user_file_alone() {
    let home = tempfile::tempdir().expect("tempdir");
    let user_prefs = home.path().join("preferences.json");
    let mut prefs = Preferences::default();
    prefs.lighting.host = "192.168.1.99".into();
    prefs.save(&user_prefs).expect("seed user prefs");
    let before = std::fs::read(&user_prefs).expect("read seeded file");

    let mut composition = AppComposition::new(&user_prefs, None);
    stage_demo_lighting(&mut composition);

    assert!(composition.prefs.lighting.host.starts_with("127.0.0.1:"));
    assert!(composition.lighting.is_enabled());
    composition.lighting.shutdown();
    assert_eq!(std::fs::read(&user_prefs).expect("read user file"), before);
}
