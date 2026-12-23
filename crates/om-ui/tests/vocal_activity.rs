//! Vocal-activity through the library services: cached stems take precedence over the full mix,
//! missing or corrupt stems fall back cleanly, and a later stem upgrades a cached fallback.

mod library_common;

use std::f64::consts::TAU;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use library_common::*;
use om_analysis::{
    hash_file_content, VocalActivityAnalyzer, VocalActivityResult, VocalActivitySource,
};
use om_library::{Library, TrackRecord, TrackStemsRecord};
use om_testing::wav::write_pcm16_wav;
use om_ui::library::{LibraryServices, Options, TrackLoader};

const RATE: u32 = 44_100;

fn tone(seconds: f64, spans: &[(f64, f64)]) -> Vec<f32> {
    let frames = (seconds * f64::from(RATE)) as usize;
    let mut samples = vec![0.0f32; frames];
    for &(from, to) in spans {
        let start = (from * f64::from(RATE)) as usize;
        let end = ((to * f64::from(RATE)) as usize).min(frames);
        for (i, sample) in samples.iter_mut().enumerate().take(end).skip(start) {
            let t = i as f64 / f64::from(RATE);
            let wave = (TAU * 440.0 * t).sin() + 0.5 * (TAU * 880.0 * t).sin();
            *sample = (0.35 * wave) as f32;
        }
    }
    samples
}

fn write_wav(path: &Path, samples: &[f32]) {
    let pcm: Vec<i16> = samples
        .iter()
        .flat_map(|&sample| {
            let value = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16;
            [value, value]
        })
        .collect();
    write_pcm16_wav(path, 2, RATE, &pcm);
}

fn write_stem(dir: &Path, dir_name: &str, samples: &[f32]) {
    let entry = dir.join("stems").join(dir_name);
    std::fs::create_dir_all(&entry).unwrap();
    write_wav(&entry.join("vocals.wav"), samples);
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

    fn add_track(&self, name: &str, samples: &[f32]) -> (i64, String) {
        let path = self.dir.path().join(name);
        write_wav(&path, samples);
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

    fn attach_stem(&self, library: &Library, track_id: i64, hash: &str, samples: &[f32]) {
        let dir_name = format!("{hash}-mock-v1");
        write_stem(self.dir.path(), &dir_name, samples);
        library
            .track_stems()
            .set(&TrackStemsRecord {
                track_id,
                sep_id: "mock".into(),
                version: 1,
                dir: dir_name,
                bytes: 0,
                created_ms: 1,
            })
            .unwrap();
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
}

#[test]
fn a_cached_vocal_stem_takes_precedence_over_the_full_mix() {
    let mut rig = Rig::new();
    let (id, hash) = rig.add_track("mix.wav", &tone(2.0, &[(0.3, 1.7)]));
    // The stem says vocals are only in 0.8..1.2, unlike the full mix's wider tone.
    rig.attach_stem(rig.services.library(), id, &hash, &tone(2.0, &[(0.8, 1.2)]));
    rig.analyse(id);
    let track = rig.track(id);
    let result = rig.services.vocal_activity_for(&track).expect("cached");
    assert_eq!(result.source, VocalActivitySource::SeparatedVocals);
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
    assert!(!fallback.regions.is_empty(), "{:?}", fallback.regions);
    assert!(!rig.services.vocal_activity_outdated(&track), "no stem yet");

    rig.attach_stem(rig.services.library(), id, &hash, &tone(2.0, &[(0.8, 1.2)]));
    assert!(
        rig.services.vocal_activity_outdated(&track),
        "the stem can improve the fallback"
    );
    rig.analyse(id);
    let track = rig.track(id);
    let upgraded = rig.services.vocal_activity_for(&track).expect("cached");
    assert_eq!(upgraded.source, VocalActivitySource::SeparatedVocals);
    assert_eq!(upgraded.regions.len(), 1, "{:?}", upgraded.regions);
    assert!((upgraded.regions[0].start_seconds - 0.8).abs() < 0.15);
    assert!(!rig.services.vocal_activity_outdated(&track));
}

#[test]
fn an_unreadable_stem_falls_back_without_failing_analysis() {
    let mut rig = Rig::new();
    let (id, hash) = rig.add_track("broken.wav", &tone(1.5, &[(0.5, 1.0)]));
    let dir_name = format!("{hash}-mock-v1");
    let entry = rig.dir.path().join("stems").join(&dir_name);
    std::fs::create_dir_all(&entry).unwrap();
    std::fs::write(entry.join("vocals.wav"), b"not a wav").unwrap();
    rig.services
        .library()
        .track_stems()
        .set(&TrackStemsRecord {
            track_id: id,
            sep_id: "mock".into(),
            version: 1,
            dir: dir_name,
            bytes: 0,
            created_ms: 1,
        })
        .unwrap();
    rig.analyse(id);
    let track = rig.track(id);
    let result = rig.services.vocal_activity_for(&track).expect("cached");
    assert_eq!(result.source, VocalActivitySource::FullMix);
}

#[test]
fn the_track_loader_exposes_vocal_activity_for_the_loaded_deck() {
    let mut rig = Rig::new();
    let (id, hash) = rig.add_track("deck.wav", &tone(2.0, &[(0.3, 1.7)]));
    rig.attach_stem(rig.services.library(), id, &hash, &tone(2.0, &[(0.8, 1.2)]));
    rig.analyse(id);
    let (engine, _audio) = om_engine::DjEngine::new(2);
    let mut loader = TrackLoader::new(&mut rig.services, 2);
    loader
        .load(&engine, &mut rig.services, 0, id, false)
        .expect("loads");
    let result = loader.vocal_activity(0).expect("regions on the deck");
    assert_eq!(result.source, VocalActivitySource::SeparatedVocals);
    assert_eq!(result.regions.len(), 1, "{:?}", result.regions);
}
