//! Start-up flags that need parsing beyond a plain match: `--settings[=TAB]`, `--midi-sim=PATH` and
//! `--demo-*`.

/// The tabs `--settings=TAB` accepts, in the Tauri settings overlay's nav order (page ids).
const TABS: [&str; 22] = [
    "audio",
    "appearance",
    "library",
    "sync",
    "automix",
    "recording",
    "broadcast",
    "dvs",
    "video",
    "connector",
    "discord",
    "lighting",
    "timecode",
    "laser",
    "dmx",
    "osc",
    "link",
    "midi",
    "mapping",
    "plugins",
    "stems",
    "about",
];

/// `--settings` opens the overlay on the first tab, `--settings=midi` on the named one (case is
/// ignored); the returned id names a Tauri settings page. `Ok(None)` when the flag is absent;
/// `Err` names an unknown tab.
pub fn settings_tab(args: &[String]) -> Result<Option<&'static str>, String> {
    for arg in args {
        if arg == "--settings" {
            return Ok(Some(TABS[0]));
        }
        if let Some(name) = arg.strip_prefix("--settings=") {
            return TABS
                .iter()
                .find(|tab| tab.eq_ignore_ascii_case(name))
                .map(|tab| Some(*tab))
                .ok_or_else(|| format!("unknown settings tab {name:?} ({})", TABS.join(", ")));
        }
    }
    Ok(None)
}

/// `--no-plugins`: load no plugin this run, for when one takes the app down.
pub fn no_plugins(args: &[String]) -> bool {
    has(args, "--no-plugins")
}

/// `--video-output`: open the video output window at start.
pub fn video_output(args: &[String]) -> bool {
    has(args, "--video-output")
}

/// `--midi-sim=PATH`: the recorded trace that stands in for the MIDI controller (`midi_sim`).
pub fn midi_sim(args: &[String]) -> Result<Option<&str>, String> {
    for arg in args {
        if arg == "--midi-sim" || arg == "--midi-sim=" {
            return Err("use --midi-sim=PATH with a recorded trace".to_owned());
        }
        if let Some(path) = arg.strip_prefix("--midi-sim=") {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// `--demo-map` attaches the mock MIDI backend and loads the demo controller map (see `demo_map`)
/// into a temporary map file, so the mapping editor has bindings to show.
pub fn demo_map(args: &[String]) -> bool {
    has(args, "--demo-map")
}

/// `--demo-library`: the scratch library of generated tracks.
pub fn demo_library(args: &[String]) -> bool {
    has(args, "--demo-library")
}

/// `--demo-automix`: click tracks, automix on and deck A playing.
pub fn demo_automix(args: &[String]) -> bool {
    has(args, "--demo-automix")
}

/// `--demo-record`: a recording started into the scratch folder.
pub fn demo_record(args: &[String]) -> bool {
    has(args, "--demo-record")
}

/// `--demo-lighting`: lighting streaming to a stand-in strip on loopback.
pub fn demo_lighting(args: &[String]) -> bool {
    has(args, "--demo-lighting")
}

fn has(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

/// The `--demo-*` flags. Each points some state at a temporary folder (the map file, the library,
/// the recording folder) and saves preferences there too, never into the user's preferences file.
pub const DEMO_FLAGS: [&str; 5] = [
    "--demo-map",
    "--demo-library",
    "--demo-automix",
    "--demo-record",
    "--demo-lighting",
];

/// True when any demo flag is on the command line.
pub fn demo_run(args: &[String]) -> bool {
    args.iter()
        .any(|a| DEMO_FLAGS.contains(&a.as_str()) || a.starts_with("--demo-scene="))
}

/// DEMO / TEST ONLY. A staged state of the window for screenshots (`--demo-scene=NAME`): states
/// that need engine or window setup that no other demo flag makes. Each implies the demo library
/// (scratch folder, temporary preferences) and the mock-device banner rules of the other demos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemoScene {
    /// FX strip open, the echo running on channel A.
    Fx,
    /// Sampler drawer open, pads loaded, the Bass loop pad playing.
    Sampler,
    /// Deck A: hot cues set, playing from cue 3, a one-beat loop active over the beat grid.
    Cues,
    /// Deck A plays its track on a loop, hot enough to clip: the meters and the clip lamp show.
    Meters,
    /// Deck A on its STEMS tab (pair with `--mock-stems` so the stems are live).
    Stems,
    /// Deck A plays the file named by `OPENMIXER_DEMO_TRACK`, so a real track can be previewed.
    Track,
}

/// The scene names `--demo-scene=` accepts.
const SCENES: [(&str, DemoScene); 6] = [
    ("sampler", DemoScene::Sampler),
    ("cues", DemoScene::Cues),
    ("meters", DemoScene::Meters),
    ("stems", DemoScene::Stems),
    ("track", DemoScene::Track),
    ("fx", DemoScene::Fx),
];

/// `--demo-scene=NAME`. `Ok(None)` when the flag is absent; `Err` names an unknown scene.
pub fn demo_scene(args: &[String]) -> Result<Option<DemoScene>, String> {
    let Some(name) = args.iter().find_map(|a| a.strip_prefix("--demo-scene=")) else {
        return Ok(None);
    };
    SCENES
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, scene)| Some(*scene))
        .ok_or_else(|| {
            format!("unknown demo scene {name:?} (sampler, cues, meters, stems, track, fx)")
        })
}

/// The environment variable that names an audio file for `--demo-scene=track`.
pub const DEMO_TRACK_ENV: &str = "OPENMIXER_DEMO_TRACK";

/// The file named by [`DEMO_TRACK_ENV`], when it is set and not empty.
pub fn demo_track(value: Option<std::ffi::OsString>) -> Option<std::path::PathBuf> {
    value.filter(|v| !v.is_empty()).map(Into::into)
}

/// `--mock-stems` (or a non-empty `OPENMIXER_MOCK_STEMS`) attaches the stem service with the mock
/// separator: no model, no runtime. For demos and tests.
pub fn mock_stems(args: &[String]) -> bool {
    args.iter().any(|a| a == "--mock-stems")
        || std::env::var_os("OPENMIXER_MOCK_STEMS").is_some_and(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn settings_flag_parses_bare_named_and_absent() {
        assert_eq!(settings_tab(&args(&["--mock-device"])), Ok(None));
        assert_eq!(settings_tab(&args(&["--settings"])), Ok(Some("audio")));
        assert_eq!(
            settings_tab(&args(&["--mock-device", "--settings=MIDI"])),
            Ok(Some("midi"))
        );
        assert_eq!(
            settings_tab(&args(&["--settings=appearance"])),
            Ok(Some("appearance"))
        );
        assert_eq!(
            settings_tab(&args(&["--settings=about"])),
            Ok(Some("about"))
        );
        assert_eq!(
            settings_tab(&args(&["--settings=stems"])),
            Ok(Some("stems"))
        );
        assert_eq!(
            settings_tab(&args(&["--settings=Video"])),
            Ok(Some("video"))
        );
        assert_eq!(
            settings_tab(&args(&["--settings=Connector"])),
            Ok(Some("connector"))
        );
        assert_eq!(
            settings_tab(&args(&["--settings=Discord"])),
            Ok(Some("discord"))
        );
        assert_eq!(
            settings_tab(&args(&["--settings=Lighting"])),
            Ok(Some("lighting"))
        );
        assert!(settings_tab(&args(&["--settings=nosuchtab"])).is_err());
    }

    #[test]
    fn mapping_tab_and_demo_map_flags_parse() {
        assert_eq!(
            settings_tab(&args(&["--settings=mapping"])),
            Ok(Some("mapping"))
        );
        assert_eq!(
            settings_tab(&args(&[
                "--mock-device",
                "--settings=MAPPING",
                "--demo-map"
            ])),
            Ok(Some("mapping"))
        );
        assert!(demo_map(&args(&["--mock-device", "--demo-map"])));
        assert!(!demo_map(&args(&["--mock-device", "--settings=mapping"])));
        assert!(!demo_map(&args(&["--demo-map-extra"])));
        assert!(demo_library(&args(&["--demo-library"])));
        assert!(demo_automix(&args(&["--demo-automix"])));
        assert!(demo_record(&args(&["--demo-record"])));
        for flag in DEMO_FLAGS {
            assert!(demo_run(&args(&[flag])), "{flag}");
        }
        assert!(demo_run(&args(&["--demo-map"])));
        assert!(!demo_run(&args(&["--demo-map-extra", "--mock-device"])));
        assert!(!demo_run(&args(&["--demo-scene-extra"])));
    }

    #[test]
    fn midi_sim_flag_needs_a_path_and_is_not_a_demo() {
        assert_eq!(midi_sim(&args(&["--mock-device"])), Ok(None));
        assert_eq!(
            midi_sim(&args(&["--mock-device", "--midi-sim=take.json"])),
            Ok(Some("take.json"))
        );
        assert!(midi_sim(&args(&["--midi-sim"])).is_err());
        assert!(midi_sim(&args(&["--midi-sim="])).is_err());
        assert!(!demo_run(&args(&["--midi-sim=take.json"])));
    }

    #[test]
    fn demo_lighting_is_a_demo_run() {
        assert!(demo_lighting(&args(&["--demo-lighting"])));
        assert!(!demo_lighting(&args(&["--mock-device"])));
        assert!(demo_run(&args(&["--demo-lighting"])));
    }

    #[test]
    fn demo_scene_flag_parses_names_and_rejects_unknown() {
        assert_eq!(demo_scene(&args(&["--mock-device"])), Ok(None));
        assert_eq!(
            demo_scene(&args(&["--demo-scene=sampler"])),
            Ok(Some(DemoScene::Sampler))
        );
        assert_eq!(
            demo_scene(&args(&["--mock-device", "--demo-scene=CUES"])),
            Ok(Some(DemoScene::Cues))
        );
        assert!(demo_scene(&args(&["--demo-scene=turntable"])).is_err());
        assert!(demo_scene(&args(&["--demo-scene=platter"])).is_err());
        assert!(demo_run(&args(&["--demo-scene=meters"])));
    }

    #[test]
    fn demo_track_needs_a_non_empty_value() {
        assert_eq!(demo_track(None), None);
        assert_eq!(demo_track(Some("".into())), None);
        assert_eq!(
            demo_track(Some("/music/a.flac".into())),
            Some(std::path::PathBuf::from("/music/a.flac"))
        );
    }

    #[test]
    fn no_plugins_flag_is_recognised() {
        assert!(no_plugins(&args(&["--mock-device", "--no-plugins"])));
        assert!(!no_plugins(&args(&["--mock-device"])));
    }

    #[test]
    fn mock_stems_flag_is_recognised() {
        assert!(mock_stems(&args(&["--mock-device", "--mock-stems"])));
        assert!(!mock_stems(&args(&["--mock-device"])));
    }
}
