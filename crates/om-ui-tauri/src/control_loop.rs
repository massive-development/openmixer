//! The control thread (`om-ui-control`): builds the library hub when there is one (the services,
//! the track loader and the browser's [`LibraryPanel`]), then at 30 Hz runs the library calls and
//! the loads the front end queued, ticks the panel (which pumps the library and the track loader),
//! publishes what the decks show and reports the decks that changed and the loads that failed; it
//! also announces a stopped recording and an emptied stem queue through [`crate::notifications`];
//! in a `--ui-drive-out` run it rewrites the engine's state file every third tick (10 Hz). The
//! hub is not `Send`, so it lives on this thread alone; nothing here runs on the audio thread or
//! waits on a plugin.

use crate::artwork::{ArtworkChanged, ArtworkRuntime, ArtworkStore};
use crate::decks::{
    CueMetaCache, DeckChanged, Decks, LibrarySetup, LoadFailed, PublishedDeck, SuggestionCache,
    SuggestionKey,
};
use crate::drive::{drive_state, write_json_atomic};
use crate::header::{TickSetup, Ticker};
use crate::instruments::{InstrumentEvent, Instruments, Reported};
use crate::library::LibraryQueue;
use crate::media_keys::{MediaCommand, MediaSession};
use crate::notifications::{recording_notice, FinishedWatcher, Notifier};
use crate::pacer::Pacer;
use om_core::param_id::Namespace;
use om_core::ParameterRouter;
use om_engine::DjEngine;
use om_ui::library::hub::{LibraryHub, LibraryPanel};
use om_ui::library::LibraryRemote;
use om_ui_bridge::dispatch_control;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

/// Name of the control thread.
pub const CONTROL_THREAD: &str = "om-ui-control";
/// How often the loader is pumped.
const CONTROL_HZ: f64 = 30.0;
/// The drive state file is rewritten every this many ticks (10 Hz).
const STATE_EVERY: u64 = 3;

/// What the control thread works on.
pub(crate) struct ControlLoop {
    pub(crate) engine: Arc<DjEngine>,
    pub(crate) router: Arc<ParameterRouter>,
    pub(crate) decks: Arc<Decks>,
    /// Calls the commands made on the library browser, run here.
    pub(crate) library: Arc<LibraryQueue>,
    pub(crate) setup: Option<LibrarySetup>,
    /// Builds the step run beside the library (automix); `None` runs none.
    pub(crate) tick: Option<TickSetup>,
    pub(crate) stop: Arc<AtomicBool>,
    /// The drive run's state file (`<path>.state`); `None` writes nothing.
    pub(crate) drive_state: Option<PathBuf>,
    /// The sampler and stems the front end drives; reported through `instrument`.
    pub(crate) instruments: Arc<Instruments>,
    /// OS media controls, when the window enabled them.
    pub(crate) media: Option<MediaSession>,
    /// The last deck the media controls followed, so Pause then Play resumes it.
    pub(crate) media_lead: Option<usize>,
    /// Desktop notifications (recording, stems, broadcast trouble); disabled in checks.
    pub(crate) notifier: Notifier,
    /// Cover-art views shared with the commands; the worker is built with the library.
    pub(crate) artwork: Arc<ArtworkStore>,
    pub(crate) artwork_runtime: Option<ArtworkRuntime>,
    /// Saved cue metadata per deck, refreshed only on track, cue or library changes.
    pub(crate) cue_meta: CueMetaCache,
    pub(crate) suggestions: SuggestionCache,
    /// Browse and load requests from controllers, routed here while the library is open.
    pub(crate) remote: Arc<LibraryRemote>,
}

impl ControlLoop {
    /// Runs the loop on a thread named [`CONTROL_THREAD`]; `emit` and `failed` are called with no
    /// lock held.
    pub(crate) fn spawn(
        self,
        emit: impl Fn(DeckChanged) + Send + 'static,
        failed: impl Fn(LoadFailed) + Send + 'static,
        instrument: impl Fn(InstrumentEvent) + Send + 'static,
        artwork_changed: impl Fn(ArtworkChanged) + Send + 'static,
    ) -> std::io::Result<JoinHandle<()>> {
        std::thread::Builder::new()
            .name(CONTROL_THREAD.into())
            .spawn(move || self.run(emit, failed, instrument, artwork_changed))
    }

    fn run(
        mut self,
        emit: impl Fn(DeckChanged),
        failed: impl Fn(LoadFailed),
        instrument: impl Fn(InstrumentEvent),
        artwork_changed: impl Fn(ArtworkChanged),
    ) {
        let mut reported = Reported::default();
        let mut panel = self.attach_library(&emit);
        let mut ticker = panel
            .as_ref()
            .zip(self.tick.take())
            .map(|(panel, setup)| setup(panel.hub()));
        let started = Instant::now();
        let mut pacer = Pacer::new(CONTROL_HZ);
        let mut watcher = FinishedWatcher::default();
        let mut ticks: u64 = 0;
        let mut browsed = 0;
        while !self.stop.load(Ordering::Acquire) {
            let now = started.elapsed().as_secs_f64();
            let (failures, changes) = self.step(panel.as_mut(), ticker.as_mut(), now);
            failures.into_iter().for_each(&failed);
            changes.into_iter().for_each(&emit);
            self.report_finished(panel.as_ref(), &mut watcher);
            let notices = self.invalidate_artwork(panel.as_ref());
            notices
                .into_iter()
                .chain(self.pump_artwork())
                .for_each(&artwork_changed);
            let events = self.instruments.tick(panel.as_mut(), &mut reported);
            events.into_iter().for_each(&instrument);
            if let Some(panel) = panel.as_ref().filter(|p| p.browsed != browsed) {
                browsed = panel.browsed;
                instrument(InstrumentEvent::Browsed);
            }
            self.step_media(panel.as_ref());
            if ticks.is_multiple_of(STATE_EVERY) {
                self.write_drive_state();
            }
            ticks = ticks.wrapping_add(1);
            pacer.wait();
        }
        // Whoever still waits on the library finds it closed.
        self.library.discard();
    }

    // One tick: the library calls, the queued loads, the panel's own tick, the header's step
    // (automix), then what the decks show.
    fn step(
        &mut self,
        panel: Option<&mut LibraryPanel>,
        ticker: Option<&mut Ticker>,
        now: f64,
    ) -> (Vec<LoadFailed>, Vec<DeckChanged>) {
        let Some(panel) = panel else {
            self.library.discard();
            return (self.decks.run_loads(None), self.decks.tick(&self.engine));
        };
        self.library.run(panel);
        self.remote.apply(panel);
        let failures = self.run_loads(panel);
        panel.tick();
        // Automix steps after the panel has pumped the loader, before the decks are published, so a
        // track it just loaded shows at once.
        if let Some(ticker) = ticker {
            ticker(&self.engine, now);
        }
        let shown = published(
            panel,
            &self.engine,
            &mut self.cue_meta,
            &mut self.suggestions,
        );
        (failures, self.decks.publish(&self.engine, shown))
    }

    // A stopped recording, an emptied stem queue or broadcast trouble is announced once, off
    // this thread.
    fn report_finished(&self, panel: Option<&LibraryPanel>, watcher: &mut FinishedWatcher) {
        let broadcast = self.engine.snapshot().broadcast;
        let error = || self.engine.broadcast().error_message();
        if let Some(notice) = watcher.broadcast_trouble(&broadcast, error) {
            self.notifier.notify(notice);
        }
        if watcher.recording_finished(&self.engine.recorder().snapshot()) {
            let status = self.engine.recorder().status();
            self.notifier.notify(recording_notice(&status));
        }
        let finished = panel
            .map(LibraryPanel::take_finished_stems)
            .unwrap_or_default();
        let in_flight = panel.map_or(0, LibraryPanel::stems_in_flight);
        if let Some(notice) = watcher.stems_finished(in_flight, finished) {
            self.notifier.notify(notice);
        }
    }

    // A file the front end chose goes into the library first (so it is analysed like any track),
    // then onto its deck; the browser hears of the new track.
    fn run_loads(&self, panel: &LibraryPanel) -> Vec<LoadFailed> {
        let hub = panel.hub();
        let mut load = |deck: usize, path: &Path| {
            let mut hub = hub.borrow_mut();
            let LibraryHub {
                services, loader, ..
            } = &mut *hub;
            loader
                .load_file(&self.engine, services, deck, path, false)
                .map_err(|e| e.to_string())?;
            services.notify_library_changed();
            Ok(())
        };
        self.decks.run_loads(Some(&mut load))
    }

    // A drive run's state file; a failed write is retried on the next round, so it only logs.
    fn write_drive_state(&self) {
        let Some(path) = &self.drive_state else {
            return;
        };
        let bpms: Vec<Option<f64>> = (0..self.engine.num_decks())
            .map(|d| self.engine.deck_control(d).grid().map(|g| g.bpm()))
            .collect();
        let state = drive_state(&self.engine.snapshot(), &bpms);
        if let Err(error) = write_json_atomic(path, &state) {
            tracing::debug!(%error, "drive state not written");
        }
    }

    // Applies the media keys pressed since the last tick on the lead deck through the same control
    // ids the front end writes, then hands the deck's track and play state to the OS worker.
    fn step_media(&mut self, panel: Option<&LibraryPanel>) {
        if self.media.is_none() {
            return;
        }
        let Some(deck) = lead_deck(&self.engine, self.media_lead) else {
            return;
        };
        self.media_lead = Some(deck);
        let Some(media) = self.media.as_mut() else {
            return;
        };
        for command in media.drain() {
            apply_media_command(&self.engine, &self.router, deck, command);
        }
        let info = panel
            .map(|panel| panel.track_info(deck))
            .unwrap_or_default();
        let playing = self
            .engine
            .deck_snapshot(deck)
            .is_some_and(|deck| deck.playing);
        media.publish(&info.title, &info.artist, playing);
    }

    // Forwards the queued cover requests to the worker and publishes what it finished.
    fn pump_artwork(&self) -> Vec<ArtworkChanged> {
        self.artwork_runtime
            .as_ref()
            .map(ArtworkRuntime::pump)
            .unwrap_or_default()
    }

    // Tells the artwork store about covers changed by a scan before worker results are published,
    // so an old answer still in flight cannot settle over the new cover.
    fn invalidate_artwork(&self, panel: Option<&LibraryPanel>) -> Vec<ArtworkChanged> {
        let changed = panel
            .map(LibraryPanel::take_artwork_invalidations)
            .unwrap_or_default();
        if changed.is_empty() {
            return Vec::new();
        }
        self.artwork_runtime
            .as_ref()
            .map(|runtime| runtime.invalidate(changed))
            .unwrap_or_default()
    }

    // The hub is built here because it cannot move between threads; the decks the loader already
    // holds are reported at once.
    fn attach_library(&mut self, emit: &impl Fn(DeckChanged)) -> Option<LibraryPanel> {
        let library = self.setup.take().and_then(|setup| setup())?;
        let hub = LibraryHub::from_parts(library.services, library.loader);
        hub.borrow_mut().stem_host = library.stems;
        let db_path = hub.borrow().services.db_path().to_owned();
        self.artwork_runtime = Some(crate::artwork::runtime_for_library(
            &db_path,
            Arc::clone(&self.artwork),
        ));
        let panel = LibraryPanel::new(hub, Arc::clone(&self.engine));
        let remote = Arc::clone(&self.remote);
        self.router.register_typed(Namespace::Library, remote);
        let changes = self.decks.publish(
            &self.engine,
            published(
                &panel,
                &self.engine,
                &mut self.cue_meta,
                &mut self.suggestions,
            ),
        );
        changes.into_iter().for_each(emit);
        Some(panel)
    }
}

/// Each deck's track, waveform, header text, cached cue metadata and suggested cues.
fn published(
    panel: &LibraryPanel,
    engine: &DjEngine,
    cache: &mut CueMetaCache,
    suggestions: &mut SuggestionCache,
) -> Vec<PublishedDeck> {
    let hub = panel.hub().borrow();
    let library = hub.services.library();
    let revision = (library.cue_revision(), hub.services.revision());
    (0..engine.num_decks())
        .map(|deck| {
            let track_id = hub.loader.loaded_track(deck).map(|t| t.id);
            let snapshot = engine.deck_snapshot(deck);
            let hotcues = snapshot.map(|s| s.hotcues).unwrap_or_default();
            let meta = cache.metadata(deck, library, track_id, hotcues, revision);
            let key = SuggestionKey {
                track_id,
                length_frames: snapshot.map_or(0, |s| s.length_frames),
                hotcues,
                main_cue: snapshot.and_then(|s| s.main_cue),
                revision,
                vocal: hub
                    .loader
                    .vocal_activity(deck)
                    .map_or(0, |v| Arc::as_ptr(v) as usize),
                grid: engine
                    .deck_control(deck)
                    .grid()
                    .map_or(0, |g| Arc::as_ptr(&g) as *const () as usize),
            };
            let cue_suggestions = suggestions.get(deck, key, || {
                hub.loader.cue_suggestions(engine, library, deck)
            });
            PublishedDeck {
                cue_suggestions,
                ..PublishedDeck::of(&hub.loader, deck, meta)
            }
        })
        .collect()
}

/// The deck the media keys and now-playing widget follow: the sync leader's, else the first
/// playing deck, else the remembered deck while loaded, else the first loaded deck, else deck A.
fn lead_deck(engine: &DjEngine, remembered: Option<usize>) -> Option<usize> {
    let decks = engine.num_decks();
    if decks == 0 {
        return None;
    }
    let loaded = |deck: usize| engine.deck_snapshot(deck).is_some_and(|deck| deck.loaded);
    engine
        .sync()
        .leader()
        .filter(|&deck| deck < decks)
        .or_else(|| {
            (0..decks).find(|&deck| engine.deck_snapshot(deck).is_some_and(|deck| deck.playing))
        })
        .or_else(|| remembered.filter(|&deck| deck < decks && loaded(deck)))
        .or_else(|| (0..decks).find(|&deck| loaded(deck)))
        .or(Some(0))
}

fn apply_media_command(
    engine: &DjEngine,
    router: &ParameterRouter,
    deck: usize,
    command: MediaCommand,
) {
    let Some(state) = engine.deck_snapshot(deck) else {
        return;
    };
    let playing = state.playing;
    let wanted = match command {
        MediaCommand::Play => true,
        MediaCommand::Pause => false,
        MediaCommand::PlayPause => !playing,
    };
    // Starting an empty deck would mark it playing, block its load and leave it stuck.
    if wanted && !state.loaded {
        return;
    }
    if wanted == playing {
        return;
    }
    let id = format!("deck.{deck}.play");
    let value = if wanted { 1.0 } else { 0.0 };
    if let Err(error) = dispatch_control(router, &id, value) {
        tracing::debug!(%error, %id, "media key not routed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use om_core::jobs::WorkerPool;
    use om_testing::wait::wait_until;
    use om_ui::settings::SettingsResult;
    use om_ui::stems::{ModelState, StemHost, StemJob};
    use std::sync::Mutex;
    use std::time::Duration;

    struct Capture(Arc<Mutex<Vec<crate::notifications::Notice>>>);
    impl crate::notifications::NotificationBackend for Capture {
        fn show(&self, notice: &crate::notifications::Notice) -> Result<(), String> {
            self.0.lock().unwrap().push(notice.clone());
            Ok(())
        }
    }

    /// Blocks through control ticks by posting one empty library call each; every call runs on a
    /// tick after the previous one, so the loop finishes the tick before it in between.
    fn wait_control_ticks(queue: &LibraryQueue, ticks: usize) {
        for _ in 0..ticks {
            queue.call(|_| ()).expect("control loop answers");
        }
    }

    /// Stem host whose one gated job stays in flight until `release` is set.
    struct GatedStemHost {
        pool: WorkerPool<()>,
    }

    impl StemHost for GatedStemHost {
        fn model_state(&self) -> ModelState {
            ModelState::Installed(1)
        }
        fn licence(&self) -> Option<(String, String)> {
            None
        }
        fn accept_and_download(&mut self) -> SettingsResult<()> {
            Ok(())
        }
        fn cancel_download(&mut self) {}
        fn separator(&self) -> (String, i32) {
            ("htdemucs".into(), 1)
        }
        fn cache_bytes(&self) -> u64 {
            0
        }
        fn clear_cache(&mut self) -> SettingsResult<usize> {
            Ok(0)
        }
        fn set_max_cache_bytes(&mut self, _bytes: u64) {}
        fn auto_prepare(&self) -> bool {
            false
        }
        fn set_auto_prepare(&mut self, _on: bool) {}
        fn submit(&mut self, _job: StemJob) -> SettingsResult<om_core::jobs::JobHandle> {
            Ok(self.pool.submit(()))
        }
    }

    fn control(engine: &Arc<DjEngine>, setup: Option<LibrarySetup>) -> ControlLoop {
        let router = Arc::new(ParameterRouter::new());
        engine.register(&router);
        ControlLoop {
            engine: Arc::clone(engine),
            router,
            decks: Arc::new(Decks::new(engine)),
            library: Arc::default(),
            setup,
            tick: None,
            stop: Arc::new(AtomicBool::new(false)),
            drive_state: None,
            instruments: Arc::new(Instruments::new(None, Vec::new())),
            media: None,
            media_lead: None,
            notifier: Notifier::disabled(),
            artwork: Arc::default(),
            artwork_runtime: None,
            cue_meta: CueMetaCache::default(),
            suggestions: SuggestionCache::default(),
            remote: Arc::default(),
        }
    }

    fn loaded_engine() -> (
        Arc<DjEngine>,
        om_engine::DjEngineAudio,
        om_testing::fs::TempDir,
    ) {
        let dir = om_testing::fs::TempDir::new("om-ui-media-keys");
        let wav = dir.file("tone.wav");
        let samples = om_testing::signals::stereo_sine(220.0, 0.3, 44_100.0, 44_100);
        om_testing::wav::write_float_wav(&wav, 2, 44_100, &samples);
        let (engine, audio) = DjEngine::new(2);
        engine.deck(0).load(&wav).unwrap();
        engine.deck(1).load(&wav).unwrap();
        (Arc::new(engine), audio, dir)
    }

    #[test]
    fn the_lead_deck_prefers_the_leader_then_playing_then_a_remembered_loaded_deck() {
        let (engine, _audio, _dir) = loaded_engine();
        assert_eq!(lead_deck(&engine, None), Some(0));
        assert_eq!(
            lead_deck(&engine, Some(1)),
            Some(1),
            "remembered loaded deck"
        );
        engine.deck(1).set_playing(true);
        assert_eq!(lead_deck(&engine, Some(0)), Some(1));
        engine.deck(0).set_playing(true);
        assert_eq!(lead_deck(&engine, Some(1)), Some(0), "first playing deck");
        engine.sync().set_leader(Some(1));
        assert_eq!(lead_deck(&engine, Some(0)), Some(1), "leader wins");
    }

    #[test]
    fn media_keys_drive_the_lead_deck_through_the_control_ids() {
        let (engine, _audio, _dir) = loaded_engine();
        let mut control = control(&engine, None);
        let (session, worker) = MediaSession::split();
        control.media = Some(session);

        control.step_media(None);
        assert_eq!(
            worker.requests.try_recv().unwrap(),
            crate::media_keys::NowPlaying {
                title: String::new(),
                artist: String::new(),
                playing: false,
            }
        );

        worker.commands.send(MediaCommand::PlayPause).unwrap();
        control.step_media(None);
        assert!(engine.deck(0).is_playing());
        assert!(worker.requests.try_recv().unwrap().playing);
        assert!(matches!(
            worker.requests.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));

        // The leader takes the keys; its play state is the one the widget follows.
        engine.sync().set_leader(Some(1));
        worker.commands.send(MediaCommand::Play).unwrap();
        control.step_media(None);
        assert!(engine.deck(1).is_playing());
        assert!(matches!(
            worker.requests.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));

        worker.commands.send(MediaCommand::Pause).unwrap();
        control.step_media(None);
        assert!(!engine.deck(1).is_playing());
        assert!(!worker.requests.try_recv().unwrap().playing);
    }

    #[test]
    fn media_play_pause_ignores_an_empty_deck() {
        let engine = Arc::new(DjEngine::new(2).0);
        let mut control = control(&engine, None);
        let (session, worker) = MediaSession::split();
        control.media = Some(session);
        control.step_media(None);
        assert!(!worker.requests.try_recv().unwrap().playing);

        for command in [MediaCommand::PlayPause, MediaCommand::Play] {
            worker.commands.send(command).unwrap();
            control.step_media(None);
            assert!(!engine.deck(0).is_playing(), "an empty deck stays stopped");
            assert!(matches!(
                worker.requests.try_recv(),
                Err(std::sync::mpsc::TryRecvError::Empty)
            ));
        }
    }

    #[test]
    fn pause_then_play_resumes_the_same_lead_deck() {
        let (engine, _audio, _dir) = loaded_engine();
        let mut control = control(&engine, None);
        let (session, worker) = MediaSession::split();
        control.media = Some(session);

        // Deck B is playing while deck A is loaded too; the widget follows deck B.
        engine.deck(1).set_playing(true);
        control.step_media(None);
        assert!(worker.requests.try_recv().unwrap().playing);

        worker.commands.send(MediaCommand::Pause).unwrap();
        control.step_media(None);
        assert!(!engine.deck(1).is_playing());
        assert!(!worker.requests.try_recv().unwrap().playing);

        worker.commands.send(MediaCommand::PlayPause).unwrap();
        control.step_media(None);
        assert!(engine.deck(1).is_playing(), "resumes deck B, not deck A");
        assert!(!engine.deck(0).is_playing());
        assert!(worker.requests.try_recv().unwrap().playing);
    }

    #[test]
    fn a_hot_cue_change_is_emitted_from_the_named_thread() {
        let engine = Arc::new(DjEngine::new(2).0);
        let control = control(&engine, None);
        let stop = Arc::clone(&control.stop);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let emit = move |c| {
            let name = std::thread::current().name().map(str::to_owned);
            sink.lock().unwrap().push((c, name));
        };
        let handle = control.spawn(emit, |_| {}, |_| {}, |_| {}).unwrap();
        engine.deck(0).set_hotcue(0, 1_000);
        let emitted = || !seen.lock().unwrap().is_empty();
        assert!(wait_until(
            Duration::from_secs(5),
            Duration::from_millis(2),
            emitted
        ));
        stop.store(true, Ordering::Release);
        handle.join().unwrap();
        let (change, thread) = seen.lock().unwrap()[0].clone();
        assert_eq!(
            change,
            DeckChanged {
                deck: 0,
                generation: 1
            }
        );
        assert_eq!(thread.as_deref(), Some(CONTROL_THREAD));
    }

    #[test]
    fn a_stopped_recording_sends_one_notification_from_the_control_thread() {
        let dir = std::env::temp_dir().join(format!("om-ui-control-notify-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (engine, mut audio) = DjEngine::new(2);
        om_engine::AudioCallback::prepare(&mut audio, 48_000.0, 256);
        let engine = Arc::new(engine);
        let settings = om_engine::RecordSettings::new(dir.join("rec"));
        engine.recorder().start(&settings).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let notifier = Notifier::with_backend(Box::new(Capture(Arc::clone(&seen))));
        let drive = dir.join("drive.json.state");
        let mut control = control(&engine, Some(two_tracks()));
        control.notifier = notifier;
        control.drive_state = Some(drive.clone());
        let queue = Arc::clone(&control.library);
        let stop = Arc::clone(&control.stop);
        let handle = control.spawn(|_| {}, |_| {}, |_| {}, |_| {}).unwrap();
        assert!(wait_until(
            Duration::from_secs(5),
            Duration::from_millis(2),
            || drive.exists()
        ));
        assert!(engine.recorder().stop().is_ok());
        assert!(wait_until(
            Duration::from_secs(5),
            Duration::from_millis(2),
            || !seen.lock().unwrap().is_empty()
        ));
        wait_control_ticks(&queue, 4);
        stop.store(true, Ordering::Release);
        handle.join().unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].title, "Recording saved");
        assert!(seen[0].body.contains("rec"));
        drop(seen);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_finishing_stem_job_sends_one_ready_notification() {
        let release = Arc::new(AtomicBool::new(false));
        let release_for_job = Arc::clone(&release);
        let pool = WorkerPool::new(1, "control-loop-stems", move |ctx, ()| {
            while !release_for_job.load(Ordering::Acquire) && !ctx.is_cancelled() {
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        let setup: LibrarySetup = Box::new(move || {
            let mut options = om_ui::library::Options::for_path(om_ui::library::MEMORY_PATH);
            options.analysis_workers = 1;
            let mut services = om_ui::library::LibraryServices::create(options).ok()?;
            services
                .library()
                .tracks()
                .insert(&om_library::TrackRecord {
                    path: "/music/stems.wav".into(),
                    title: "Stems".into(),
                    content_hash: "ab".repeat(32),
                    ..Default::default()
                })
                .ok()?;
            let loader = om_ui::library::TrackLoader::new(&mut services, 2);
            Some(crate::decks::DeckLibrary {
                services,
                loader,
                stems: Some(Box::new(GatedStemHost { pool })),
            })
        });
        let engine = Arc::new(DjEngine::new(2).0);
        let mut control = control(&engine, Some(setup));
        let seen = Arc::new(Mutex::new(Vec::new()));
        control.notifier = Notifier::with_backend(Box::new(Capture(Arc::clone(&seen))));
        let queue = Arc::clone(&control.library);
        let stop = Arc::clone(&control.stop);
        let handle = control.spawn(|_| {}, |_| {}, |_| {}, |_| {}).unwrap();
        let prepared = queue
            .call(|panel| {
                let hub = panel.hub();
                let mut h = hub.borrow_mut();
                let LibraryHub {
                    services,
                    stems,
                    stem_host,
                    ..
                } = &mut *h;
                let host = stem_host.as_deref_mut().expect("stems host");
                let track = services.library().tracks().all().ok()?.into_iter().next()?;
                let job = StemJob {
                    track_id: track.id,
                    path: PathBuf::from(&track.path),
                    content_hash: track.content_hash.clone(),
                };
                stems.prepare(host, services.library(), &[job]).ok()
            })
            .unwrap();
        assert_eq!(prepared, Some(1));
        // One more tick lets the watcher see the queue non-empty before the job can finish.
        wait_control_ticks(&queue, 1);
        assert_eq!(queue.call(|panel| panel.stems_in_flight()).unwrap(), 1);
        release.store(true, Ordering::Release);
        assert!(wait_until(
            Duration::from_secs(5),
            Duration::from_millis(2),
            || !seen.lock().unwrap().is_empty()
        ));
        wait_control_ticks(&queue, 4);
        stop.store(true, Ordering::Release);
        handle.join().unwrap();
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].title, "Stems ready");
        assert_eq!(seen[0].body, "Stem separation finished.");
    }

    #[test]
    fn a_drive_run_rewrites_the_state_file_and_no_other_run_writes_one() {
        let engine = Arc::new(DjEngine::new(2).0);
        let dir = std::env::temp_dir().join(format!("om-ui-control-drive-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("drive.json.state");
        let mut control = control(&engine, None);
        control.drive_state = Some(path.clone());
        let stop = Arc::clone(&control.stop);
        let handle = control.spawn(|_| {}, |_| {}, |_| {}, |_| {}).unwrap();
        let written = || {
            std::fs::read(&path)
                .is_ok_and(|b| serde_json::from_slice::<serde_json::Value>(&b).is_ok())
        };
        assert!(wait_until(
            Duration::from_secs(5),
            Duration::from_millis(2),
            written
        ));
        stop.store(true, Ordering::Release);
        handle.join().unwrap();
        let state: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(state["decks"].as_array().map(Vec::len), Some(2));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_header_step_is_built_and_run_on_the_control_thread_beside_the_library() {
        let engine = Arc::new(DjEngine::new(2).0);
        let engine_for_setup = Arc::clone(&engine);
        let setup: LibrarySetup = Box::new(move || {
            let mut services = om_ui::library::LibraryServices::create(
                om_ui::library::Options::for_path(":memory:"),
            )
            .ok()?;
            let loader =
                om_ui::library::TrackLoader::new(&mut services, engine_for_setup.num_decks());
            Some(crate::decks::DeckLibrary {
                services,
                loader,
                stems: None,
            })
        });
        let mut control = control(&engine, Some(setup));
        let steps = Arc::new(Mutex::new(Vec::<(Option<String>, f64)>::new()));
        let sink = Arc::clone(&steps);
        control.tick = Some(Box::new(move |hub| {
            // The hub is the control thread's: the step can borrow it.
            assert!(hub.borrow().loader.loaded_track(0).is_none());
            Box::new(move |_, now| {
                let name = std::thread::current().name().map(str::to_owned);
                sink.lock().unwrap().push((name, now));
            })
        }));
        let stop = Arc::clone(&control.stop);
        let handle = control.spawn(|_| {}, |_| {}, |_| {}, |_| {}).unwrap();
        let stepped = || steps.lock().unwrap().len() >= 3;
        assert!(wait_until(
            Duration::from_secs(5),
            Duration::from_millis(5),
            stepped
        ));
        stop.store(true, Ordering::Release);
        handle.join().unwrap();
        let steps = steps.lock().unwrap();
        assert_eq!(steps[0].0.as_deref(), Some(CONTROL_THREAD));
        assert!(steps.windows(2).all(|w| w[1].1 >= w[0].1), "time moves on");
    }

    #[test]
    fn a_setup_that_finds_no_library_still_runs_the_loop() {
        let engine = Arc::new(DjEngine::new(2).0);
        let ran = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&ran);
        let setup: LibrarySetup = Box::new(move || {
            flag.store(true, Ordering::Release);
            None
        });
        let control = control(&engine, Some(setup));
        let stop = Arc::clone(&control.stop);
        let handle = control.spawn(|_| {}, |_| {}, |_| {}, |_| {}).unwrap();
        assert!(wait_until(
            Duration::from_secs(5),
            Duration::from_millis(2),
            || ran.load(Ordering::Acquire)
        ));
        stop.store(true, Ordering::Release);
        handle.join().unwrap();
    }

    /// A library in memory with two tracks, built on the control thread like the real one.
    fn two_tracks() -> LibrarySetup {
        Box::new(|| {
            let mut options = om_ui::library::Options::for_path(om_ui::library::MEMORY_PATH);
            options.analysis_workers = 1;
            let mut services = om_ui::library::LibraryServices::create(options).ok()?;
            for (title, bpm) in [("Low", 100.0), ("High", 128.0)] {
                let track = om_library::TrackRecord {
                    path: format!("/music/{title}.wav"),
                    title: title.to_owned(),
                    artist: "Gen".to_owned(),
                    bpm: Some(bpm),
                    camelot: "8A".to_owned(),
                    duration_sec: 200.0,
                    ..Default::default()
                };
                services.library().tracks().insert(&track).ok()?;
            }
            let loader = om_ui::library::TrackLoader::new(&mut services, 2);
            Some(crate::decks::DeckLibrary {
                services,
                loader,
                stems: None,
            })
        })
    }

    #[test]
    fn library_calls_run_on_the_control_thread_and_answer_with_the_browser_view() {
        let engine = Arc::new(DjEngine::new(2).0);
        let control = control(&engine, Some(two_tracks()));
        let (stop, queue) = (Arc::clone(&control.stop), Arc::clone(&control.library));
        let cache = queue.view_cache();
        let handle = control.spawn(|_| {}, |_| {}, |_| {}, |_| {}).unwrap();
        let c = Arc::clone(&cache);
        let first = queue
            .call(move |panel| {
                let name = std::thread::current().name().map(str::to_owned);
                (name, crate::library::view_cached(panel, &c, 0, 10))
            })
            .unwrap();
        assert_eq!(first.0.as_deref(), Some(CONTROL_THREAD));
        let view = first.1;
        assert_eq!(view.row_count, 2);
        assert_eq!(view.rows.len(), 2);
        assert!(view.sidebar.iter().any(|l| l.kind == "all" && l.selected));
        assert!(
            view.columns.iter().all(|c| c.title != "Stems"),
            "no stems host"
        );
        assert_eq!(view.rows[0].cells.len(), view.columns.len());
        // A search narrows the list, and the answer already shows it.
        let c = Arc::clone(&cache);
        let found = queue
            .call(move |panel| {
                panel.set_query("High");
                panel.commit_query();
                crate::library::view_cached(panel, &c, 0, 10)
            })
            .unwrap();
        assert_eq!(found.row_count, 1);
        let title_at = found
            .columns
            .iter()
            .position(|c| c.title == "Title")
            .expect("title column");
        assert_eq!(found.rows[0].cells[title_at], "High");
        // Selecting a row shows its analysis, and a window past the end is empty, not an error.
        let c = Arc::clone(&cache);
        let picked = queue
            .call(move |panel| {
                panel.select_row(0);
                crate::library::view_cached(panel, &c, 50, 10)
            })
            .unwrap();
        assert!(picked.rows.is_empty());
        assert_eq!(picked.analysis.track.map(|t| t.analysed), Some(true));
        assert_eq!(
            picked.detail.as_ref().map(|d| d.title.as_str()),
            Some("High")
        );

        // History lists what was recorded, with the track row joined in.
        let c = Arc::clone(&cache);
        let history = queue
            .call(move |panel| {
                let line = panel
                    .sidebar_lines()
                    .into_iter()
                    .find(|l| l.node.kind == om_ui::sidebar::SidebarKind::History)
                    .expect("history node");
                panel.select_sidebar(&line.node);
                {
                    let hub = panel.hub().borrow();
                    hub.services
                        .library()
                        .tracks()
                        .record_play(1, Some(1), 1_234)
                        .unwrap();
                }
                crate::library::view_cached(panel, &c, 0, 10)
            })
            .unwrap();
        let history = history.history.expect("history view payload");
        assert_eq!(history.entries.len(), 1);
        assert_eq!(history.total, 1);
        assert_eq!(history.offset, 0);
        assert_eq!(history.limit, om_ui::library::hub::HISTORY_PAGE_SIZE);
        assert!(history.error.is_none());
        assert_eq!(history.entries[0].title, "Low");
        assert_eq!(history.entries[0].played_ms, 1_234);
        assert_eq!(history.entries[0].deck, Some(1));
        // An unchanged view reuses the cached history DTO (same Arc allocation).
        let c = Arc::clone(&cache);
        let cached = queue
            .call(move |panel| crate::library::view_cached(panel, &c, 0, 10))
            .unwrap();
        let cached_history = cached.history.expect("cached history payload");
        assert!(Arc::ptr_eq(&history.0, &cached_history.0));

        // A history read failure is a DTO error and an error status, never an empty history.
        let c = Arc::clone(&cache);
        let broken = queue
            .call(move |panel| {
                panel
                    .hub()
                    .borrow()
                    .services
                    .library()
                    .database()
                    .connection()
                    .execute_batch("ALTER TABLE play_history RENAME TO play_history_gone;")
                    .unwrap();
                crate::library::view_cached(panel, &c, 0, 10)
            })
            .unwrap();
        let broken_history = broken.history.expect("history payload still present");
        assert!(broken_history.error.is_some());
        assert!(broken.status_is_error);
        assert!(broken.status.contains("Couldn't read play history"));
        assert!(broken_history.entries.is_empty());
        stop.store(true, Ordering::Release);
        handle.join().unwrap();
        // With the control thread gone, a call fails at once instead of waiting.
        assert!(queue.call(|_| ()).is_err());
    }

    #[test]
    fn history_view_pages_reset_on_reentry_and_reuse_the_cached_page() {
        let engine = Arc::new(DjEngine::new(2).0);
        let control = control(&engine, Some(two_tracks()));
        let (stop, queue) = (Arc::clone(&control.stop), Arc::clone(&control.library));
        let cache = queue.view_cache();
        let handle = control.spawn(|_| {}, |_| {}, |_| {}, |_| {}).unwrap();
        let page = om_ui::library::hub::HISTORY_PAGE_SIZE;
        let c = Arc::clone(&cache);
        let first = queue
            .call(move |panel| {
                let history = panel
                    .sidebar_lines()
                    .into_iter()
                    .find(|l| l.node.kind == om_ui::sidebar::SidebarKind::History)
                    .expect("history node");
                panel.select_sidebar(&history.node);
                {
                    let hub = panel.hub().borrow();
                    let tracks = hub.services.library().tracks();
                    for play in 0..(page + 5) {
                        tracks.record_play(1, Some(0), (play + 1) as i64).unwrap();
                    }
                }
                crate::library::view_cached(panel, &c, 0, 10)
            })
            .unwrap();
        let first_history = first.history.expect("history payload");
        assert_eq!(first_history.total, page + 5);
        assert_eq!(first_history.offset, 0);
        assert_eq!(first_history.entries.len(), page);
        assert_eq!(first_history.entries[0].played_ms, (page + 5) as i64);

        let c = Arc::clone(&cache);
        let older = queue
            .call(move |panel| {
                panel.load_more_history();
                crate::library::view_cached(panel, &c, 0, 10)
            })
            .unwrap();
        let older_history = older.history.expect("history payload");
        assert_eq!(older_history.offset, page);
        assert_eq!(older_history.entries.len(), 5);
        assert_eq!(older_history.entries[4].played_ms, 1);
        assert!(!Arc::ptr_eq(&first_history.0, &older_history.0));

        // Leaving History resets its page; returning reopens page 0.
        let c = Arc::clone(&cache);
        let left = queue
            .call(move |panel| {
                let all = panel
                    .sidebar_lines()
                    .into_iter()
                    .find(|l| l.node.kind == om_ui::sidebar::SidebarKind::AllTracks)
                    .expect("all tracks node");
                panel.select_sidebar(&all.node);
                crate::library::view_cached(panel, &c, 0, 10)
            })
            .unwrap();
        assert!(left.history.is_none());

        let c = Arc::clone(&cache);
        let back = queue
            .call(move |panel| {
                let history = panel
                    .sidebar_lines()
                    .into_iter()
                    .find(|l| l.node.kind == om_ui::sidebar::SidebarKind::History)
                    .expect("history node");
                panel.select_sidebar(&history.node);
                crate::library::view_cached(panel, &c, 0, 10)
            })
            .unwrap();
        let back_history = back.history.expect("history payload");
        assert_eq!(back_history.offset, 0);
        assert_eq!(back_history.entries.len(), page);
        assert_eq!(back_history.entries[0].played_ms, (page + 5) as i64);

        // The cached view is reused again while the page is unchanged.
        let c = Arc::clone(&cache);
        let again = queue
            .call(move |panel| crate::library::view_cached(panel, &c, 0, 10))
            .unwrap();
        let again_history = again.history.expect("history payload");
        assert!(Arc::ptr_eq(&back_history.0, &again_history.0));

        stop.store(true, Ordering::Release);
        handle.join().unwrap();
    }

    #[test]
    fn without_a_library_a_call_says_so() {
        let engine = Arc::new(DjEngine::new(2).0);
        let control = control(&engine, None);
        let (stop, queue) = (Arc::clone(&control.stop), Arc::clone(&control.library));
        let handle = control.spawn(|_| {}, |_| {}, |_| {}, |_| {}).unwrap();
        assert_eq!(queue.call(|_| ()), Err("no library is open".to_owned()));
        stop.store(true, Ordering::Release);
        handle.join().unwrap();
    }

    #[test]
    fn a_track_loaded_from_the_browser_reaches_the_decks_and_the_row_shows_its_deck() {
        let dir = std::env::temp_dir().join(format!("om-ui-library-load-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("tone.wav");
        let samples = om_testing::signals::stereo_sine(220.0, 0.3, 44_100.0, 44_100);
        om_testing::wav::write_float_wav(&wav, 2, 44_100, &samples);
        let path = wav.to_string_lossy().into_owned();
        let setup: LibrarySetup = Box::new(move || {
            let mut options = om_ui::library::Options::for_path(om_ui::library::MEMORY_PATH);
            options.analysis_workers = 1;
            let mut services = om_ui::library::LibraryServices::create(options).ok()?;
            let track = om_library::TrackRecord {
                path,
                title: "Tone".to_owned(),
                ..Default::default()
            };
            let track_id = services.library().tracks().insert(&track).ok()?;
            services
                .library()
                .cues()
                .set_cue(&om_library::CuePoint {
                    track_id,
                    slot: 2,
                    position_frames: 1_000,
                    colour_argb: 0xFF28_E214,
                    label: "Drop".into(),
                })
                .ok()?;
            let loader = om_ui::library::TrackLoader::new(&mut services, 2);
            Some(crate::decks::DeckLibrary {
                services,
                loader,
                stems: None,
            })
        });
        let engine = Arc::new(DjEngine::new(2).0);
        engine.sync().set_leader(Some(1));
        let (session, worker) = MediaSession::split();
        let mut control = control(&engine, Some(setup));
        control.media = Some(session);
        let (stop, queue, decks) = (
            Arc::clone(&control.stop),
            Arc::clone(&control.library),
            Arc::clone(&control.decks),
        );
        let handle = control.spawn(|_| {}, |_| {}, |_| {}, |_| {}).unwrap();
        let id = queue
            .call(|panel| panel.row(0).map(|row| row.track_id))
            .unwrap()
            .unwrap();
        let loaded = queue.call(move |panel| panel.load_track_id(1, id).is_ok());
        assert_eq!(loaded, Ok(true));
        let shown = || decks.read(1).is_some_and(|d| d.track.title == "Tone");
        assert!(wait_until(
            Duration::from_secs(5),
            Duration::from_millis(2),
            shown
        ));
        let mut states = Vec::new();
        let heard = || {
            states.extend(worker.requests.try_iter());
            states
                .iter()
                .any(|state| state.title == "Tone" && !state.playing)
        };
        assert!(wait_until(
            Duration::from_secs(5),
            Duration::from_millis(2),
            heard
        ));
        worker.commands.send(MediaCommand::PlayPause).unwrap();
        let playing = || {
            states.extend(worker.requests.try_iter());
            states
                .iter()
                .any(|state| state.title == "Tone" && state.playing)
        };
        assert!(wait_until(
            Duration::from_secs(5),
            Duration::from_millis(2),
            playing
        ));
        let cache = queue.view_cache();
        let c = Arc::clone(&cache);
        let view = queue
            .call(move |panel| crate::library::view_cached(panel, &c, 0, 5))
            .unwrap();
        assert_eq!(view.rows[0].on_deck, Some(1));
        let loaded = decks.read(1).unwrap();
        let generation = loaded.generation;
        assert_eq!(
            loaded.hotcue_meta[2],
            crate::decks::HotcueMeta {
                colour_argb: 0xFF28_E214,
                label: "Drop".into(),
            },
            "the loaded track's saved cue reaches the deck DTO source"
        );
        queue
            .call(move |panel| {
                let hub = panel.hub();
                let h = hub.borrow();
                h.services
                    .library()
                    .cues()
                    .set_cue(&om_library::CuePoint {
                        track_id: id,
                        slot: 2,
                        position_frames: 1_000,
                        colour_argb: 0xFF00_00FF,
                        label: "Break".into(),
                    })
                    .map_err(|error| error.to_string())
            })
            .unwrap()
            .unwrap();
        let updated = || {
            decks.read(1).is_some_and(|deck| {
                deck.hotcue_meta[2].label == "Break"
                    && deck.hotcue_meta[2].colour_argb == 0xFF00_00FF
            })
        };
        assert!(wait_until(
            Duration::from_secs(5),
            Duration::from_millis(2),
            updated
        ));
        assert!(
            decks.read(1).unwrap().generation > generation,
            "a cue label and colour edit bumps the generation"
        );
        stop.store(true, Ordering::Release);
        handle.join().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
