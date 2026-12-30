# ADR 0010: Real-time ("live") stem separation beside offline precompute

## Status

Accepted (2026-12-04, with task T7, the app wiring)

The project owner decided on 2026-12-04 to pursue real-time stem separation, reversing the earlier non-goal "no real-time stem separation". The design and the owner's answers are in [`openmixer-workbench/docs/spikes/realtime-stems-design.md`](https://github.com/massive-development/openmixer-workbench/blob/main/docs/spikes/realtime-stems-design.md) (section 7.3). It was accepted when T7 wired live stems into the app, after the real-model measurement (T8, Todo 59) and the memory work (Todo 70) on the same day. Accepted means the design is the one built; it does not mean anything has been listened to (see Consequences).

## Context

Stems were offline only. `om-stems` separates a whole track on explicit submit (`StemService`, one worker) into a cache keyed by content hash and separator version, and a deck plays the cached files through `Deck::load_stems`. Loading a track never starts a separation: `StemsPrefs` documents that promise, and `stems.auto_prepare` (off by default) only fires for tracks analysed after the library opened. Real-time separation was listed as a non-goal, and ROADMAP's key decision 3 said "precomputed stems first".

A clean-room functional feature brief, triaged on 2026-12-04 (`openmixer-workbench/docs/TRIAGE-feature-brief.md`), asked for this to be reconsidered. It describes, as functional ideas only, a stem reader that wraps the deck's file reader, separation in fixed overlapping blocks ahead of the playhead, rate change and time-stretch after separation, stems that sum back to the original, a defined fallback while stems are not ready, model tiers chosen by a measured benchmark, a compute-device setting with a CPU fallback, and models that are downloaded, not bundled.

The design spike checked the seam in the code: the 8-float frame ring, `StemMixer` folding to stereo before the interpolator and key-lock, and the random-access `read_frames` contract of the stem readers. A live source can feed the same ring without any audio-thread change. It also estimated, without any measurement, that the full htdemucs model keeps up in real time only on a desktop CPU or a GPU.

## Decision

1. **Live stems are built beside offline precompute, not instead of it.** Offline separation stays the high-quality path and the cache (content hash plus separator version). On track load the order is: a cached set if one exists, else live stems when they are ready, else plain playback with a status note.
2. **Shape.** A separation worker in `om-stems` runs the htdemucs segment code (`SegmentCore`, shared with the offline pipeline) on fixed, overlapping segments on a grid anchored at frame 0, and writes them to a position-indexed `StemWindow` in `om-engine`. A `LiveStemReader` on the deck's decoder thread combines them with the frames it decodes itself, keeps the last bus as the residual so the four buses always sum to the file, and produces the same 8-float frames as file stems. The audio thread, `StemMixer`, varispeed and key-lock are unchanged, so rate and key-lock apply after separation.
3. **Owner answers (2026-12-04):**
   - Fallback while stems are not ready: **F1**, a quarter of the mix on each bus, crossfaded in and out (no audio-thread change).
   - **Live stems are on by default and start at track load.** A setting turns them off. Offline auto-prepare stays as it is.
   - Reverse reads: **kept possible, not built.** The window and reader are random access; the engine has no reverse transport.
   - Compute device: **CPU only first.** The device setting and the logged CPU fallback stay in the design; GPU execution providers come after the CPU is measured.
   - Still open, with the design's proposed defaults standing: the seek-gap targets and tier policy values, which tiers to host and who hosts the manifests, residual-last for the offline pipeline, saving live results to the cache, the window size and the number of live decks, and the stem count.
4. **Clean-room posture for the brief (ADR 0001).** The brief is used for functional ideas only. Everything is implemented from first principles, the published model architecture and public documentation. No other product's code, identifiers, preset or tier names, thresholds, layouts or artwork are copied; benchmark thresholds and tier policy come from our own measurements. Library-format importers named in the same brief use public or community format documentation only, never decompiled code.
5. **Models.** Every tier is an openly licensed model, downloaded on first use through the existing licence-gated `ModelInstaller` with its licence shown and its SHA-256 checked. Nothing is bundled (ADR 0001, rule 6) and nothing is embedded in the binary. The project does not depend on third-party proprietary or closed weights: if no openly licensed model fits a tier, that tier is not offered.
6. **Degrade cleanly.** Without an `onnx` build, an installed model, an accepted licence, or a tier that passes the benchmark, the deck loads cached stems or plays plain, with a reason the app can show. Nothing downloads outside the installer and no path panics.

## Consequences

- **The product promise changed (T7).** "Loading a track never starts a separation on its own" no longer holds: with live stems on (the default, `stems.live` in the preferences), loading a track without cached stems starts a live separation for that deck. Offline separation still never starts on load (`stems.autoPrepare` keeps its rules). The `StemsPrefs` documentation and `docs/features/stems.md` say so; the off setting exists in the preferences and the settings page model, and the Tauri Stems settings page shows it (Todo 71, 2026-12-05).
- **CPU cost, measured (T8, 2026-12-04, Ryzen 9 7900X under WSL2, CPU, fp32).** One 7.8 s segment of the full htdemucs model takes 1.0-1.1 s at 6 to 12 threads (about 0.17 s per second of output, inside the design's 1-2.4 s estimate); two decks at rate 1.08 use about 40% of the worker; the seek-to-stems gap is P95 1.3 s for one deck and 2.2 s when two decks seek together; a 150 s soak with two live decks had no xruns on a paced stand-in device. The soak suite also runs 30 s and 10-minute four-live-deck paced soaks on the same stand-in network. A half-segment export halves the gap. No laptop or GPU was measured, so the start-up benchmark gates each computer: a tier that cannot keep up is not used, and live stems then report "too slow".
- **Memory, measured (T8 and Todo 70).** A running full-model session holds about 3.5 GB (4.9 GB before the memory pattern was turned off), the half-segment one about 1.3 GB; two live decks with offline idle hold 3.8 GB, and 0.3 GB once the live session sleeps after 30 s with nothing to separate. So below 16 GB of memory only a smaller tier is offered, and with none hosted live stems report "below minimum memory" instead of loading the full model. Offline jobs wait while a deck separates live, so the two sessions do not run at once.
- **Live stems sound slightly different from prepared stems.** The first segment after a seek has no left neighbour, and the residual bus carries the other stems' artefacts. Prepared stems stay the reference.
- **Window memory.** About 33 MB per live deck for the window (4 slots at 44.1 kHz, the default), on top of the session above.
- **New subsystem.** `om-engine` gains `StemWindow` and `LiveStemReader` (pattern: "Position-indexed segment window" in `docs/DESIGN_PATTERNS.md`); `om-stems` gains `SegmentCore` and a live worker with a benchmark and tier choice. The real-time rules stand: no allocation, locks or syscalls on the audio thread, and the decoder thread reads the window without locks.
- **Not decided here:** the user interface for live stems. The owner approved a design on 2026-12-05 and it is built in the Tauri window (Todo 71; `docs/features/stems.md`): states on the deck's Stems tab, pad changes queued while a deck separates, and a Live stems settings section.
- **Not done yet:** listening (nothing has been heard, only synthetic audio measured), GPU execution providers (every GPU device falls back to CPU, logged), hosted manifests for the half-segment and light tiers, a laptop measurement.
- **Packaging settled (issue #455).** The `ort` binding uses `load-dynamic`; final 1.0 installers ship the pinned official CPU ONNX Runtime 1.23.2 beside the app (Linux `/usr/lib/OpenMixer`, macOS `Contents/Frameworks`, Windows next to the exe) with its licence files, found at startup, and a missing library disables stems rather than the app. Alpha packages omit stems and the runtime. GPU execution providers stay off-by-default cargo features and need a user-supplied GPU runtime; `DirectML.dll` is left out of packages pending redistribution review.

## References

- [`openmixer-workbench/docs/spikes/realtime-stems-design.md`](https://github.com/massive-development/openmixer-workbench/blob/main/docs/spikes/realtime-stems-design.md) (design, tasks T1 to T8, owner decisions in 7.3)
- [`openmixer-workbench/docs/TRIAGE-feature-brief.md`](https://github.com/massive-development/openmixer-workbench/blob/main/docs/TRIAGE-feature-brief.md) (triage of the clean-room feature brief, sections 1 and 1a)
- `openmixer-workbench/TODO.md`, Todos 52 to 59 (live stems T1 to T8)
- [`docs/features/stems.md`](../features/stems.md), [`docs/DESIGN_PATTERNS.md`](../DESIGN_PATTERNS.md) ("Position-indexed segment window")
- ADR 0001 (clean room; rule 6, no bundled model weights), ADR 0005 (experience-first product bar)
