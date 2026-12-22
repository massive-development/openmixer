//! The stored sync settings reach the engine when the app is composed.

use om_engine::{KeepSync, SyncMode, SyncSettings};
use om_ui::preferences::Preferences;
use openmixer::composition::AppComposition;

#[test]
fn stored_sync_settings_are_in_force_at_start_up() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("preferences.json");
    let sync = SyncSettings {
        mode: SyncMode::Bar,
        keep: KeepSync {
            on_jump: false,
            ..KeepSync::default()
        },
    };
    let prefs = Preferences {
        sync,
        ..Preferences::default()
    };
    prefs.save(&file).expect("save");
    let composition = AppComposition::new(&file, None);
    assert_eq!(composition.engine.sync().settings(), sync);
}
