use super::*;
use om_core::XfaderAssign;
use om_video::{DeckInput, FadeSide};
use std::path::{Path, PathBuf};

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];
const BLACK: [u8; 4] = [0, 0, 0, 255];

/// Positions for decks A and B on their natural sides; C and D have no track.
fn at(a: Option<f64>, b: Option<f64>, crossfader: f32) -> VideoInputs {
    let mut inputs = VideoInputs {
        crossfader,
        ..VideoInputs::default()
    };
    inputs.decks[0].position = a;
    inputs.decks[1].position = b;
    inputs
}

fn write_png(path: &Path, rgba: [u8; 4]) {
    let png = VideoFrame::solid(160, 120, rgba).unwrap().to_png().unwrap();
    std::fs::write(path, png).unwrap();
}

/// A service whose deck positions the test sets, and the clips' folder.
struct Rig {
    dir: tempfile::TempDir,
    at: Arc<Mutex<VideoInputs>>,
    link: Arc<VideoLink>,
    service: Arc<VideoService>,
}

impl Rig {
    fn new(edit: impl FnOnce(&Path, &mut VideoPrefs)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut prefs = VideoPrefs {
            enabled: true,
            width: 160,
            height: 120,
            fps: 10,
            ..VideoPrefs::default()
        };
        edit(dir.path(), &mut prefs);
        let at = Arc::new(Mutex::new(VideoInputs::default()));
        let source = Arc::clone(&at);
        let link = Arc::new(VideoLink::default());
        let inputs: InputSource = Box::new(move || *source.lock_unpoisoned());
        let service = VideoService::with_inputs(Arc::clone(&link), inputs, &prefs);
        Self {
            dir,
            at,
            link,
            service,
        }
    }

    /// Two stills: red on A, blue on B.
    fn stills() -> Self {
        Self::new(|dir, prefs| {
            write_png(&dir.join("a.png"), RED);
            write_png(&dir.join("b.png"), BLUE);
            prefs.decks[0].path = path(dir, "a.png");
            prefs.decks[1].path = path(dir, "b.png");
        })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Renders one frame at these positions and returns its middle pixel.
    fn render(&self, a: Option<f64>, b: Option<f64>, crossfader: f32) -> [u8; 4] {
        *self.at.lock_unpoisoned() = at(a, b, crossfader);
        self.service.step();
        self.pixel().expect("a frame")
    }

    fn pixel(&self) -> Option<[u8; 4]> {
        let view = self.service.frame_png()?;
        let frame = VideoFrame::from_png(&view.png).unwrap();
        assert_eq!((frame.width(), frame.height()), (view.width, view.height));
        frame.pixel(view.width / 2, view.height / 2)
    }
}

fn path(dir: &Path, name: &str) -> String {
    dir.join(name).to_string_lossy().into_owned()
}

/// Polls until `done`, failing after a generous deadline.
fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::yield_now();
    }
}

#[test]
fn the_crossfader_mixes_the_two_decks() {
    let rig = Rig::stills();
    assert_eq!(rig.render(Some(0.0), Some(0.0), 0.0), RED);
    assert_eq!(rig.render(Some(0.0), Some(0.0), 1.0), BLUE);
    assert_eq!(rig.render(Some(0.0), Some(0.0), 0.5), [128, 0, 128, 255]);
    // A lone picture shows in full, and no track at all is black.
    assert_eq!(rig.render(None, Some(0.0), 0.0), BLUE);
    assert_eq!(rig.render(None, None, 0.5), BLACK);

    let status = rig.service.status();
    assert!(status.enabled && status.running);
    assert_eq!((status.width, status.height, status.fps), (160, 120, 10));
    assert_eq!(status.frames_rendered, 5);
    assert!(status.decks[0].ready && status.decks[1].ready);
    assert_eq!(status.decks[0].state, VideoDeckState::Idle);
    assert_eq!(status.decks[0].path, rig.path("a.png").to_string_lossy());
    assert_eq!(status.hint, "");
    assert_eq!(rig.service.frame_png().unwrap().frame, 5);
    assert_eq!(
        rig.link.status(),
        VideoSnapshot {
            enabled: true,
            frames: 5,
            ready_a: true,
            ready_b: true,
            ready_c: false,
            ready_d: false,
        }
    );
}

#[test]
fn deck_positions_pick_frames_after_the_offset_and_loop() {
    let rig = Rig::new(|dir, prefs| {
        let clip = dir.join("seq");
        std::fs::create_dir(&clip).unwrap();
        write_png(&clip.join("0.png"), RED);
        write_png(&clip.join("1.png"), GREEN);
        prefs.decks[0].path = path(dir, "seq");
        prefs.decks[0].offset_seconds = 2.0;
    });
    let state = || rig.service.status().decks[0].state;
    assert_eq!(rig.render(Some(1.0), None, 0.0), BLACK);
    assert_eq!(state(), VideoDeckState::Waiting);
    assert_eq!(rig.render(Some(2.0), None, 0.0), RED);
    assert_eq!(rig.render(Some(2.1), None, 0.0), GREEN);
    assert_eq!(rig.render(Some(2.2), None, 0.0), RED, "looped");
    assert_eq!(state(), VideoDeckState::Showing);

    // A new offset and no loop re-time the open clip.
    let mut prefs = rig.service.live_prefs();
    prefs.decks[0].offset_seconds = 0.0;
    prefs.loop_clips = false;
    rig.service.set_prefs(&prefs);
    assert_eq!(rig.render(Some(0.1), None, 0.0), GREEN);
    assert_eq!(rig.render(Some(0.2), None, 0.0), BLACK);
    assert_eq!(state(), VideoDeckState::Ended);
}

#[test]
fn the_same_settings_do_not_reopen_and_reload_does() {
    let rig = Rig::stills();
    assert_eq!(rig.render(Some(0.0), None, 0.0), RED);
    write_png(&rig.path("a.png"), WHITE);

    rig.service.set_prefs(&rig.service.live_prefs());
    assert_eq!(rig.render(Some(0.0), None, 0.0), RED, "not reopened");

    rig.service.reload();
    assert_eq!(rig.render(Some(0.0), None, 0.0), WHITE);
}

#[test]
fn a_changed_path_or_size_takes_effect_live() {
    let rig = Rig::stills();
    write_png(&rig.path("c.png"), GREEN);
    assert_eq!(rig.render(Some(0.0), None, 0.0), RED);

    let mut prefs = rig.service.live_prefs();
    prefs.decks[0].path = path(rig.dir.path(), "c.png");
    rig.service.set_prefs(&prefs);
    assert_eq!(rig.render(Some(0.0), None, 0.0), GREEN);

    prefs.width = 320;
    prefs.height = 180;
    rig.service.set_prefs(&prefs);
    rig.render(Some(0.0), None, 0.0);
    let view = rig.service.frame_png().unwrap();
    assert_eq!((view.width, view.height), (320, 180));

    prefs.decks[0].path = String::new();
    rig.service.set_prefs(&prefs);
    assert_eq!(rig.render(Some(0.0), None, 0.0), BLACK);
    assert_eq!(rig.service.status().decks[0].state, VideoDeckState::Empty);
    assert!(!rig.service.status().decks[0].ready);
}

#[test]
fn a_bad_path_is_reported_and_the_other_deck_still_shows() {
    let rig = Rig::new(|dir, prefs| {
        write_png(&dir.join("b.png"), BLUE);
        prefs.decks[0].path = path(dir, "missing.png");
        prefs.decks[1].path = path(dir, "b.png");
    });
    assert_eq!(rig.render(Some(0.0), Some(0.0), 0.0), BLUE);
    let status = rig.service.status();
    assert_eq!(status.decks[0].state, VideoDeckState::Failed);
    assert!(!status.decks[0].ready);
    assert!(status.decks[0].error.contains("missing.png"), "{status:?}");
    assert!(status.decks[1].ready);
    assert_eq!(status.decks[1].error, "");

    // The file turns up and a reload opens it.
    write_png(&rig.path("missing.png"), RED);
    rig.service.reload();
    assert_eq!(rig.render(Some(0.0), Some(0.0), 0.0), RED);
    assert!(rig.service.status().decks[0].ready);
}

#[test]
fn a_video_file_without_ffmpeg_gives_a_hint() {
    let rig = Rig::new(|dir, prefs| {
        std::fs::write(dir.join("clip.mp4"), b"not really").unwrap();
        prefs.decks[0].path = path(dir, "clip.mp4");
    });
    rig.service.set_ffmpeg_binary(rig.path("no-such-ffmpeg"));
    assert_eq!(rig.render(Some(0.0), None, 0.0), BLACK);
    // The clip is decoded on its own thread, so the failure shows on a later pass.
    wait_for("the failure", || {
        rig.service.step();
        rig.service.status().decks[0].state == VideoDeckState::Failed
    });
    let status = rig.service.status();
    assert!(status.hint.contains("OPENMIXER_FFMPEG"), "{status:?}");
}

#[test]
fn an_unchanged_picture_keeps_its_number() {
    let rig = Rig::stills();
    let number = |a, xf| {
        rig.render(a, Some(0.0), xf);
        rig.service.frame_raw().unwrap().1
    };
    let first = number(Some(0.0), 0.0);
    assert_eq!(number(Some(0.0), 0.0), first);
    // A still looks the same wherever the deck is.
    assert_eq!(number(Some(7.5), 0.0), first);
    assert_eq!(rig.service.status().frames_rendered, 3);
    assert_eq!(number(Some(7.5), 1.0), first + 1);

    // Off and on again is a new picture, never an earlier number.
    rig.service.set_enabled(false);
    rig.service.step();
    rig.service.set_enabled(true);
    assert_eq!(number(Some(7.5), 1.0), first + 2);
}

#[test]
fn disabled_video_renders_nothing() {
    let rig = Rig::new(|dir, prefs| {
        write_png(&dir.join("a.png"), RED);
        prefs.decks[0].path = path(dir, "a.png");
        prefs.enabled = false;
    });
    rig.service.step();
    rig.service.reload();
    rig.service.step();
    let status = rig.service.status();
    assert!(!status.enabled && !status.running);
    assert_eq!(status.frames_rendered, 0);
    assert_eq!(status.decks[0].state, VideoDeckState::Empty);
    assert_eq!(rig.service.frame_png(), None);
    assert_eq!(rig.link.status(), VideoSnapshot::default());
}

#[test]
fn video_ids_enable_disable_and_reload() {
    let rig = Rig::stills();
    let send = |id: &str, value: f64| rig.service.set_param(&id.parse().unwrap(), value);
    assert!(send("video.enable", 0.0));
    assert!(!rig.service.live_prefs().enabled);
    assert!(rig.service.frame_png().is_none());
    // Ignored while off, and a non-finite value changes nothing.
    assert!(send("video.reload", 1.0));
    assert!(send("video.enable", f64::NAN));
    assert!(!rig.service.live_prefs().enabled);

    assert!(send("video.enable", 1.0));
    assert_eq!(rig.render(Some(0.0), None, 0.0), RED);
    write_png(&rig.path("a.png"), WHITE);
    assert!(send("video.reload", 0.0), "below 0.5 does not trigger");
    assert_eq!(rig.render(Some(0.0), None, 0.0), RED);
    assert!(send("video.reload", 1.0));
    assert_eq!(rig.render(Some(0.0), None, 0.0), WHITE);
    assert!(!send("record.start", 1.0));
}

#[test]
fn editing_another_setting_keeps_a_controllers_switch() {
    let rig = Rig::stills();
    rig.service.set_enabled(false);
    let mut prefs = VideoPrefs {
        loop_clips: false,
        ..rig.service.live_prefs()
    };
    // The stored switch is still on, so it does not override the controller's off.
    prefs.enabled = true;
    rig.service.set_prefs(&prefs);
    assert!(!rig.service.live_prefs().enabled);
    assert!(!rig.service.live_prefs().loop_clips);
}

#[test]
fn inputs_come_from_the_four_decks_their_assignments_and_the_crossfader() {
    let mut snapshot = om_automix::blank_snapshot(4);
    snapshot.mixer.crossfader = 0.25;
    for deck in [0, 2] {
        snapshot.decks[deck].loaded = true;
        snapshot.decks[deck].file_sample_rate = 48_000.0;
        snapshot.decks[deck].position_frames = 72_000 * (deck as i64 + 1);
    }
    // Decks 2 and 4 are empty: no position, whatever its counters say.
    for deck in [1, 3] {
        snapshot.decks[deck].loaded = false;
        snapshot.decks[deck].position_frames = 10;
    }
    // Deck 3 is assigned right; deck 4 left; decks 1 and 2 stay thru.
    snapshot.mixer.channels[2].assign = XfaderAssign::Right;
    snapshot.mixer.channels[3].assign = XfaderAssign::Left;
    let inputs = VideoInputs::from_snapshot(&snapshot);
    assert_eq!(inputs.crossfader, 0.25);
    use FadeSide::{Left, Right};
    assert_eq!(
        inputs.decks,
        [
            DeckInput::at(Some(1.5), Left),
            DeckInput::at(None, Right),
            DeckInput::at(Some(4.5), Right),
            DeckInput::at(None, Left),
        ]
    );
}

#[test]
fn a_two_deck_engine_leaves_decks_c_and_d_without_a_position() {
    let mut snapshot = om_automix::blank_snapshot(2);
    snapshot.decks.iter_mut().for_each(|d| d.loaded = false);
    let inputs = VideoInputs::from_snapshot(&snapshot);
    assert!(inputs.decks.iter().all(|d| d.position.is_none()));
}

#[test]
fn all_four_decks_reach_the_picture_and_the_status() {
    let rig = Rig::new(|dir, prefs| {
        let colours = [RED, BLUE, GREEN, WHITE];
        for (i, (deck, colour)) in prefs.decks.iter_mut().zip(colours).enumerate() {
            let name = format!("{i}.png");
            write_png(&dir.join(&name), colour);
            deck.path = path(dir, &name);
        }
    });
    let mut inputs = VideoInputs {
        crossfader: 1.0,
        ..VideoInputs::default()
    };
    inputs.decks.iter_mut().for_each(|d| d.position = Some(0.0));
    *rig.at.lock_unpoisoned() = inputs;
    rig.service.step();
    // Right side: blue (deck B) and white (deck D) in equal parts.
    assert_eq!(rig.pixel(), Some([128, 128, 255, 255]));
    let status = rig.service.status();
    assert!(status
        .decks
        .iter()
        .all(|d| d.state == VideoDeckState::Showing));
    let link = rig.link.status();
    assert!(link.ready_a && link.ready_b && link.ready_c && link.ready_d);
}

#[test]
fn a_large_output_previews_small() {
    let rig = Rig::new(|dir, prefs| {
        write_png(&dir.join("a.png"), RED);
        prefs.decks[0].path = path(dir, "a.png");
        (prefs.width, prefs.height) = (1920, 1080);
    });
    *rig.at.lock_unpoisoned() = at(Some(0.0), None, 0.0);
    rig.service.step();
    let view = rig.service.frame_png().expect("a preview");
    assert_eq!((view.width, view.height), PREVIEW_MAX);
    let (raw, number) = rig.service.frame_raw().expect("the full frame");
    assert_eq!((raw.width(), raw.height(), number), (1920, 1080, 1));
}

#[test]
fn the_engine_snapshot_carries_the_video_state() {
    let (engine, _audio) = DjEngine::new(2);
    let engine = Arc::new(engine);
    let dir = tempfile::tempdir().unwrap();
    write_png(&dir.path().join("a.png"), RED);
    let mut prefs = VideoPrefs {
        enabled: true,
        ..VideoPrefs::default()
    };
    prefs.decks[0].path = path(dir.path(), "a.png");
    let service = VideoService::new(&engine, &prefs);
    service.step();
    let snapshot = engine.snapshot();
    assert!(snapshot.video.enabled && snapshot.video.ready_a && !snapshot.video.ready_b);
    assert_eq!(snapshot.video.frames, 1);
    assert_eq!(snapshot.read(&"video.ready.a".parse().unwrap()), Some(1.0));
}

#[test]
fn the_worker_renders_follows_changes_and_stops() {
    let rig = Rig::stills();
    *rig.at.lock_unpoisoned() = at(Some(0.0), None, 0.0);
    rig.service.start();
    rig.service.start();
    wait_for("a red frame", || rig.pixel() == Some(RED));
    rig.service.set_enabled(false);
    wait_for("the clips to close", || !rig.service.status().running);
    let stopped_at = rig.service.status().frames_rendered;
    rig.service.set_enabled(true);
    wait_for("more frames", || {
        rig.service.status().frames_rendered > stopped_at
    });
    assert!(rig.service.stop(), "joined");
    assert!(!rig.service.stop(), "nothing left to stop");
}

#[test]
fn a_disabled_worker_stops_at_once() {
    let rig = Rig::new(|_, prefs| prefs.enabled = false);
    rig.service.start();
    assert!(rig.service.stop());
}
