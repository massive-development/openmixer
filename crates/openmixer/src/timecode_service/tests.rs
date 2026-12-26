use super::*;
use om_controllers::midi::MockBackend;
use om_timecode::{FrameRate, MtcDecoder};

fn service(prefs: &TimecodePrefs) -> (Arc<TimecodeService>, MockBackend, Arc<TimecodeLink>) {
    let link = Arc::new(TimecodeLink::default());
    let service = TimecodeService::new(Arc::clone(&link), Arc::new(|_| None), 2, prefs);
    let midi = MockBackend::new();
    midi.add_output("Desk");
    (service, midi, link)
}

fn factory(midi: &MockBackend) -> MidiFactory {
    let midi = midi.clone();
    Arc::new(move || Ok(Box::new(midi.clone()) as Box<dyn MidiBackend>))
}

#[test]
fn nothing_opens_while_off() {
    let (service, midi, _) = service(&TimecodePrefs::default());
    let opened = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&opened);
    let backend = factory(&midi);
    service.attach(
        om_engine::OutputRouter::new().1,
        Arc::new(move || {
            flag.store(true, Ordering::Relaxed);
            backend()
        }),
    );
    service.apply();
    assert!(service.attached.lock_unpoisoned().worker.is_none());
    assert!(!opened.load(Ordering::Relaxed));
}

#[test]
fn mtc_locates_the_desk_and_stops_with_the_setting() {
    let mut prefs = TimecodePrefs {
        mtc_enabled: true,
        rate: FrameRate::F25,
        ..TimecodePrefs::default()
    };
    let (service, midi, link) = service(&prefs);
    prefs.midi_port = midi.clone().outputs().unwrap()[0].id.clone();
    service.attach(om_engine::OutputRouter::new().1, factory(&midi));
    service.set_prefs(&prefs);
    // Stand in for the audio tap: a paused deck resting at 65 s.
    link.publish(TimecodeClock {
        lead: Some(0),
        seconds: 65.0,
        ..TimecodeClock::default()
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut decoder = MtcDecoder::default();
    let mut located = None;
    while located.is_none() && Instant::now() < deadline {
        std::thread::sleep(TICK);
        located = midi
            .sent(&prefs.midi_port)
            .iter()
            .find_map(|message| decoder.push(message));
    }
    let (time, rate) = located.expect("a full frame");
    assert_eq!(
        (time.to_string().as_str(), rate),
        ("00:01:05:00", FrameRate::F25)
    );
    assert_eq!(service.status().time, "00:01:05:00");
    prefs.mtc_enabled = false;
    service.set_prefs(&prefs);
    assert!(service.attached.lock_unpoisoned().worker.is_none());
}
