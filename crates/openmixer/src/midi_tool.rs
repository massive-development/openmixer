//! `--midi-list` and `--midi-capture`: record a controller into a trace that `--midi-sim` and the
//! tests replay (`docs/features/mapping-editor.md`). Neither opens audio, the library or the
//! preferences, and a capture opens only the chosen input.

use om_controllers::midi::{
    system_backend, MidiBackend, MidiError, MidiInputRouter, MidiMapper, MidiPortInfo, MidiTrace,
};
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::Arc;

/// The capture flags, or `None` when the arguments ask for neither.
#[derive(Debug, PartialEq, Eq)]
pub enum MidiCommand {
    List,
    Capture {
        /// An input's id or part of its name; `None` when there is only one input.
        select: Option<String>,
        /// `None`: standard output.
        out: Option<String>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum MidiToolError {
    #[error(transparent)]
    Midi(#[from] MidiError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("{problem}; {}", listing(.inputs))]
    Select {
        problem: String,
        inputs: Vec<MidiPortInfo>,
    },
    #[error("could not open the input: {0}")]
    Open(String),
    #[error("no MIDI messages arrived from {0}; nothing was written")]
    Empty(String),
    #[error("could not write {path}: {source}")]
    Write { path: String, source: io::Error },
}

pub fn command(args: &[String]) -> Result<Option<MidiCommand>, String> {
    if args.iter().any(|a| a == "--midi-list") {
        return Ok(Some(MidiCommand::List));
    }
    let (mut capture, mut select, mut out) = (false, None, None);
    for arg in args {
        if arg == "--midi-capture" {
            capture = true;
        } else if let Some(text) = arg.strip_prefix("--midi-capture=") {
            capture = true;
            select = Some(value(text, "--midi-capture=MATCH")?);
        } else if let Some(text) = arg.strip_prefix("--midi-capture-out=") {
            out = Some(value(text, "--midi-capture-out=PATH")?);
        } else if arg == "--midi-capture-out" {
            return Err("use --midi-capture-out=PATH".to_owned());
        }
    }
    match (capture, out) {
        (true, out) => Ok(Some(MidiCommand::Capture { select, out })),
        (false, Some(_)) => Err("--midi-capture-out needs --midi-capture".to_owned()),
        (false, None) => Ok(None),
    }
}

fn value(text: &str, usage: &str) -> Result<String, String> {
    if text.is_empty() {
        return Err(format!("use {usage}"));
    }
    Ok(text.to_owned())
}

fn listing(inputs: &[MidiPortInfo]) -> String {
    if inputs.is_empty() {
        return "no MIDI inputs found".to_owned();
    }
    let lines: String = inputs.iter().map(|p| format!("\n  {}", line(p))).collect();
    format!("inputs:{lines}")
}

fn line(port: &MidiPortInfo) -> String {
    format!("id: {}  name: {}", port.id, port.name)
}

/// One line per input.
pub fn list(backend: &mut dyn MidiBackend, out: &mut dyn Write) -> Result<(), MidiToolError> {
    let inputs = backend.inputs()?;
    if inputs.is_empty() {
        writeln!(out, "no MIDI inputs found")?;
    }
    for port in &inputs {
        writeln!(out, "{}", line(port))?;
    }
    Ok(())
}

/// The input with the id `select`, else the one whose name holds it (case ignored). Without
/// `select`, the only input.
pub fn pick(inputs: &[MidiPortInfo], select: Option<&str>) -> Result<MidiPortInfo, MidiToolError> {
    let fail = |problem: String| MidiToolError::Select {
        problem,
        inputs: inputs.to_vec(),
    };
    let Some(select) = select else {
        return match inputs {
            [only] => Ok(only.clone()),
            _ => Err(fail("choose one with --midi-capture=MATCH".to_owned())),
        };
    };
    if let Some(port) = inputs.iter().find(|p| p.id == select) {
        return Ok(port.clone());
    }
    let wanted = select.to_lowercase();
    let matches: Vec<&MidiPortInfo> = inputs
        .iter()
        .filter(|p| p.name.to_lowercase().contains(&wanted))
        .collect();
    match matches.as_slice() {
        [only] => Ok((*only).clone()),
        [] => Err(fail(format!("no input matches {select:?}"))),
        _ => Err(fail(format!("{select:?} matches more than one input"))),
    }
}

/// Records `port` until `wait` returns.
pub fn capture(
    backend: &mut dyn MidiBackend,
    port: &MidiPortInfo,
    wait: impl FnOnce() -> io::Result<()>,
) -> Result<MidiTrace, MidiToolError> {
    let router = MidiInputRouter::new(Arc::new(MidiMapper::new()));
    router.start_recording();
    let report = router.enable(backend, false, std::slice::from_ref(&port.id))?;
    if report.opened == 0 {
        return Err(MidiToolError::Open(report.failed.join(", ")));
    }
    wait()?;
    router.disable_all();
    let mut trace = router.stop_recording().unwrap_or_default();
    if trace.events.is_empty() {
        return Err(MidiToolError::Empty(port.name.clone()));
    }
    if trace.name.is_empty() {
        trace.name.clone_from(&port.name);
    }
    Ok(trace)
}

/// Runs the command on the system's MIDI stack. A capture ends on Enter or end of input.
pub fn run(command: &MidiCommand) -> Result<(), MidiToolError> {
    let mut backend = system_backend()?;
    let (select, out) = match command {
        MidiCommand::List => return list(backend.as_mut(), &mut io::stdout()),
        MidiCommand::Capture { select, out } => (select.as_deref(), out.as_deref()),
    };
    // Before the recording, so a mistyped folder does not cost a take.
    if let Some(path) = out {
        check_target(path)?;
    }
    let port = pick(&backend.inputs()?, select)?;
    eprintln!(
        "capturing from {}; operate the controller, then press Enter to stop and save \
         (Ctrl-C discards the capture)",
        port.name
    );
    let trace = capture(backend.as_mut(), &port, wait_for_enter)?;
    eprintln!("captured {} messages", trace.events.len());
    save(&trace.to_json(), out)
}

fn wait_for_enter() -> io::Result<()> {
    io::stdin().lock().read_line(&mut String::new()).map(drop)
}

fn check_target(path: &str) -> Result<(), MidiToolError> {
    let target = Path::new(path);
    let folder = target.parent().filter(|p| !p.as_os_str().is_empty());
    if target.is_dir() || folder.is_some_and(|p| !p.is_dir()) {
        return Err(MidiToolError::Write {
            path: path.to_owned(),
            source: io::Error::new(io::ErrorKind::NotFound, "not a file in an existing folder"),
        });
    }
    Ok(())
}

/// Writes to `out`, or to standard output. A failed write prints the take rather than lose it.
fn save(json: &str, out: Option<&str>) -> Result<(), MidiToolError> {
    let Some(path) = out else {
        writeln!(io::stdout(), "{json}")?;
        return Ok(());
    };
    std::fs::write(path, format!("{json}\n")).map_err(|source| {
        // Best effort: the write error is the one reported.
        let _ = writeln!(io::stdout(), "{json}");
        MidiToolError::Write {
            path: path.to_owned(),
            source,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_controllers::midi::MockBackend;

    fn parse(list: &[&str]) -> Result<Option<MidiCommand>, String> {
        let args: Vec<String> = list.iter().map(|s| (*s).to_owned()).collect();
        command(&args)
    }

    fn captured(select: Option<&str>, out: Option<&str>) -> MidiCommand {
        MidiCommand::Capture {
            select: select.map(str::to_owned),
            out: out.map(str::to_owned),
        }
    }

    fn port(id: &str, name: &str) -> MidiPortInfo {
        MidiPortInfo {
            id: id.to_owned(),
            name: name.to_owned(),
            ..MidiPortInfo::default()
        }
    }

    #[test]
    fn flags_parse_into_commands() {
        assert_eq!(parse(&["--mock-device"]), Ok(None));
        assert_eq!(parse(&["--midi-sim=a.json"]), Ok(None));
        assert_eq!(parse(&["--midi-list"]), Ok(Some(MidiCommand::List)));
        assert_eq!(parse(&["--midi-capture"]), Ok(Some(captured(None, None))));
        assert_eq!(
            parse(&["--midi-capture=ddj", "--midi-capture-out=a.json"]),
            Ok(Some(captured(Some("ddj"), Some("a.json"))))
        );
        assert_eq!(
            parse(&["--midi-capture-out=a.json", "--midi-capture"]),
            Ok(Some(captured(None, Some("a.json"))))
        );
    }

    #[test]
    fn incomplete_flags_are_refused() {
        for list in [
            &["--midi-capture="][..],
            &["--midi-capture", "--midi-capture-out="],
            &["--midi-capture", "--midi-capture-out"],
            &["--midi-capture-out=a.json"],
        ] {
            assert!(parse(list).is_err(), "{list:?}");
        }
    }

    #[test]
    fn an_input_is_picked_by_id_then_by_part_of_its_name() {
        let inputs = [port("a:1", "Pad Mini"), port("b:1", "Pad Mixer")];
        assert_eq!(pick(&inputs, Some("b:1")).unwrap(), inputs[1]);
        assert_eq!(pick(&inputs, Some("MIXER")).unwrap(), inputs[1]);
        assert_eq!(pick(&inputs[..1], None).unwrap(), inputs[0]);
    }

    #[test]
    fn an_unclear_choice_lists_the_inputs() {
        let inputs = [port("a:1", "Pad Mini"), port("b:1", "Pad Mixer")];
        for select in [None, Some("pad"), Some("deck")] {
            let message = pick(&inputs, select).unwrap_err().to_string();
            assert!(message.contains("id: a:1  name: Pad Mini"), "{message}");
            assert!(message.contains("Pad Mixer"), "{message}");
        }
        let message = pick(&[], None).unwrap_err().to_string();
        assert!(message.contains("no MIDI inputs found"), "{message}");
    }

    #[test]
    fn list_prints_one_line_per_input() {
        let mut backend = MockBackend::new();
        backend.add_input("Pad");
        backend.add_output("Lamp");
        let mut out = Vec::new();
        list(&mut backend, &mut out).unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), "id: Pad  name: Pad\n");
    }

    #[test]
    fn a_capture_holds_the_chosen_input_only() {
        let mut backend = MockBackend::new();
        backend.add_input("Pad");
        backend.add_input("Other");
        let hands = backend.clone();
        let chosen = port("Pad", "Pad");
        let trace = capture(&mut backend, &chosen, || {
            assert!(hands.inject("Pad", &[0x90, 1, 127]));
            assert!(!hands.inject("Other", &[0x90, 2, 127]));
            Ok(())
        })
        .unwrap();
        assert_eq!((trace.name.as_str(), trace.device.as_str()), ("Pad", "Pad"));
        assert_eq!(trace.events.len(), 1);
        assert_eq!(MidiTrace::from_json(&trace.to_json()).unwrap(), trace);
    }

    #[test]
    fn an_empty_capture_is_an_error() {
        let mut backend = MockBackend::new();
        backend.add_input("Pad");
        let result = capture(&mut backend, &port("Pad", "Pad"), || Ok(()));
        assert!(matches!(result, Err(MidiToolError::Empty(_))));
    }

    #[test]
    fn a_target_must_be_a_file_in_an_existing_folder() {
        let dir = tempfile::tempdir().unwrap();
        let inside = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        assert!(check_target("take.json").is_ok());
        assert!(check_target(&inside("take.json")).is_ok());
        assert!(check_target(&inside("missing/take.json")).is_err());
        assert!(check_target(&inside("")).is_err());
    }
}
