//! Settings that will not survive a restart must be reported, not only printed.

use om_ui::preferences::Preferences;
use openmixer::composition::AppComposition;
use openmixer::wiring::save_prefs;

#[test]
fn an_unreadable_settings_file_is_named_at_start() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("preferences.json");
    std::fs::write(&file, "[]").unwrap();
    let composition = AppComposition::new(&file, None);
    let said = composition.prefs_problem.clone().expect("a banner");
    assert!(said.contains("A copy was kept"), "{said}");
    assert!(composition.prefs_replaceable);
}

#[test]
fn a_save_that_does_not_happen_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("preferences.json");
    let prefs = Preferences::default();
    assert_eq!(save_prefs(&prefs, true, &file), Ok(()));
    let kept = save_prefs(&prefs, false, &file).unwrap_err();
    assert!(kept.contains("not saved"), "{kept}");
    // The parent is a file, so nothing can be written under it.
    let blocked = save_prefs(&prefs, true, &file.join("child.json")).unwrap_err();
    assert!(
        blocked.starts_with("Settings could not be saved"),
        "{blocked}"
    );
}
