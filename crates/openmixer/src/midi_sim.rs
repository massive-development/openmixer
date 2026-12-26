//! `--midi-sim=PATH`: a recorded trace stands in for the controller. The app gets a mock MIDI
//! backend with one input named after the recorded device, so no MIDI hardware is opened.

use crate::midi::MidiService;
use om_controllers::midi::{replay_trace_to_mock, MidiBackend, MidiError, MidiTrace, MockBackend};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

/// Seconds added before the first event, so the window is up when the controls move.
const LEAD_IN_SECONDS: f64 = 2.0;

pub struct MidiSim {
    trace: MidiTrace,
    backend: MockBackend,
}

impl MidiSim {
    pub fn load(path: &Path) -> Result<Self, MidiError> {
        let trace = MidiTrace::from_file(path)?;
        let backend = MockBackend::new();
        backend.add_input(trace.device_name());
        Ok(Self { trace, backend })
    }

    /// The simulation `--midi-sim` asks for; `Ok(None)` without the flag.
    pub fn from_args(args: &[String]) -> Result<Option<Self>, String> {
        crate::flags::midi_sim(args)?
            .map(|path| {
                Self::load(Path::new(path)).map_err(|error| format!("--midi-sim={path}: {error}"))
            })
            .transpose()
    }

    /// The simulated input's id and name.
    pub fn device(&self) -> &str {
        self.trace.device_name()
    }

    pub fn trace(&self) -> &MidiTrace {
        &self.trace
    }

    /// The backend the app attaches instead of the system's.
    pub fn backend(&self) -> Box<dyn MidiBackend> {
        Box::new(self.backend.clone())
    }

    /// Opens the simulated input on `midi` and keeps it open whatever the preferences select.
    pub fn connect(&self, midi: &MidiService) {
        midi.pin_input(self.device());
    }

    /// Plays the trace into the input, blocking until it ends or `stop` is set. Returns how many
    /// messages arrived.
    pub fn play(&self, stop: &AtomicBool) -> usize {
        replay_trace_to_mock(&self.trace, &self.backend, self.device(), stop)
    }

    /// [`MidiSim::play`] on its own thread, after a short lead-in.
    pub fn start(mut self) -> io::Result<Replay> {
        for event in &mut self.trace.events {
            event.time = event.time.max(0.0) + LEAD_IN_SECONDS;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("openmixer-midi-sim".to_owned())
            .spawn(move || {
                let sent = self.play(&flag);
                let total = self.trace.events.len();
                eprintln!("openmixer: MIDI simulation ended, {sent} of {total} messages sent");
            })?;
        Ok(Replay {
            stop,
            thread: Some(thread),
        })
    }
}

/// A running simulation; dropping it stops and joins the thread.
pub struct Replay {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Replay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composition::AppComposition;
    use om_core::ParameterTarget;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    #[derive(Default)]
    struct Heard(Mutex<Vec<(String, f64)>>);

    impl ParameterTarget for Heard {
        fn set_parameter(&self, id: &str, value: f64) -> bool {
            self.0.lock().unwrap().push((id.to_owned(), value));
            true
        }
    }

    fn repo(file: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(file)
    }

    fn fixture() -> MidiSim {
        MidiSim::load(&repo("fixtures/controllers/generic_mixer_sim_trace.json")).unwrap()
    }

    #[test]
    fn the_fixture_drives_its_map_through_the_app_service() {
        let sim = fixture();
        assert_eq!(sim.device(), "Generic 4 Channel Mixer");
        let mut composition = AppComposition::with_defaults();
        composition.attach_midi(sim.backend());
        let midi = composition.services.midi.clone().unwrap();
        let heard = Arc::new(Heard::default());
        midi.set_target(heard.clone());
        midi.load_map_file(&repo("resources/controllers/generic_2deck_4ch_mixer.json"))
            .unwrap();
        sim.connect(&midi);
        // The preferences push selects nothing: the simulated input stays open.
        midi.select_inputs(false, &[]);
        assert_eq!(midi.open_inputs(), [sim.device()]);

        let sent = sim.play(&AtomicBool::new(false));

        assert_eq!(sent, sim.trace().events.len());
        let heard = heard.0.lock().unwrap();
        assert!(heard.contains(&("mixer.ch0.fader".to_owned(), 1.0)));
        assert!(heard.contains(&("deck.0.play".to_owned(), 1.0)));
    }

    #[test]
    fn dropping_a_replay_does_not_wait_for_the_trace() {
        let started = Instant::now();
        drop(fixture().start().unwrap());
        assert!(started.elapsed() < Duration::from_secs(LEAD_IN_SECONDS as u64));
    }

    #[test]
    fn a_missing_trace_names_the_flag_and_the_file() {
        let args = ["--midi-sim=/no/such/trace.json".to_owned()];
        let message = MidiSim::from_args(&args).err().unwrap();
        assert!(
            message.starts_with("--midi-sim=/no/such/trace.json: "),
            "{message}"
        );
        assert!(MidiSim::from_args(&[]).unwrap().is_none());
    }
}
