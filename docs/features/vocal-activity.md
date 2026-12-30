# Vocal-activity analysis (Todo 64, #316)

Marks where vocals are present so automatic cues, Automix (avoiding two vocals at once) and a
waveform overlay have a shared time map. The analyser is clean-room and runs off the audio thread.

## Analyzer and payload

- **Id:** `vocal-activity` in `AnalyzerRegistry::builtin()` and the default `PrepQueue` list.
- **Version:** `VOCAL_ACTIVITY_FORMAT_VERSION = 1`; bump it when the output changes.
- **Estimator:** `om_analysis::VocalActivityEstimator` (pure, stateless, deterministic).
- **Wrapper:** `VocalActivityAnalyzer` implements `Analyzer`; `analyze_with_input` receives the
  decoded full mix plus an optional aligned vocal stem (the default `analyze` is the full-mix path).
  The job service streams it instead (see below), with the same payload.
- **Payload:** JSON stored in the existing SQLite result cache under
  `(content_hash, "vocal-activity", version)`:

```json
{
  "version": 1,
  "source": "vocals-stem",
  "fallback": false,
  "limitations": ["Stem separation can leak instruments into or miss quiet or reverberant vocals."],
  "stemId": "<hash>-mock-v1",
  "regions": [
    { "start": 1.24, "end": 4.88, "confidence": 0.82 }
  ]
}
```

`stemId` is the cache directory name of the stem used (or attempted when a readable stem failed to
decode); it is `null`/absent when no stem was offered. Regions are sorted, non-overlapping, clipped
to the analysed duration, and at least 0.10 s long unless joined across gaps of at most 0.20 s.

## Method (first principles)

The estimator forms a 20 ms frame envelope and applies an adaptive gate relative to the loudest
frame, with 4 dB hysteresis so a region does not chatter on and off, then joins nearby regions and
drops short blips.

- **Separated vocal stem (preferred).** The stem's frame mean-square is gated by the full mix: a
  frame only counts when the mix is above -80 dBFS and the stem carries at least ~-30 dB of the
  mix's energy, which suppresses stem leakage and digital silence. Frames within 30 dB of the
  loudest vocal frame count, with a -50 dBFS absolute floor. Confidence rises from 0.35 near the
  gate to 1.0 near the loudest vocal frame, scaled by the region's mean power.
- **Full-mix fallback (explicit approximation).** Without a usable stem, the mix is filtered
  through fourth-order Butterworth high- and low-pass sections at 250 Hz and 3.5 kHz; the band
  energy counts when it is at least 20% of the frame's energy and above a -60 dBFS floor. Frames
  within 24 dB of the loudest band frame count. Confidence is capped at 0.65 and the payload says
  `"source": "full-mix"`, `"fallback": true` and lists the limitations: mid-band instruments
  (leads, pads, plucked synths) can be marked as vocals, and quiet, processed or heavily mixed
  vocals can be missed. A vocal stem is usable only when it has the exact same finite sample rate
  as the mix and differs in length by at most 16 frames (the `AnalysisInput` contract, enforced by
  the job runner); a missing, corrupt, wrong-rate or misaligned stem is ignored cleanly and lands
  on this path, never a panic. Input samples are clamped to `[-1, 1]` and non-finite samples become
  silence before power or filter processing, so huge finite values cannot poison filter state.

This is an energy/region detector, not a singer or speech classifier: it does not separate a
vocal stem itself and does not claim pitch or lyrics. The stem-based path is the one to trust;
the fallback is a best effort until stems are prepared.

## Bounds, threading and determinism

- Analysis runs on the existing `WorkerPool` worker threads; nothing here is called from the audio
  thread. The estimator is stateless and `Send + Sync`; cancellation and progress are checked at
  the start, between audio blocks, and every 256 regions/steps while extracting and merging the
  final regions (raw scan, merge, confidence pass).
- Frames are 20 ms at any sample rate; the same input always gives the same regions and confidence.
  The clip decoder caps input at four hours and the estimator applies the same cap
  (`capped_sample_count`).
- Invalid sample rates give an empty result instead of arithmetic errors.

## Streaming decode and memory

Neither the mix nor the stem is loaded whole for this analyser.

- **Seam.** `ClipSource::open_mix_stream` / `open_vocal_stem_stream` return a `ClipStream`: mono
  blocks of at most `STREAM_BLOCK_FRAMES` (65,536) frames. `FileClipSource` decodes on demand with
  the deck's reader; `ClipSource::load` collects the same stream, so both apply one length cap and
  one truncation rule. Sources that do not override these methods decode whole and hand it out in
  blocks.
- **Analyser side.** An `Analyzer` opts in with `supports_streaming` and `begin_stream`, which
  returns a `StreamingAnalysis` (`push_mix`, `push_stem`, `finish`). The default is off, so other
  analysers and third-party ones keep receiving whole clips.
- **What is kept.** One block per stream plus per-20 ms-frame energies (full mix, vocal band,
  stem): about 17 MB of `f64` at the four-hour cap, plus smoothed copies while regions are found.
- **Alignment is judged on decoded frames.** A wrong-rate stem is not read. The length rule is
  applied after both streams end, and the mix's fallback energies are collected in the same pass,
  so a misaligned or damaged stem falls back without decoding anything again. A damaged mix fails
  the job and caches nothing.
- **Limits.** The default prep queue also runs BPM, key, waveform and structure analysis, which
  still need the whole mix (about 2.54 GB for four hours at 44.1 kHz). When they run in the same
  job the mix is decoded once and reused here; only the stem is streamed. A job with just this
  analyser (the refresh after stem separation, when everything else is cached) streams both.
  Formats that need the `ffmpeg` fallback are still decoded to memory by the deck reader, within
  its 256 MiB cap.

## Pipeline and APIs

- **Stem source.** `LibraryServices` derives the stem cache root as `<library folder>/stems` (or
  `Options.stem_cache_root` when set). The derivation matches `StemsHost`: an in-memory library or
  a database path with no folder (for example a bare relative `library.db`) has no derived root.
  Its prep source factory validates every `track_stems` row through `om-stems`'s
  `StemCache::lookup` (meta format, key match and all four stem files), `StemCache::open_reader`
  (WAV header and frame count per stem), the meta source rate and frame count, and that the row's
  `dir` equals `StemKey::dir_name()` (so malformed separator ids, versions or hashes are ignored).
  It picks the newest valid entry and falls back to an older valid row if a newer one is broken,
  passing `stems/<dir>/vocals.wav` plus the directory name as identity to
  `FileClipSource::with_vocal_stem`. Live stems are not used: they exist only as a deck's streaming
  window, not as a cached whole-track vocal file.
- **Cache precedence and convergence.** `Analyzer::uses_vocal_stem` makes the job runner probe and
  read the stem only for analysers that ask. `ClipSource::vocal_stem_id` is a cheap readable-file
  probe; the decode itself proves the rest and the runner drops a stem that breaks the
  `AnalysisInput` alignment contract. `cached_result_usable` compares the result's `stemId` with
  the current stem identity: a missing result or a new stem/separator identity is re-analysed and
  replaces the old row, while the same identity (including a fallback that already attempted the
  same stem) is reused. With no stem on hand any cached result is kept, so a stem result is never
  downgraded to the fallback; with a corrupt/unusable stem no identity is offered, so the fallback
  converges instead of requeueing on every load.
- **APIs.** `LibraryServices::vocal_activity_for(track)` returns the decoded result,
  `LibraryServices::analysis_for(track).vocal_activity` includes it for deck loads,
  `LibraryServices::vocal_activity_outdated(track)` says the result is missing or a different
  valid stem than the one it recorded, `LibraryServices::refresh_vocal_activity(track_id)` queues
  only the stale `vocal-activity` analyser for that track, and `TrackLoader::vocal_activity(deck)`
  exposes the loaded deck's regions. The track loader queues a fresh analysis for a missing result
  (including tracks analysed before this analyser existed) or an outdated stem identity on load,
  and refreshes the deck's copy when the analysis finishes.
- **Stems prepared later.** Because the default prep queue runs before stems, a track auto-prepared
  after its first analysis initially stores the fallback. When a stem job finishes and caches a
  vocal stem, the hub calls `refresh_vocal_activity` for that track: an up-to-date result queues
  nothing, a stale one runs only the `vocal-activity` analyser through the prep queue
  (`PrepQueue::enqueue_analyzers`, ahead of anything queued), and the usual prep completion event
  refreshes any loaded deck. Corrupt or misaligned stems still fall back with the attempted stem
  id, so the refresh converges and does not loop. The next load or manual Analyze path remains as a
  backstop.

## Consumers

- **Automix.** `openmixer`'s `automix_host.rs` converts `VocalActivityResult` regions to beats on
  the deck grid and sets `DeckInfo::vocal_regions` (`om_automix::VocalRegion`: start/end beat,
  confidence, `stem_derived`). The planner checks whether an eligible outgoing region (stem-derived,
  confidence at least `VOCAL_OVERLAP_MIN_CONFIDENCE = 0.5`) overlaps an eligible incoming region in
  the transition window, with the incoming cue mapped by sync onto the outgoing beat clock. When
  both decks have cached stems and both sides overlap, it appends the existing `vocals_out` equal
  power fade on the outgoing deck across the transition and restores that vocal gain in cleanup
  (and on stem cancel through the normal stem plan). It never changes a full-mix fallback region
  into a stem move, leaves low-confidence regions and decks without cached stems unchanged, and
  keeps the plan deterministic.
- **Waveform overlay.** `PublishedDeck` and `DeckView` carry the `TrackLoader`'s
  `VocalActivityResult`, and `DeckInfo::vocal_regions` exposes `VocalRegionDto` (`startFrame`,
  `endFrame`, confidence, fallback) in source frames for the front end. The theme has a
  `vocalRegion` colour token (CSS `--om-vocal-region`, `StripInk::vocal_region` and the
  `StripInkDto` overlay colours/alphas); the Svelte lanes paint clipped bands and start edges
  behind the section bands and markers, the overview paints them behind cue ticks and the playhead,
  and fallback regions render dimmer than stem detections. Zoom, cue flags, sections and partial
  waveforms are untouched.
- **Suggested cues.** See below.

## Suggested cues from vocal entries

The loaded deck offers a cue where the vocals come in. Nothing is written until the DJ accepts it.

**Which entries** (`om_ui::library::suggest_vocal_cues`, pure):

- Only a **separated-stem** result counts. A full-mix fallback never suggests: it mistakes
  instruments for singing. Prepare stems to get suggestions.
- Regions need confidence of at least 0.5 (the Automix overlap bar). Regions less than 4 s apart
  are one phrase; phrases shorter than 2 s are ignored.
- At most the **first four** entries of the track. Turning one down does not promote a fifth.
- With a beat grid the cue takes the beat at or before the entry (an entry up to a quarter beat
  early belongs to that beat); without one it takes the entry itself.
- An entry within one beat (1 s without a grid) of a hot cue, the main cue, a memory cue or a
  dismissed suggestion is not offered.

**On screen.** The overview marks every waiting suggestion with a broken line in the
primary text colour, so it never reads as a set cue. Under the hot cue pads, the Cues tab shows the first one
(`Vocal at 01:05.0 +2`) with **Add cue** and **Dismiss**.

- **Add cue** saves it on the first empty pad, labelled `Vocal`. Existing cues, their names and
  colours, and the main cue are never moved or replaced. With all eight pads full, the button is
  disabled. To undo, clear the pad as usual.
- **Dismiss** hides it for that track for good (table `dismissed_cue_suggestions`, schema
  version 13; removed with the track).

**Behaviour.** Suggestions are recomputed on the control thread when the track, its cues, the
grid or the vocal result changes; nothing runs on the audio thread. The front end calls the
`cue_suggestion_accept` / `cue_suggestion_dismiss` commands with the track id and frame it showed;
a stale pair (the deck changed, or the spot got a cue) is refused.

## Clean-room note

Implemented from ADR 0001 under the 2026-12-04 feature brief's functional idea only ("an analyzer
that marks where vocals are present, for automatic cues, Automix (avoid two vocals at once) and a
waveform overlay"; needs separated vocals from the stem model). No external code, thresholds,
datasets, model weights or product identifiers were copied or consulted; the envelope, band,
share, hysteresis and region constants above are our own and are covered by synthetic tests in
`crates/om-analysis/src/vocal_activity/tests.rs` and `crates/om-ui/tests/vocal_activity.rs`.
The 250 Hz..3.5 kHz voice band is a general acoustics choice, not taken from another DJ program.

## Verification

- `crates/om-analysis/src/vocal_activity/tests.rs`: synthetic vocal-like harmonic spans and a
  kick/bass/hat instrumental, stem vs full-mix precedence, fallback confidence cap and limitations,
  silence/short/hostile inputs, huge finite and non-finite stem samples, strict sample-rate
  boundaries and other rates (32/48/96 kHz), the four-hour cap, region hysteresis/merge/minimum
  boundaries, malformed payloads, determinism, and cancellation during region extraction.
- `crates/om-analysis/src/service/tests.rs`: registry/cache integration: fallback cached first,
  upgraded on a stem-bearing source, served from cache without downgrade, newer stem identity
  replacing an older separator's result, and a misaligned stem falling back and converging.
- `crates/om-analysis/src/streaming_tests.rs`: any block size gives the whole-clip payload, a
  two-hour track analysed from streams alone (whole-clip loads panic), the four-hour cap, the
  16-frame alignment boundary, wrong-rate and damaged stems falling back, a damaged or truncated
  mix failing without a cache row, bounded `FileClipSource` blocks matching `load`, and a clip
  decoded for another analyser being reused.
- `crates/om-analysis/src/registry/tests.rs`: built-in id list includes `vocal-activity`.
- `crates/om-analysis/src/clip_source/tests.rs`: readable vs corrupt stem identity probe, and the
  decode cap/overflow arithmetic (`cap_frames`, lying headers).
- `crates/om-ui/tests/vocal_activity.rs`: validated `vocals.wav` preferred over the full mix, 48 kHz
  end-to-end, later stem upgrading a fallback, newer separator replacement, malformed/broken rows
  skipped for an older valid row, corrupt stem falling back without requeueing on load, legacy
  tracks lacking vocal activity analysed on load without looping, loader refresh on a new stem, and
  a finished stem job refreshing stale vocal activity through the hub without a deck load; also
  suggestions accepted onto the first empty pad with other cues untouched, dismissals surviving a
  reload, a full bank or stale track refused, and no suggestions without a stem.
- `crates/om-ui/src/library/cue_suggestions.rs`: phrase joining, blips, confidence and fallback
  gating, beat snapping, taken positions and hostile rates.
- `crates/om-ui-tauri/web/src/lib/deck/suggestions.test.ts`: the suggestion row and overview marks.
- `crates/om-automix/src/planner/tests.rs`: stem-derived vocal overlap adds the outgoing
  `vocals_out` fade (with snapshot gain restoration), non-overlapping/absent regions leave the plan
  alone, fallback/low-confidence/stemless regions never move stems, and BassSwap keeps its bass
  moves alongside the vocal fade.
- `crates/openmixer/src/automix_host.rs`: vocal regions convert to beats and keep stem/fallback
  provenance.
- `crates/om-library/tests/library_prep_queue.rs`: focused refresh runs only its requested
  analyser, converges after one run, and follows a job that was already running.
- `crates/om-ui-tauri/src/strip_ink.rs`, `crates/om-ui/src/waveform/markers.rs`,
  `crates/om-ui/tests/theme_json.rs`: the `vocalRegion` token resolves through `StripInk`, keeps
  line contrast on the well on every built-in theme, and the DTO carries it with separate alphas.
- `crates/om-ui-tauri/src/deck_info.rs`, `crates/om-ui-tauri/src/decks.rs`: vocal region frame
  conversion and camelCase serialisation, `vocalRegions` in `DeckInfo`, and vocal-activity
  refreshes bumping a deck's generation without refetching peaks.
- `crates/om-ui-tauri/web/src/lib/waveform/vocalRegions.test.ts`: overlay band clipping, confidence
  and fallback opacity, overview percentages, cell reuse and cached style writes.


## Prep queue interactions

A vocal-only refresh (`PrepQueue::enqueue_analyzers`) is skipped when the track's row is already queued for a full run or has never successfully run, so the full analysis keeps every analyser. A full `enqueue` clears any pending focused refresh for that track. Watched tracks (the ones a deck is showing) get one extra in-flight slot and the analysis service creates one extra worker, so loading a deck does not wait behind background jobs. Focused tests: `crates/om-library/tests/library_prep_queue.rs`, `crates/om-ui/tests/vocal_activity.rs`.
