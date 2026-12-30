//! Vocal-activity through the library services: validated stem cache entries take precedence over
//! the full mix, broken or malformed entries fall back cleanly without requeue loops, a newer
//! separator replaces a cached stem result, and missing results are queued and refreshed on load.

mod library_common;

use std::f64::consts::TAU;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use library_common::*;
use om_analysis::{
    hash_file_content, ResultCache, SqliteResultCache, VocalActivityAnalyzer, VocalActivityResult,
    VocalActivitySource,
};
use om_core::jobs::{JobHandle, WorkerPool};
use om_engine::DjEngine;
use om_library::{CuePoint, Library, PrepStatus, TrackRecord, TrackStemsRecord, MAIN_CUE_SLOT};
use om_stems::{StemKey, StemMeta};
use om_testing::wait::{wait_until, DEFAULT_POLL};
use om_testing::wav::write_pcm16_wav;
use om_ui::library::hub::{LibraryHub, LibraryPanel};
use om_ui::library::{LibraryServices, Options, SuggestionError, TrackLoader};
use om_ui::settings::SettingsResult;
use om_ui::stems::{ModelState, StemHost, StemJob};
use std::rc::Rc;

const RATE: u32 = 44_100;

fn tone_at(rate: u32, seconds: f64, spans: &[(f64, f64)]) -> Vec<f32> {
    let frames = (seconds * f64::from(rate)) as usize;
    let mut samples = vec![0.0f32; frames];
    for &(from, to) in spans {
        let start = (from * f64::from(rate)) as usize;
        let end = ((to * f64::from(rate)) as usize).min(frames);
        for (i, sample) in samples.iter_mut().enumerate().take(end).skip(start) {
            let t = i as f64 / f64::from(rate);
            let wave = (TAU * 440.0 * t).sin() + 0.5 * (TAU * 880.0 * t).sin();
            *sample = (0.35 * wave) as f32;
        }
    }
    samples
}

fn tone(seconds: f64, spans: &[(f64, f64)]) -> Vec<f32> {
    tone_at(RATE, seconds, spans)
}

fn write_wav_at(path: &Path, rate: u32, samples: &[f32]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let pcm: Vec<i16> = samples
        .iter()
        .flat_map(|&sample| {
            let value = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
            [value, value]
        })
        .collect();
    write_pcm16_wav(path, 2, rate, &pcm);
}

/// Writes a complete, valid stem cache entry at `root/stems/<dir>`.
fn write_stem_entry(
    root: &Path,
    hash: &str,
    sep_id: &str,
    version: i32,
    created_ms: i64,
    rate: u32,
    vocals: &[f32],
) -> String {
    let key = StemKey::new(hash, sep_id, version);
    let dir_name = key.dir_name();
    let dir = root.join("stems").join(&dir_name);
    std::fs::create_dir_all(&dir).unwrap();
    let silence = vec![0.0f32; vocals.len()];
    for name in ["drums", "bass", "other"] {
        write_wav_at(&dir.join(format!("{name}.wav")), rate, &silence);
    }
    write_wav_at(&dir.join("vocals.wav"), rate, vocals);
    let meta = StemMeta {
        key,
        source_rate: f64::from(rate),
        frames: vocals.len() as u64,
        bytes: 0,
        created_ms,
    };
    std::fs::write(dir.join("meta.json"), meta.to_json()).unwrap();
    dir_name
}

struct StemSpec<'a> {
    sep_id: &'a str,
    version: i32,
    created_ms: i64,
    rate: u32,
    samples: &'a [f32],
}

struct Rig {
    dir: tempfile::TempDir,
    services: LibraryServices,
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut options = Options::for_path(dir.path().join("library.db").to_string_lossy());
        options.scan_on_start = false;
        options.watch_folders = false;
        options.analyzers = Some(registry_with(Some(Arc::new(
            VocalActivityAnalyzer::default(),
        ))));
        options.on_error = Some(Box::new(|m| panic!("unexpected library error: {m}")));
        let services = make_services(options);
        Self { dir, services }
    }

    fn cache_path(&self) -> PathBuf {
        self.dir.path().join("library.db.analysis")
    }

    fn add_track_at_rate(&self, name: &str, rate: u32, samples: &[f32]) -> (i64, String) {
        let path = self.dir.path().join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        write_wav_at(&path, rate, samples);
        let hash = hash_file_content(&path).unwrap();
        let id = self
            .services
            .library()
            .tracks()
            .insert(&TrackRecord {
                path: path.to_string_lossy().into_owned(),
                content_hash: hash.clone(),
                title: name.to_owned(),
                ..TrackRecord::default()
            })
            .unwrap();
        (id, hash)
    }

    fn add_track(&self, name: &str, samples: &[f32]) -> (i64, String) {
        self.add_track_at_rate(name, RATE, samples)
    }

    fn set_stem_row(
        &self,
        library: &Library,
        track_id: i64,
        dir: String,
        sep: &str,
        version: i32,
        created_ms: i64,
    ) {
        library
            .track_stems()
            .set(&TrackStemsRecord {
                track_id,
                sep_id: sep.into(),
                version,
                dir,
                bytes: 0,
                created_ms,
            })
            .unwrap();
    }

    fn attach_stem_at(
        &self,
        library: &Library,
        track_id: i64,
        hash: &str,
        spec: StemSpec<'_>,
    ) -> String {
        let StemSpec {
            sep_id,
            version,
            created_ms,
            rate,
            samples,
        } = spec;
        let dir = write_stem_entry(
            self.dir.path(),
            hash,
            sep_id,
            version,
            created_ms,
            rate,
            samples,
        );
        self.set_stem_row(library, track_id, dir.clone(), sep_id, version, created_ms);
        dir
    }

    fn attach_stem(&self, library: &Library, track_id: i64, hash: &str, samples: &[f32]) -> String {
        self.attach_stem_at(
            library,
            track_id,
            hash,
            StemSpec {
                sep_id: "mock",
                version: 1,
                created_ms: 1,
                rate: RATE,
                samples,
            },
        )
    }

    fn analyse(&mut self, track_id: i64) {
        self.services
            .prep_queue_mut()
            .enqueue(track_id, true)
            .unwrap();
        assert!(
            self.services
                .prep_queue_mut()
                .pump_until_idle(Duration::from_secs(20)),
            "analysis timed out"
        );
        self.services.pump();
    }

    fn track(&self, id: i64) -> TrackRecord {
        self.services
            .library()
            .tracks()
            .find_by_id(id)
            .unwrap()
            .unwrap()
    }

    fn queue_status(&self, id: i64) -> Option<PrepStatus> {
        self.services
            .prep_queue()
            .list()
            .unwrap()
            .into_iter()
            .find(|entry| entry.track_id == id)
            .map(|entry| entry.status)
    }

    /// Puts only the legacy cache entries (bpm, waveform, structure) in place, as a pre-feature
    /// analysis would have left them.
    fn seed_legacy_cache(&self, track: &TrackRecord) {
        let cache = SqliteResultCache::open(&self.cache_path().to_string_lossy()).unwrap();
        let hash = track.content_hash.clone();
        assert!(cache.store(&hash, "bpm", 1, &bpm_json(128.0)));
        assert!(cache.store(&hash, "waveform", 1, &waveform_json()));
        assert!(cache.store(&hash, "structure", 1, "{}"));
    }
}

#[test]
fn a_cached_vocal_stem_takes_precedence_over_the_full_mix() {
    let mut rig = Rig::new();
    let (id, hash) = rig.add_track("mix.wav", &tone(2.0, &[(0.3, 1.7)]));
    // The stem says vocals are only in 0.8..1.2, unlike the full mix's wider tone.
    let dir = rig.attach_stem(rig.services.library(), id, &hash, &tone(2.0, &[(0.8, 1.2)]));
    rig.analyse(id);
    let track = rig.track(id);
    let result = rig.services.vocal_activity_for(&track).expect("cached");
    assert_eq!(result.source, VocalActivitySource::SeparatedVocals);
    assert_eq!(result.stem_id.as_deref(), Some(dir.as_str()));
    assert_eq!(result.regions.len(), 1, "{:?}", result.regions);
    let region = result.regions[0];
    assert!((region.start_seconds - 0.8).abs() < 0.15, "{region:?}");
    assert!((region.end_seconds - 1.2).abs() < 0.15, "{region:?}");
    assert!(rig.services.analysis_for(&track).vocal_activity.is_some());
    assert!(!rig.services.vocal_activity_outdated(&track));

    // The JSON cache payload is readable through the generic API too.
    let json = rig
        .services
        .cached_analysis(&track, "vocal-activity")
        .expect("payload");
    assert_eq!(
        VocalActivityResult::from_json(&json).map(|r| r.source),
        Some(VocalActivitySource::SeparatedVocals)
    );
}

#[test]
fn a_new_stem_upgrades_a_cached_full_mix_fallback() {
    let mut rig = Rig::new();
    let (id, hash) = rig.add_track("fallback.wav", &tone(2.0, &[(0.4, 1.6)]));
    rig.analyse(id);
    let track = rig.track(id);
    let fallback = rig.services.vocal_activity_for(&track).expect("cached");
    assert_eq!(fallback.source, VocalActivitySource::FullMix);
    assert_eq!(fallback.stem_id, None);
    assert!(!fallback.regions.is_empty(), "{:?}", fallback.regions);
    assert!(!rig.services.vocal_activity_outdated(&track), "no stem yet");

    let dir = rig.attach_stem(rig.services.library(), id, &hash, &tone(2.0, &[(0.8, 1.2)]));
    assert!(
        rig.services.vocal_activity_outdated(&track),
        "the stem can improve the fallback"
    );
    rig.analyse(id);
    let track = rig.track(id);
    let upgraded = rig.services.vocal_activity_for(&track).expect("cached");
    assert_eq!(upgraded.source, VocalActivitySource::SeparatedVocals);
    assert_eq!(upgraded.stem_id.as_deref(), Some(dir.as_str()));
    assert_eq!(upgraded.regions.len(), 1, "{:?}", upgraded.regions);
    assert!((upgraded.regions[0].start_seconds - 0.8).abs() < 0.15);
    assert!(!rig.services.vocal_activity_outdated(&track));
}

#[test]
fn an_unreadable_stem_falls_back_and_stays_converged() {
    let mut rig = Rig::new();
    let (id, hash) = rig.add_track("broken.wav", &tone(1.5, &[(0.5, 1.0)]));
    let dir = rig.attach_stem(rig.services.library(), id, &hash, &tone(1.5, &[(0.5, 1.0)]));
    // The entry's metadata and all four WAV names exist, but vocals.wav is unreadable.
    std::fs::write(
        rig.dir.path().join("stems").join(&dir).join("vocals.wav"),
        b"not a wav",
    )
    .unwrap();
    rig.analyse(id);
    let track = rig.track(id);
    let result = rig.services.vocal_activity_for(&track).expect("cached");
    assert_eq!(result.source, VocalActivitySource::FullMix);
    assert_eq!(result.stem_id, None);
    assert!(
        !rig.services.vocal_activity_outdated(&track),
        "a corrupt stem must not keep the track outdated"
    );

    // Loading the deck must not put it back on the queue.
    let (engine, _audio) = DjEngine::new(2);
    let mut loader = TrackLoader::new(&mut rig.services, 2);
    assert_eq!(rig.queue_status(id), Some(PrepStatus::Done));
    loader
        .load(&engine, &mut rig.services, 0, id, false)
        .expect("loads");
    assert_eq!(rig.queue_status(id), Some(PrepStatus::Done));
    assert_eq!(
        loader.vocal_activity(0).map(|r| r.source),
        Some(VocalActivitySource::FullMix)
    );
}

#[test]
fn a_newer_separator_replaces_a_cached_stem_result() {
    let mut rig = Rig::new();
    let (id, hash) = rig.add_track("replaced.wav", &tone(2.0, &[(0.2, 1.8)]));
    let old_dir = rig.attach_stem(rig.services.library(), id, &hash, &tone(2.0, &[(0.8, 1.2)]));
    rig.analyse(id);
    let track = rig.track(id);
    let old = rig.services.vocal_activity_for(&track).expect("old");
    assert_eq!(old.source, VocalActivitySource::SeparatedVocals);
    assert_eq!(old.stem_id.as_deref(), Some(old_dir.as_str()));
    assert!((old.regions[0].start_seconds - 0.8).abs() < 0.15);
    assert!(!rig.services.vocal_activity_outdated(&track));

    let new_dir = rig.attach_stem_at(
        rig.services.library(),
        id,
        &hash,
        StemSpec {
            sep_id: "mock2",
            version: 2,
            created_ms: 10,
            rate: RATE,
            samples: &tone(2.0, &[(0.2, 1.8)]),
        },
    );
    assert_ne!(new_dir, old_dir);
    assert!(rig.services.vocal_activity_outdated(&track));
    rig.analyse(id);
    let track = rig.track(id);
    let new = rig.services.vocal_activity_for(&track).expect("new");
    assert_eq!(new.source, VocalActivitySource::SeparatedVocals);
    assert_eq!(new.stem_id.as_deref(), Some(new_dir.as_str()));
    assert_eq!(new.regions.len(), 1, "{:?}", new.regions);
    assert!((new.regions[0].start_seconds - 0.2).abs() < 0.15);
    assert!(!rig.services.vocal_activity_outdated(&track));
}

#[test]
fn broken_newer_and_malformed_stem_rows_are_ignored_in_favour_of_the_older_valid_one() {
    let mut rig = Rig::new();
    let (id, hash) = rig.add_track("rows.wav", &tone(2.0, &[(0.3, 1.7)]));
    let valid_dir = rig.attach_stem_at(
        rig.services.library(),
        id,
        &hash,
        StemSpec {
            sep_id: "mock",
            version: 1,
            created_ms: 5,
            rate: RATE,
            samples: &tone(2.0, &[(0.8, 1.2)]),
        },
    );
    // Newest row points at a directory that has no committed entry.
    let broken = StemKey::new(&hash, "mock", 2).dir_name();
    rig.set_stem_row(rig.services.library(), id, broken, "mock", 2, 20);
    // Malformed separator id, version and row directory are all ignored.
    let bad_sep = StemKey::new(&hash, "../escape", 1).dir_name();
    rig.set_stem_row(rig.services.library(), id, bad_sep, "../escape", 1, 30);
    let bad_version = StemKey::new(&hash, "mock", -1).dir_name();
    rig.set_stem_row(rig.services.library(), id, bad_version, "mock", -1, 31);
    let wrong_hash = format!("{}-mock-v3", "0".repeat(64));
    rig.set_stem_row(rig.services.library(), id, wrong_hash, "mock", 3, 32);

    rig.analyse(id);
    let track = rig.track(id);
    let result = rig.services.vocal_activity_for(&track).expect("cached");
    assert_eq!(result.source, VocalActivitySource::SeparatedVocals);
    assert_eq!(result.stem_id.as_deref(), Some(valid_dir.as_str()));
    assert_eq!(result.regions.len(), 1, "{:?}", result.regions);
    assert!((result.regions[0].start_seconds - 0.8).abs() < 0.15);
    assert!(!rig.services.vocal_activity_outdated(&track));
}

#[test]
fn a_48k_cached_stem_works_end_to_end() {
    let mut rig = Rig::new();
    let (id, hash) = rig.add_track_at_rate("48k.wav", 48_000, &tone_at(48_000, 2.0, &[(0.3, 1.7)]));
    let dir = rig.attach_stem_at(
        rig.services.library(),
        id,
        &hash,
        StemSpec {
            sep_id: "mock",
            version: 1,
            created_ms: 1,
            rate: 48_000,
            samples: &tone_at(48_000, 2.0, &[(0.8, 1.2)]),
        },
    );
    rig.analyse(id);
    let track = rig.track(id);
    let result = rig.services.vocal_activity_for(&track).expect("cached");
    assert_eq!(result.source, VocalActivitySource::SeparatedVocals);
    assert_eq!(result.stem_id.as_deref(), Some(dir.as_str()));
    assert_eq!(result.regions.len(), 1, "{:?}", result.regions);
    assert!((result.regions[0].start_seconds - 0.8).abs() < 0.15);
    assert!(!rig.services.vocal_activity_outdated(&track));
}

#[test]
fn a_track_without_vocal_activity_is_analysed_on_load_and_does_not_loop() {
    let mut rig = Rig::new();
    let (id, _hash) = rig.add_track("legacy.wav", &tone(2.0, &[(0.4, 1.6)]));
    let track = rig.track(id);
    rig.seed_legacy_cache(&track);
    let found = rig.services.analysis_for(&track);
    assert!(found.analysed, "legacy bpm and waveform are cached");
    assert!(found.vocal_activity.is_none());
    assert!(
        rig.services.vocal_activity_outdated(&track),
        "a legacy track needs its full-mix baseline"
    );

    let (engine, _audio) = DjEngine::new(2);
    let mut loader = TrackLoader::new(&mut rig.services, 2);
    loader
        .load(&engine, &mut rig.services, 0, id, false)
        .expect("loads");
    assert!(
        om_testing::wait::wait_until(
            Duration::from_secs(10),
            om_testing::wait::DEFAULT_POLL,
            || {
                rig.services.pump();
                loader.pump(&engine, &rig.services);
                loader.vocal_activity(0).is_some()
            }
        ),
        "the load queues the missing vocal-activity analysis and refreshes the deck"
    );
    let result = loader.vocal_activity(0).expect("baseline");
    assert_eq!(result.source, VocalActivitySource::FullMix);
    assert_eq!(rig.queue_status(id), Some(PrepStatus::Done));
    assert!(!rig.services.vocal_activity_outdated(&rig.track(id)));
    loader
        .load(&engine, &mut rig.services, 0, id, false)
        .expect("reloads");
    assert_eq!(
        rig.queue_status(id),
        Some(PrepStatus::Done),
        "the base fallback is not queued again"
    );
}

#[test]
fn the_track_loader_requeues_and_refreshes_when_a_stem_arrives() {
    let mut rig = Rig::new();
    let (id, hash) = rig.add_track("refresh.wav", &tone(2.0, &[(0.4, 1.6)]));
    rig.analyse(id);
    let track = rig.track(id);
    assert_eq!(
        rig.services.vocal_activity_for(&track).map(|r| r.source),
        Some(VocalActivitySource::FullMix)
    );
    let dir = rig.attach_stem(rig.services.library(), id, &hash, &tone(2.0, &[(0.8, 1.2)]));
    assert!(rig.services.vocal_activity_outdated(&rig.track(id)));

    let (engine, _audio) = DjEngine::new(2);
    let mut loader = TrackLoader::new(&mut rig.services, 2);
    loader
        .load(&engine, &mut rig.services, 0, id, false)
        .expect("loads");
    assert!(
        om_testing::wait::wait_until(
            Duration::from_secs(10),
            om_testing::wait::DEFAULT_POLL,
            || {
                rig.services.pump();
                loader.pump(&engine, &rig.services);
                loader
                    .vocal_activity(0)
                    .is_some_and(|r| r.source == VocalActivitySource::SeparatedVocals)
            }
        ),
        "the loader requeues and refreshes the stale fallback"
    );
    let result = loader.vocal_activity(0).expect("refresh");
    assert_eq!(result.stem_id.as_deref(), Some(dir.as_str()));
    assert_eq!(result.regions.len(), 1, "{:?}", result.regions);
    assert!((result.regions[0].start_seconds - 0.8).abs() < 0.15);
    assert!(!rig.services.vocal_activity_outdated(&rig.track(id)));
}

/// A stem host whose jobs finish at once (nothing to separate: the test has pre-written the stem).
struct DoneStemHost {
    pool: WorkerPool<()>,
}

impl StemHost for DoneStemHost {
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
        ("mock".into(), 1)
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
    fn submit(&mut self, _job: StemJob) -> SettingsResult<JobHandle> {
        Ok(self.pool.submit(()))
    }
}

#[test]
fn a_finished_stem_job_refreshes_stale_vocal_activity_without_a_load() {
    let mut rig = Rig::new();
    let (id, hash) = rig.add_track("stem-finish.wav", &tone(2.0, &[(0.4, 1.6)]));
    rig.analyse(id);
    assert_eq!(
        rig.services
            .vocal_activity_for(&rig.track(id))
            .map(|r| r.source),
        Some(VocalActivitySource::FullMix)
    );
    // The stem job's completion leaves this cache entry on disk; the job itself is made done.
    let stem_dir = write_stem_entry(
        rig.dir.path(),
        &hash,
        "mock",
        1,
        1,
        RATE,
        &tone(2.0, &[(0.8, 1.2)]),
    );
    let Rig {
        dir: _scratch,
        services,
    } = rig;
    let engine = Arc::new(DjEngine::new(2).0);
    let hub = LibraryHub::shared(services, 2);
    hub.borrow_mut().stem_host = Some(Box::new(DoneStemHost {
        pool: WorkerPool::new(1, "done-stems", |_, _| {}),
    }));
    {
        let mut h = hub.borrow_mut();
        let LibraryHub {
            stems,
            stem_host,
            services,
            ..
        } = &mut *h;
        let track = services.library().tracks().find_by_id(id).unwrap().unwrap();
        let job = StemJob {
            track_id: id,
            path: PathBuf::from(&track.path),
            content_hash: hash,
        };
        assert_eq!(
            stems
                .prepare(
                    stem_host.as_deref_mut().unwrap(),
                    services.library(),
                    &[job]
                )
                .unwrap(),
            1
        );
    }
    // The finished job's cache row is now readable, so the staleness check sees the vocal stem.
    hub.borrow()
        .services
        .library()
        .track_stems()
        .set(&TrackStemsRecord {
            track_id: id,
            sep_id: "mock".into(),
            version: 1,
            dir: stem_dir.clone(),
            bytes: 0,
            created_ms: 1,
        })
        .unwrap();
    assert!(wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
        hub.borrow().stems.in_flight() == 0
    }));
    let mut panel = LibraryPanel::new(Rc::clone(&hub), Arc::clone(&engine));
    let upgraded = wait_until(Duration::from_secs(10), DEFAULT_POLL, || {
        panel.tick();
        let h = hub.borrow();
        let Ok(Some(track)) = h.services.library().tracks().find_by_id(id) else {
            return false;
        };
        let done = h
            .services
            .prep_queue()
            .list()
            .ok()
            .and_then(|entries| entries.into_iter().find(|e| e.track_id == id))
            .is_some_and(|e| e.status == PrepStatus::Done);
        done && h
            .services
            .vocal_activity_for(&track)
            .is_some_and(|r| r.source == VocalActivitySource::SeparatedVocals)
    });
    assert!(
        upgraded,
        "the finished stem job queued the stale vocal-activity refresh"
    );
    let h = hub.borrow();
    let track = h
        .services
        .library()
        .tracks()
        .find_by_id(id)
        .unwrap()
        .unwrap();
    let result = h.services.vocal_activity_for(&track).unwrap();
    assert_eq!(result.stem_id.as_deref(), Some(stem_dir.as_str()));
    assert!(!h.services.vocal_activity_outdated(&track));
    assert_eq!(
        h.services
            .prep_queue()
            .list()
            .unwrap()
            .into_iter()
            .find(|e| e.track_id == id)
            .map(|e| e.status),
        Some(PrepStatus::Done)
    );
    // Converged: further ticks do not queue the track again.
    drop(h);
    for _ in 0..5 {
        panel.tick();
        std::thread::sleep(Duration::from_millis(10));
    }
    let h = hub.borrow();
    assert!(h.services.prep_queue().running_job(id).is_none());
    assert_eq!(
        h.services
            .prep_queue()
            .list()
            .unwrap()
            .into_iter()
            .find(|e| e.track_id == id)
            .map(|e| e.status),
        Some(PrepStatus::Done)
    );
}

/// A deck holding a track whose stem sings at about 3 s and 12 s, with `before` run on the
/// library ahead of the load.
fn deck_with_two_entries(
    rig: &mut Rig,
    before: impl FnOnce(&Library, i64),
) -> (Arc<DjEngine>, TrackLoader, i64) {
    let sung = tone(16.0, &[(3.0, 6.0), (12.0, 15.0)]);
    let (id, hash) = rig.add_track("cues.wav", &sung);
    rig.attach_stem(rig.services.library(), id, &hash, &sung);
    rig.analyse(id);
    before(rig.services.library(), id);
    let (engine, _audio) = DjEngine::new(2);
    let mut loader = TrackLoader::new(&mut rig.services, 2);
    loader
        .load(&engine, &mut rig.services, 0, id, false)
        .expect("loads");
    (Arc::new(engine), loader, id)
}

fn seconds(frames: &[i64]) -> Vec<i64> {
    frames
        .iter()
        .map(|&f| (f as f64 / f64::from(RATE)).round() as i64)
        .collect()
}

#[test]
fn accepting_a_suggestion_takes_the_first_empty_pad_and_leaves_the_rest_alone() {
    let mut rig = Rig::new();
    let mine = CuePoint {
        track_id: 0,
        slot: 0,
        position_frames: 7 * i64::from(RATE),
        colour_argb: 0xFF11_2233,
        label: "mine".into(),
    };
    let (engine, mut loader, id) = deck_with_two_entries(&mut rig, |library, id| {
        let mut cue = mine.clone();
        cue.track_id = id;
        library.cues().set_cue(&cue).unwrap();
        library.cues().set_main_cue(id, 0).unwrap();
    });
    let library = rig.services.library();
    let found = loader.cue_suggestions(&engine, library, 0);
    assert_eq!(seconds(&found), vec![3, 12]);

    let slot = loader
        .accept_cue_suggestion(&engine, library, 0, id, found[1])
        .expect("accepted");
    assert_eq!(slot, 1);
    assert_eq!(engine.deck(0).hotcue(1), Some(found[1]));
    assert_eq!(engine.deck(0).hotcue(0), Some(mine.position_frames));
    assert_eq!(engine.deck(0).main_cue(), Some(0));
    // The saver writes the pad back without losing the label.
    loader.pump(&engine, &rig.services);
    let rows = rig.services.library().cues().cues(id).unwrap();
    let row = |slot: i32| rows.iter().find(|c| c.slot == slot).unwrap();
    assert_eq!(row(0).label, "mine");
    assert_eq!(row(0).colour_argb, 0xFF11_2233);
    assert_eq!(row(1).label, "Vocal");
    assert_eq!(row(1).position_frames, found[1]);
    assert_eq!(row(MAIN_CUE_SLOT).position_frames, 0);
    let library = rig.services.library();
    assert_eq!(loader.cue_suggestions(&engine, library, 0), vec![found[0]]);
    assert!(matches!(
        loader.accept_cue_suggestion(&engine, library, 0, id, found[1]),
        Err(SuggestionError::Gone)
    ));
}

#[test]
fn a_dismissed_suggestion_stays_dismissed_and_writes_no_cue() {
    let mut rig = Rig::new();
    let (engine, mut loader, id) = deck_with_two_entries(&mut rig, |_, _| {});
    let library = rig.services.library();
    let found = loader.cue_suggestions(&engine, library, 0);
    loader
        .dismiss_cue_suggestion(&engine, library, 0, id, found[0])
        .expect("dismissed");
    assert_eq!(loader.cue_suggestions(&engine, library, 0), vec![found[1]]);
    assert!(library.cues().cues(id).unwrap().is_empty());

    loader
        .load(&engine, &mut rig.services, 0, id, false)
        .expect("reloads");
    let library = rig.services.library();
    assert_eq!(loader.cue_suggestions(&engine, library, 0), vec![found[1]]);
}

#[test]
fn a_full_bank_or_another_track_refuses_the_suggestion() {
    let mut rig = Rig::new();
    let (engine, mut loader, id) = deck_with_two_entries(&mut rig, |_, _| {});
    let library = rig.services.library();
    let found = loader.cue_suggestions(&engine, library, 0);
    assert!(matches!(
        loader.accept_cue_suggestion(&engine, library, 0, id + 1, found[0]),
        Err(SuggestionError::Gone)
    ));
    assert!(matches!(
        loader.accept_cue_suggestion(&engine, library, 1, id, found[0]),
        Err(SuggestionError::Gone)
    ));
    for slot in 0..8 {
        engine
            .deck(0)
            .set_hotcue(slot, (5 + slot as i64) * i64::from(RATE) / 2);
    }
    let found = loader.cue_suggestions(&engine, library, 0);
    assert!(matches!(
        loader.accept_cue_suggestion(&engine, library, 0, id, found[0]),
        Err(SuggestionError::NoEmptyPad)
    ));
}

#[test]
fn a_track_without_a_vocal_stem_has_no_suggestions() {
    let mut rig = Rig::new();
    let (id, _) = rig.add_track("plain.wav", &tone(16.0, &[(1.0, 4.0)]));
    rig.analyse(id);
    let (engine, _audio) = DjEngine::new(2);
    let mut loader = TrackLoader::new(&mut rig.services, 2);
    loader
        .load(&engine, &mut rig.services, 0, id, false)
        .expect("loads");
    assert!(loader
        .cue_suggestions(&engine, rig.services.library(), 0)
        .is_empty());
}
