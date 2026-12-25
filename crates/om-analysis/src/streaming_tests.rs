//! Block-by-block decoding: parity with whole-clip analysis, bounded blocks, alignment and errors.

use crate::test_signals::TempFile;
use crate::{
    AnalysisContext, AnalysisService, Analyzer, AnalyzerRegistry, AudioClip, ClipSource,
    ClipStream, FileClipSource, JobStatus, NullAnalysisContext, ResultCache, SqliteResultCache,
    TruncatedClip, VocalActivityAnalyzer, VocalActivityResult, VocalActivitySource, VocalStemFile,
    MAX_STEM_FRAME_DIFF, STREAM_BLOCK_FRAMES,
};
use om_testing::wav::write_float_wav;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(120);
/// The lowest supported rate, so hour-long material stays cheap to analyse.
const LOW_RATE: f64 = 1_000.0;

/// A tone that is on for seconds 2..4 of every 10.
fn sample_at(frame: usize, rate: f64) -> f32 {
    let t = frame as f64 / rate;
    if (2.0..4.0).contains(&(t % 10.0)) {
        (0.4 * (std::f64::consts::TAU * 330.0 * t).sin()) as f32
    } else {
        0.0
    }
}

fn tone_clip(seconds: f64, rate: f64) -> AudioClip {
    let frames = (seconds * rate) as usize;
    AudioClip::new((0..frames).map(|i| sample_at(i, rate)).collect(), rate)
}

/// Synthesises its audio block by block, never holding more than one block.
struct Generated {
    rate: f64,
    frames: usize,
    position: usize,
    block: usize,
    /// Fail after the last block, as a truncated file does.
    truncated: bool,
    buffer: Vec<f32>,
}

impl ClipStream for Generated {
    fn sample_rate(&self) -> f64 {
        self.rate
    }

    fn expected_frames(&self) -> usize {
        self.frames
    }

    fn next_block(&mut self) -> Result<Option<&[f32]>, TruncatedClip> {
        let end = (self.position + self.block).min(self.frames);
        if end == self.position {
            return if self.truncated {
                Err(TruncatedClip)
            } else {
                Ok(None)
            };
        }
        self.buffer.clear();
        self.buffer
            .extend((self.position..end).map(|i| sample_at(i, self.rate)));
        self.position = end;
        Ok(Some(&self.buffer))
    }
}

#[derive(Clone, Copy)]
struct Track {
    rate: f64,
    frames: usize,
    truncated: bool,
}

fn track(frames: usize) -> Track {
    Track {
        rate: LOW_RATE,
        frames,
        truncated: false,
    }
}

impl Track {
    fn stream(self, block: usize) -> Box<dyn ClipStream> {
        Box::new(Generated {
            rate: self.rate,
            frames: self.frames,
            position: 0,
            block,
            truncated: self.truncated,
            buffer: Vec::new(),
        })
    }
}

/// Offers streams only: asking for a whole clip is a test failure.
struct StreamOnly {
    mix: Track,
    stem: Option<Track>,
    opened: Arc<AtomicUsize>,
}

impl StreamOnly {
    fn new(mix: Track, stem: Option<Track>) -> Self {
        Self {
            mix,
            stem,
            opened: Arc::default(),
        }
    }
}

impl ClipSource for StreamOnly {
    fn content_hash(&mut self) -> Option<String> {
        Some("stream-only".into())
    }

    fn load(&mut self, _context: &dyn AnalysisContext) -> Option<AudioClip> {
        panic!("a streaming analyser must not decode the whole mix")
    }

    fn vocal_stem_id(&mut self) -> Option<String> {
        self.stem.map(|_| "stem-v1".into())
    }

    fn load_vocal_stem(&mut self, _context: &dyn AnalysisContext) -> Option<AudioClip> {
        panic!("a streaming analyser must not decode the whole stem")
    }

    fn open_mix_stream(&mut self, _context: &dyn AnalysisContext) -> Option<Box<dyn ClipStream>> {
        self.opened.fetch_add(1, Ordering::SeqCst);
        Some(self.mix.stream(STREAM_BLOCK_FRAMES))
    }

    fn open_vocal_stem_stream(
        &mut self,
        _context: &dyn AnalysisContext,
    ) -> Option<Box<dyn ClipStream>> {
        // A different block size from the mix: the two never need to line up.
        Some(self.stem?.stream(4_001))
    }

    fn describe(&self) -> String {
        "generated".into()
    }
}

struct Outcome {
    status: JobStatus,
    error: String,
    result: Option<VocalActivityResult>,
    cached: bool,
}

fn analyse(source: impl ClipSource + 'static) -> Outcome {
    let cache = Arc::new(SqliteResultCache::open(":memory:").expect("cache"));
    let registry = AnalyzerRegistry::new();
    registry
        .add(Arc::new(VocalActivityAnalyzer::default()))
        .expect("register");
    let service = AnalysisService::new(
        Arc::new(registry),
        Some(cache.clone() as Arc<dyn ResultCache>),
        1,
    );
    let job = service.submit(Some(Box::new(source)), vec!["vocal-activity".into()], None);
    assert!(job.wait_until_finished(WAIT));
    Outcome {
        status: job.status(),
        error: job.error(),
        result: job
            .results()
            .get("vocal-activity")
            .and_then(|json| VocalActivityResult::from_json(json)),
        cached: cache
            .find(&job.content_hash(), "vocal-activity", 1)
            .is_some(),
    }
}

#[test]
fn any_block_size_gives_the_whole_clip_result() {
    let mix = tone_clip(25.3, 8_000.0);
    let stem = AudioClip::new(
        mix.samples[..mix.samples.len() - 3].to_vec(),
        mix.sample_rate,
    );
    let analyzer = VocalActivityAnalyzer::default();
    for stem in [None, Some(&stem)] {
        let id = stem.map(|_| "stem-v1");
        let input = crate::AnalysisInput {
            mix: &mix,
            vocal_stem: stem,
            vocal_stem_id: id,
        };
        let whole = analyzer
            .analyze_with_input(&input, &NullAnalysisContext)
            .expect("whole");
        for block in [1, 159, 160, 4_096, usize::MAX] {
            let mut run = analyzer.begin_stream(mix.sample_rate, id).expect("streams");
            let block = block.min(mix.samples.len());
            for chunk in mix.samples.chunks(block) {
                run.push_mix(chunk);
            }
            for chunk in stem.iter().flat_map(|s| s.samples.chunks(block)) {
                run.push_stem(chunk);
            }
            let streamed = run.finish(stem.is_some(), &NullAnalysisContext);
            assert_eq!(streamed.as_deref(), Some(whole.as_str()), "block {block}");
        }
    }
}

#[test]
fn a_long_track_is_analysed_from_streams_alone() {
    // Two hours of mix and stem.
    let frames = (2.0 * 3600.0 * LOW_RATE) as usize;
    let source = StreamOnly::new(track(frames), Some(track(frames)));
    let opened = source.opened.clone();
    let outcome = analyse(source);
    assert_eq!(outcome.status, JobStatus::Done, "{}", outcome.error);
    let result = outcome.result.expect("result");
    assert_eq!(result.source, VocalActivitySource::SeparatedVocals);
    assert_eq!(result.regions.len(), 720);
    let last = result.regions[719];
    assert!((last.start_seconds - 7_192.0).abs() < 0.1, "{last:?}");
    assert_eq!(opened.load(Ordering::SeqCst), 1);
    assert!(outcome.cached);
}

#[test]
fn audio_past_the_four_hour_cap_is_not_analysed() {
    let frames = (4.0 * 3600.0 * LOW_RATE) as usize + 60_000;
    let outcome = analyse(StreamOnly::new(track(frames), None));
    let result = outcome.result.expect("result");
    assert_eq!(result.regions.len(), 1_440);
}

#[test]
fn a_stem_that_breaks_alignment_falls_back_and_keeps_its_id() {
    let frames = 60_000;
    let other_rate = Track {
        rate: 2_000.0,
        ..track(frames)
    };
    let damaged = Track {
        truncated: true,
        ..track(frames)
    };
    for (stem, aligned) in [
        (track(frames), true),
        (track(frames - MAX_STEM_FRAME_DIFF), true),
        (track(frames + MAX_STEM_FRAME_DIFF), true),
        (track(frames - MAX_STEM_FRAME_DIFF - 1), false),
        (track(frames + MAX_STEM_FRAME_DIFF + 1), false),
        (track(frames * 3), false),
        (other_rate, false),
        (damaged, false),
    ] {
        let outcome = analyse(StreamOnly::new(track(frames), Some(stem)));
        let result = outcome.result.expect("result");
        let expected = if aligned {
            VocalActivitySource::SeparatedVocals
        } else {
            VocalActivitySource::FullMix
        };
        assert_eq!(result.source, expected, "stem of {} frames", stem.frames);
        assert_eq!(result.stem_id.as_deref(), Some("stem-v1"));
        assert_eq!(result.regions.len(), 6);
    }
}

#[test]
fn a_damaged_mix_fails_the_job_and_caches_nothing() {
    let damaged = Track {
        truncated: true,
        ..track(200_000)
    };
    let outcome = analyse(StreamOnly::new(damaged, None));
    assert_eq!(outcome.status, JobStatus::Failed);
    assert_eq!(outcome.error, "cannot decode generated");
    assert!(outcome.result.is_none() && !outcome.cached);
}

#[test]
fn file_streams_match_the_whole_decode_in_bounded_blocks() {
    let rate = 8_000;
    let stereo: Vec<f32> = (0..STREAM_BLOCK_FRAMES * 2 + 77)
        .flat_map(|i| [sample_at(i, f64::from(rate)); 2])
        .collect();
    let mix = TempFile::new("wav");
    let stem = TempFile::new("wav");
    write_float_wav(mix.path(), 2, rate, &stereo);
    write_float_wav(stem.path(), 2, rate, &stereo);
    let mut source = FileClipSource::with_vocal_stem(
        mix.path(),
        Some(VocalStemFile::new(stem.path(), "stem-v1")),
    );

    let whole = source.load(&NullAnalysisContext).expect("decodes");
    let mut stream = source
        .open_mix_stream(&NullAnalysisContext)
        .expect("streams");
    let mut samples = Vec::new();
    let mut blocks = 0;
    while let Some(block) = stream.next_block().expect("intact") {
        assert!(block.len() <= STREAM_BLOCK_FRAMES);
        samples.extend_from_slice(block);
        blocks += 1;
    }
    assert_eq!(blocks, 3);
    assert_eq!(samples, whole.samples);
    assert!(stream.next_block().expect("stays ended").is_none());

    let result = analyse(source).result.expect("result");
    assert_eq!(result.source, VocalActivitySource::SeparatedVocals);
    assert!(!result.regions.is_empty());
}

#[test]
fn missing_and_truncated_files_are_rejected() {
    let mut missing = FileClipSource::new("/nonexistent/file.wav");
    assert!(missing.open_mix_stream(&NullAnalysisContext).is_none());

    let file = TempFile::new("wav");
    write_float_wav(file.path(), 1, 8_000, &vec![0.25; 80_000]);
    let bytes = std::fs::read(file.path()).expect("read");
    std::fs::write(file.path(), &bytes[..bytes.len() / 2]).expect("truncate");
    let outcome = analyse(FileClipSource::new(file.path()));
    assert_eq!(outcome.status, JobStatus::Failed);
    assert!(
        outcome.error.starts_with("cannot decode"),
        "{}",
        outcome.error
    );
}

/// Needs the whole clip, and counts how often the source is asked for it.
struct WholeClipAnalyzer;

impl Analyzer for WholeClipAnalyzer {
    fn id(&self) -> &str {
        "whole"
    }

    fn version(&self) -> i32 {
        1
    }

    fn analyze(&self, clip: &AudioClip, _context: &dyn AnalysisContext) -> Option<String> {
        Some(clip.samples.len().to_string())
    }
}

struct CountingSource {
    clip: AudioClip,
    loads: Arc<AtomicUsize>,
}

impl ClipSource for CountingSource {
    fn content_hash(&mut self) -> Option<String> {
        Some("counting".into())
    }

    fn load(&mut self, _context: &dyn AnalysisContext) -> Option<AudioClip> {
        self.loads.fetch_add(1, Ordering::SeqCst);
        Some(self.clip.clone())
    }

    fn open_mix_stream(&mut self, _context: &dyn AnalysisContext) -> Option<Box<dyn ClipStream>> {
        panic!("the decoded clip must be reused")
    }

    fn describe(&self) -> String {
        "counting".into()
    }
}

#[test]
fn a_clip_decoded_for_other_analysers_is_reused() {
    let registry = AnalyzerRegistry::new();
    registry
        .add(Arc::new(VocalActivityAnalyzer::default()))
        .expect("register");
    registry.add(Arc::new(WholeClipAnalyzer)).expect("register");
    let service = AnalysisService::new(Arc::new(registry), None, 1);
    let loads = Arc::new(AtomicUsize::new(0));
    let job = service.submit(
        Some(Box::new(CountingSource {
            clip: tone_clip(20.0, LOW_RATE),
            loads: loads.clone(),
        })),
        vec!["vocal-activity".into(), "whole".into()],
        None,
    );
    assert!(job.wait_until_finished(WAIT));
    assert_eq!(job.status(), JobStatus::Done, "{}", job.error());
    assert_eq!(job.results()["whole"], "20000");
    assert!(job.results().contains_key("vocal-activity"));
    assert_eq!(loads.load(Ordering::SeqCst), 1);
}
