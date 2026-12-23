# Vocal-activity analysis (Todo 64, #316)

Marks where vocals are present so automatic cues, Automix (avoiding two vocals at once) and a
waveform overlay have a shared time map. The analyser is clean-room and runs off the audio thread.

## Analyzer and payload

- **Id:** `vocal-activity` in `AnalyzerRegistry::builtin()` and the default `PrepQueue` list.
- **Version:** `VOCAL_ACTIVITY_FORMAT_VERSION = 1`; bump it when the output changes.
- **Estimator:** `om_analysis::VocalActivityEstimator` (pure, stateless, deterministic).
- **Wrapper:** `VocalActivityAnalyzer` implements `Analyzer`; `analyze_with_input` receives the
  decoded full mix plus an optional aligned vocal stem (the default `analyze` is the full-mix path).
- **Payload:** JSON stored in the existing SQLite result cache under
  `(content_hash, "vocal-activity", version)`:

```json
{
  "version": 1,
  "source": "vocals-stem",
  "fallback": false,
  "limitations": ["Stem separation can leak instruments into or miss quiet or reverberant vocals."],
  "regions": [
    { "start": 1.24, "end": 4.88, "confidence": 0.82 }
  ]
}
```

Regions are sorted, non-overlapping, clipped to the analysed duration, and at least 0.10 s long
unless joined across gaps of at most 0.20 s.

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
  vocals can be missed. A vocal stem that is missing, unreadable, at another sample rate, or more
  than 16 frames off the mix length is ignored cleanly and lands on this path, never a panic.

This is an energy/region detector, not a singer or speech classifier: it does not separate a
vocal stem itself and does not claim pitch or lyrics. The stem-based path is the one to trust;
the fallback is a best effort until stems are prepared.

## Bounds, threading and determinism

- Analysis runs on the existing `WorkerPool` worker threads; nothing here is called from the audio
  thread. The estimator is stateless and `Send + Sync`, with cancellation and progress checks every
  256 frames.
- Frames are 20 ms at any sample rate; the same input always gives the same regions and confidence.
  The clip decoder already caps input at four hours and the estimator applies the same cap.
- Memory is linear in the 20 ms frames of that capped prefix (a few MB at four hours, plus the
  output regions). Non-finite samples are treated as zero; invalid sample rates give an empty
  result instead of arithmetic errors.

## Pipeline and APIs

- **Stem source.** `LibraryServices` derives the stem cache root as `<library folder>/stems` (or
  `Options.stem_cache_root` when set). Its prep source factory looks up the track's `track_stems`
  row for the current content hash and passes `stems/<dir>/vocals.wav` to
  `FileClipSource::with_vocal_stem`; if the row or file is missing or unreadable, the source has
  no stem. Live stems are not used: they exist only as a deck's streaming window, not as a cached
  whole-track vocal file.
- **Cache precedence.** `Analyzer::uses_vocal_stem` makes the job runner decode the stem only for
  analysers that ask. The analyzer's `cached_result_usable` rejects a cached full-mix fallback when
  a vocal stem is now available, so the same cache row is upgraded; a cached stem result is never
  downgraded to the fallback when stems are missing.
- **APIs.** `LibraryServices::vocal_activity_for(track)` returns the decoded result,
  `LibraryServices::analysis_for(track).vocal_activity` includes it for deck loads,
  `LibraryServices::vocal_activity_outdated(track)` says a stem could improve the cached result,
  and `TrackLoader::vocal_activity(deck)` exposes the loaded deck's regions. The track loader
  queues a fresh analysis when an outdated vocal result is found on load and refreshes the deck's
  copy when the analysis finishes.
- **Stems prepared later.** Because the default prep queue runs before stems, a track auto-prepared
  after its first analysis initially stores the fallback. It upgrades on the next load or manual
  Analyze action (the staleness check above). Hooking stem-job completion to enqueue that refresh
  immediately is a small follow-up; today the fallback remains clearly marked until then.

## Clean-room note

Implemented from ADR 0001 under the 2026-12-04 feature brief's functional idea only ("an analyzer
that marks where vocals are present, for automatic cues, Automix (avoid two vocals at once) and a
waveform overlay"; needs separated vocals from the stem model). No external code, thresholds,
datasets, model weights or product identifiers were copied or consulted; the envelope, band,
share, hysteresis and region constants above are our own and are covered by synthetic tests in
`crates/om-analysis/src/vocal_activity/tests.rs` and `crates/om-ui/tests/vocal_activity.rs`.
The 250 Hz..3.5 kHz voice band is a general acoustics choice, not taken from another DJ program.

## Consumers still to wire (follow-ups)

The analyser, cache, registry and read APIs are done. The consumer features named in the issue are
larger follow-ups:

1. **Automatic cues.** There is no automatic cue generator in the repo yet. A future one can read
   `TrackAnalysis.vocal_activity` / `TrackLoader::vocal_activity` to place suggested cues outside
   vocal regions or at vocal entries, with the fallback confidence used to avoid confident
   suggestions from full-mix guesses.
2. **Automix.** The planner (`om-automix`) currently knows grids, keys, sections and stems, not
   vocal regions. The next step is to convert regions to beats in the host (`openmixer`
   `automix_host.rs`, where sections already convert via the deck grid), carry them in `DeckInfo`,
   detect overlap between the outgoing mix window and the incoming cued window, and apply the
   existing `vocals_out` stem fade or shift the start when both sides overlap. Without cached
   stems the planner should keep its current behaviour (and the fallback regions can inform only
   cue choice, not a stem move).
3. **Waveform overlay.** The regions are exposed through the services and loader; the Tauri
   `PublishedDeck`/`DeckInfo` DTO and the Svelte WebGL lanes do not carry or paint them yet. Wiring
   needs a serialisable region DTO, a themed overlay colour token (no literal colour) and a
   screenshot reviewed as a DJ would.
4. **Immediate refresh after stem separation.** As noted above, requeue vocal-activity (only the
   stale analyzer) when a stem job finishes, instead of waiting for the next load or Analyze.

## Verification

- `crates/om-analysis/src/vocal_activity/tests.rs`: synthetic vocal-like harmonic spans and a
  kick/bass/hat instrumental, stem vs full-mix precedence, fallback confidence cap and limitations,
  silence/short/hostile inputs, malformed payloads, determinism and cancellation.
- `crates/om-analysis/src/service/tests.rs`: registry/cache integration: fallback cached first,
  upgraded on a stem-bearing source, then served from cache without downgrade.
- `crates/om-analysis/src/registry/tests.rs`: built-in id list includes `vocal-activity`.
- `crates/om-ui/tests/vocal_activity.rs`: cached `vocals.wav` preferred over the full mix, later
  stem upgrades a fallback, corrupt stem falls back without failing.
