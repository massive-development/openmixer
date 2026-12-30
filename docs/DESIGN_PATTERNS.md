# Design Patterns in Use

The design patterns this codebase uses. Check here before starting a large implementation; add an entry when you introduce or adopt a pattern.

Entries describe the Rust design. Entries marked **(planned)** were written as design before the Rust code existed, and the marker may lag the code (check the crate); **(deferred)** patterns wait for later work. Idioms that replace common object-oriented patterns are listed under "Idioms and their Rust equivalents".

## Entry template

- **Pattern:** name
- **Where:** crate/module
- **Why:** problem it solves (one line)
- **Reuse when:** situations that should use it
- **Notes:** constraints (threading, ownership)

## Current patterns

### Trait + mock implementation (Strategy / Adapter)
- **Where:** `om-audio` (`AudioDevice` trait with a `cpal` backend and a mock device; MIDI and HID use `MidiBackend` and `HidBackend` in `om-controllers`)
- **Why:** swap hardware backends and run headless in CI.
- **Reuse when:** wrapping any external I/O (MIDI input, file/network, HID) so tests need no hardware.
- **Notes:** callers depend on the trait only. Anything that takes the engine by value gives it back when it fails (`StartError`), so its owner can try another device.

```rust
pub trait AudioDevice: Send {
    fn start(&mut self, callback: Box<dyn AudioCallback>) -> Result<(), StartError>;
    fn stop(&mut self) -> Option<Box<dyn AudioCallback>>;
}
```

### Lock-free SPSC ring buffer (`rtrb`)
- **Where:** `om-engine` (`stage.rs`, the insert command and retired-stage rings; also the deck decoder, sampler, recorder, loudness and broadcast rings). `rtrb` is used directly; `om-core` has no wrapper.
- **Why:** pass audio between a worker thread and the audio callback without locks or allocation.
- **Reuse when:** any realtime thread needs data from a non-realtime producer (decode, analysis results, MIDI events).
- **Notes:** `rtrb::RingBuffer::new(capacity)` returns a `(Producer, Consumer)` pair. Exactly one producer and one consumer thread, and the pair must be created before the audio thread starts.

### Control thread per foreign plugin instance (message boundary)
- **Where:** `om-plugins/src/clap/worker.rs` (feature `clap`)
- **Why:** a CLAP instance is not `Send` and its main-thread calls (init, activate, GUI, timers) must stay on one thread, while the engine moves the audio side between threads.
- **Reuse when:** hosting any foreign plugin whose handles are thread-bound, or when a later out-of-process host must replace the in-process one without touching the engine.
- **Notes:** the worker owns the instance and runs jobs sent over a channel; the audio side holds only the processor. The processor is handed back and deactivated on the worker before the instance is dropped (dropping it earlier leaks it in clack). Parameter changes go through one `rtrb` ring per live stage (`param_bus.rs`); the audio thread never locks. A plugin's ports are data (`PortLayout`, `StageDescriptor`), so sidechain and instruments are new values, not new code paths.

### Epoch handshake (producer-owned reset)
- **Where:** `om-engine` deck streaming (`deck/shared.rs`, `deck/decoder.rs`, `deck/playback.rs`)
- **Why:** seek/load without the producer resetting a ring the consumer is reading.
- **Reuse when:** a realtime consumer must discard queued data after a state change.
- **Notes:** control bumps `request_epoch` and the decoder copies it to `ack_epoch` once it has reset its reader (both `AtomicU32`). The audio side reads both in `playback.rs` and does not consume ring data until they match; the stale buffered data is then skipped on the consumer side, so the producer never touches the ring's read side.

### Callback trait (Observer-style)
- **Where:** `om-engine` (`AudioCallback` in `callback.rs`, the block processor a device drives; `ProcessStage` in `stage.rs` for insert stages)
- **Why:** engine units plug into any device, real or mock.
- **Reuse when:** adding mixer/FX stages that process audio blocks.
- **Notes:** use generics on the hot path; `Box<dyn Trait>` only at the composition root, where it is set up once. Insert stages implement `ProcessStage` and are swapped in through the command ring.

```rust
pub trait AudioCallback: Send {
    fn prepare(&mut self, _sample_rate: f64, _max_block_size: usize) {}
    fn process(&mut self, inputs: &[&[f32]], outputs: &mut [&mut [f32]]);
}
```

### Lock-free metrics monitor (atomics)
- **Where:** `om-engine` latency monitor (`latency.rs`, `LatencyMonitor`) and the cpal xrun counters in `om-audio`
- **Why:** expose realtime stats (latency, xruns) to UI/tests without locking the audio thread.
- **Reuse when:** adding any realtime telemetry.
- **Notes:** `AtomicU32`/`AtomicU64` counters written with `Relaxed` on the audio thread and read by the UI thread. Use `Acquire`/`Release` only if a counter must order other data.

### Crate per area (static library per area)
- **Where:** each `crates/om-<area>` in the Cargo workspace (`Cargo.toml` `members`).
- **Why:** shared, independently testable modules.
- **Reuse when:** every new area (analysis, library, midi, ui).
- **Notes:** dependencies point toward `om-core` (see `AGENTS.md`). Library crates never depend on the `openmixer` binary.

### Typed control surface (ParamId, Command, typed targets, string façade)
- **Where:** `om-core` (`param_id/` `ParamId` and `ParamError`; `command.rs` `Command`, `CommandSink`, `CommandError`; `parameter.rs` `ParamTarget`, and the string `ParameterTarget` façade; `router.rs` `ParameterRouter`). Typed targets: `om-engine` (`deck.rs`, `deck_control.rs`, `sync.rs`, `mixer/control.rs`, `fx_routing.rs`).
- **Why:** an id string is parsed once, on the control thread, into a `ParamId`. Engine targets match on the enum, so a malformed id fails at parse time and no engine object carries its own string parser.
- **Reuse when:** adding any user-controllable parameter (a MIDI map target, a UI control, a test driver). Add the grammar and variant in `ParamId`, then match it in the owning target. The steps are in `docs/guidelines/control-ids.md`, "How to add a control id".
- **Notes:**
  - `ParamId` is the canonical form: `FromStr` parses and `Display` prints the canonical id (`hotcue01` prints `hotcue1`). The namespaces `deck`, `mixer`, `fx`, `sync`, `stem`, `sampler`, `automix`, `record`, `broadcast`, `dvs` and `video` are reserved: a malformed id in them is an error. Any other prefix parses to `ParamId::Ext`, which plugins own.
  - `ParameterRouter::dispatch(&ParamId, f64)` routes each typed id to the `ParamTarget` registered for its `Namespace` (`register_typed`). A target's `set_param` returns `false` for variants it does not own.
  - `Command::Param { id, value }` is the one variant the router wires today. The Tauri front end sends `(id, value)` through `dispatch_control`, which parses and validates the id and dispatches it once on the main thread (never the audio thread); MIDI mappings and plugins use the string façade below, and the `om-ui` widget bindings (`DeckBinding::typed`, `MixerBinding::typed`) remain the typed path in tests and the control-spec models. Tests use either path. `CommandSink::send` returns `CommandError::Rejected` when no target takes the id. `LoadStems` is carried by the engine sink (`DjEngine::command_sink`), which the window and the loader use (Todo 30). `SamplerAssign` is carried by the engine sink; `Automix` is routed by the router's sink to the `automix` typed target (Todo 38).
  - The string façade is `ParameterTarget::set_parameter(&str, f64) -> bool` on the router. It parses the id once and dispatches typed ids the same way. Ids the grammar rejects, and `Ext` ids, go to the prefix registry (`register_target`, longest prefix wins). Engine namespaces cannot be registered as string prefixes.
  - Dispatch is serialised by a reentrant gate, so a target may route a follow-up id on the same thread. Parsing and sending are control-thread operations; never call them from the audio thread.

### Small units composed by a coordinator (struct composition)
- **Where:** `om-engine` (`mixer/channel.rs` and `mixer/control.rs`: the channel strip composed from `ThreeBandEq`, `SweepFilter`, inserts and `Crossfader` gains); shared filter maths in `om-dsp`.
- **Why:** one responsibility per module; DSP is reusable by FX and tests without the mixer.
- **Reuse when:** a unit is made of smaller units with their own state. Store them as fields and give each a `process` method.

### Data-driven map + trace replay harness
- **Where:** `om-controllers` (`midi/map.rs` JSON mapping, `mapper.rs`, `trace.rs` replay and `writer.rs` recording; `hid/map.rs` report maps and `hid/capture.rs`; `mapping/` shared by both)
- **Why:** controller mappings are user files, not code; mappings are tested by replaying recorded MIDI with no hardware.
- **Reuse when:** any user-editable config or hardware-driven feature (HID, OSC): parse into a plain struct, apply through the command enum, test with recorded input.
- **Stem ids (Wave 7):** a map may target `stem.<deck>.<stem>.volume` (gain 0..1.5), `stem.<deck>.<stem>.mute` (on from 0.5) and `stem.<deck>.<stem>.filter` (-1..1), with deck 0..3 and stem 0..3 (drums, bass, vocals, other). Example map: `fixtures/controllers/stem_map.json`. **Sampler ids (Wave 7):** `sampler.pad<0..7>.trigger` (velocity 0..1, 0 releases gate voices only; a second trigger stops a loop pad), `.gate` (on from 0.5, off releases), `.volume` (0..1.5), `.pitch` (-12..12), `.mode` (0 one-shot, 1 gate, 2 loop; nearest mode, clamped); example `fixtures/controllers/sampler_map.json`. The learnable list offers the mute of every stem and each sampler pad's trigger, gate, volume, pitch and mode; solo and all-on are UI-only and are not MIDI targets.

### Grid trait with mock implementations (BeatGrid)
- **Where:** `om-engine` (`grid.rs`: the read-only `BeatGrid` trait and the `FixedTempoGrid` constant-tempo grid; `om-analysis` implements it for `AnalysedBeatGrid` in `beat_grid.rs`).
- **Why:** sync/quantize can be built and tested before analysis exists; analysis plugs in by implementing `BeatGrid`.
- **Reuse when:** a feature depends on data another phase produces: define the minimal read-only trait first, test with a mock.
- **Notes:** `Sync::step` takes deck states and returns rates (control thread, ~20-50 Hz); only `apply` sends a rate command. Grids are shared immutably as `Arc<dyn BeatGrid>` (the trait requires `Send + Sync`). `om-analysis` depends on `om-engine` for this trait, so the trait has to stay in the engine crate.

### Pure decision modules behind one stateful coordinator (Sync)
- **Where:** `om-engine` (`sync/leader.rs`, `sync/tempo.rs`, `sync/phase.rs`, `sync/handling.rs` decide; `sync/state.rs` keeps the books and plans a rate or a one-step alignment; `sync.rs` turns that into `Deck::apply_sync_rate`, `Deck::set_rate_correction` and `Deck::realign_at` — the realign path, never `Deck::resume_at` and never the tempo fader). User moves arrive as counters (`deck/touches.rs`).
- **Why:** each rule is a small function of plain values, tested without decks or a clock. Counters catch a pause, play, jump or tempo move between two control steps, which watching a flag misses.
- **Reuse when:** a control-side feature mixes several rules with memory between ticks.
- **Notes:** change how a rate is reached or when a phrase alignment happens in `State::plan`, not in the decision. Sync state (`SyncState`) is derived from the same books and exposed on `DeckSnapshot` and `deck.<d>.sync.state`. One-step realignments use `Deck::realign_at` (never exits a loop) and wait for `Deck::reposition_pending` to clear. `Sync::apply` captures each deck's `Deck::control_revision` with its snapshot and applies the rate/realignment under the deck's control reposition lock only if that revision is unchanged, so a user seek, load or play/pause between plan and apply skips the stale sync action instead of being overwritten.

### Checking decorator for headless runs (OutputChecker)
- **Where:** `crates/om-audio/tests/soak/checker.rs` (`OutputChecker<C: AudioCallback>`)
- **Why:** wrap any `AudioCallback` to count NaN/Inf/overflow samples on the audio thread without changing the engine.
- **Reuse when:** long-running or fuzz-style runs (soak, golden-audio, plugin stress) need output assertions.
- **Notes:** a generic wrapper struct `OutputChecker<C: AudioCallback>` with atomic counters; no allocation in `process`.

### Plugin registry / extension points (in-process, or shared libraries over a C ABI)
- **Where:** `om-plugins` (`api.rs` plugin and host traits, `registry.rs`, `catalog.rs`, `abi.rs` and `loader.rs` for C-ABI shared libraries).
- **Why:** users add audio stages, MIDI maps and parameter targets without touching core and without any signing or allow-list.
- **Reuse when:** a new feature should be replaceable: add a registration method to the owning registry, never a hardcoded path.
- **Notes:** dynamic loading uses a versioned C ABI, chosen over WASM and source-only plugins (see `openmixer-workbench/docs/spikes/DECISIONS.md`, "Plugins: C ABI dynamic loading"). Loading a dynamic library needs `unsafe`; it is confined to `abi.rs` and `loader.rs` in `om-plugins` (the rest of the crate denies it). A loaded library is adapted to `Plugin`, so the registry has one path for both kinds. Extension points stay as traits and registries inside their crates.

### Theme tokens + theme registry (extension point)
- **Where:** `om-ui` `theme/` (`tokens.rs` `ThemeTokens`, `json.rs` loader, `registry.rs` `ThemeRegistry`, `builtin.rs`).
- **Why:** widgets never hard-code colours or sizes; they read tokens, so a theme (built-in, user file or plugin) can restyle everything live.
- **Reuse when:** adding any widget. Read tokens at render time, so a theme switch needs no rebuild.
- **Notes:** UI thread only. Precedence per id: User > Plugin > BuiltIn; a missing key inherits the built-in dark theme, and an invalid value rejects that file only. The built-in theme is compiled in and tested to match its shipped file.

### Prefetched jump slot (two-slot handoff)
- **Where:** `om-engine` loop prefetch (`deck/prefetch.rs`)
- **Why:** the audio thread jumps (loop wrap) without waiting for the decoder to refill the ring.
- **Reuse when:** any realtime jump target that can be predicted (hotcues, saved loops, sampler pads).
- **Notes:** two preallocated slots with atomic state. The decoder fills the slot the audio thread is not holding; the audio thread marks a slot in use and re-checks the published index with `SeqCst`. Ring-move requests carry the epoch so stale requests are dropped.

### Pull-based engine snapshot (EngineSnapshot and StateId)
- **Where:** `om-core` (`snapshot.rs` `EngineSnapshot`, `DeckSnapshot`, `MixerSnapshot`; `state_id.rs` `StateId`; `state.rs` `StateReader`). Built by `om-engine` `DjEngine::snapshot()`. Read by the UI and by `openmixer/src/engine_state.rs` (`EngineStateReader`, the `StateReader` for controller feedback).
- **Why:** readers (widgets, meters, MIDI feedback) need several engine values together, without an engine lock and without touching the audio thread.
- **Reuse when:** any reader needs engine state. Add a field to the snapshot and fill it in `DjEngine::snapshot()`; do not add a new getter that the UI calls on the engine.
- **Notes:**
  - Pull-based: the caller asks and the engine answers from its atomics and control-side getters. Nothing is published, and no audio lock is taken.
  - Approximate by design: fields are read one at a time, not as one frame, so a snapshot can mix two audio blocks (a playhead and a loop bound, say). Peaks are decaying meter values. Nothing in a snapshot is an audio-thread value; it is for display and feedback only.
  - `StateId` parses the read-only ids (`deck.<d>.play`, `deck.<d>.hotcue<k>.set`, `mixer.ch<c>.level`, and the rest of the grammar in `state_id.rs`). They stay out of `ParamId` because they have no setter. `EngineSnapshot::read(&StateId)` returns `None` for an id that names nothing in this engine (an index out of range, or a channel the mixer lacks).
  - Stems and sampler are filled by the engine. `AutomixSnapshot` is not engine state: the engine leaves it at its default and the app overlays the controller's (`AutomixShared::overlay`).

### Immutable snapshot publication with `arc-swap` (deferred)
- **Where:** not adopted. The engine snapshot is pulled (see "Pull-based engine snapshot"), so nothing publishes it. `om-engine/src/deck/loop_state.rs` and `om-engine/src/fx/beat_link.rs` use a seqlock, and no workspace crate depends on `arc-swap` (it is in `Cargo.lock` only through third-party crates).
- **Why:** if a few fields change rarely on a control thread and must be read together in realtime, an immutable snapshot swap replaces the seqlock's retry loop.
- **Reuse when:** a value must be published to realtime readers rather than pulled. Check first whether a pulled snapshot is enough.
- **Notes:** the writer builds a new immutable snapshot and calls `ArcSwap::store`; readers call `load()` and keep the guard for the block. No retry loop is needed. Confirm the reader path does not allocate with `assert_no_alloc` in tests.

### Effect template method + generic wrapper (FX rack)
- **Where:** `om-engine` `fx/` (the `Effect` trait in `effect.rs`, the `FxUnit` wrapper in `unit.rs`, `FxRack` in `rack.rs`).
- **Why:** each algorithm only renders a fully wet signal; enable ramps, smoothed wet/dry, tempo smoothing, tail ring-out and idle bypass live once in the wrapper, so new effects stay small.
- **Reuse when:** adding an effect or any per-block processor that needs the same enable/mix/tail behaviour: implement `Effect` and declare its parameters as data.
- **Notes:** the trait's provided methods (`prepare`, `process`) call the required `render`. The wrapper is generic, so dispatch is static on the hot path. Buffers are sized in `prepare` (off the audio thread) and processed in fixed chunks with no allocation.

### Position-evaluated beat phase (FX beat lock)
- **Where:** `om-engine` `fx/beat_link.rs` (`BeatLink`, `BeatFollower`), `fx/cycle.rs` (`BeatCycle`), `deck/clock.rs` (`DeckClock`), `grid.rs` (`BeatGrid::segment_at`).
- **Why:** a phase published at 30 Hz is stale on arrival. The control thread publishes a constant-tempo piece of the grid instead, and the audio thread evaluates it at the frame the deck is sounding, so control jitter and block size add no error.
- **Reuse when:** an effect has a running phase: give it a `BeatCycle`, call `begin` once per `render` and `next_phase` once per sample. Use `Relock::Jump` when the effect smooths its own output (gate), `Relock::Glide` when the output follows the phase (flanger, phaser).
- **Notes:** `FxContext::beat` is `None` while the deck is stopped, has no grid or barely moves; the phase then runs on at the last tempo. A channel's rack follows its own deck; the master rack follows the sync leader while it plays, else the first playing deck with a grid, else none (`fx_routing.rs`). The piece is a seqlock copy, as for `LoopState`. `DeckClock` is only for the audio thread, after the decks have rendered the block: it carries the fractional source frame and source step the deck sounded. With key-lock on, both it and the control-side `position_frames` account for the stretcher's input and output latency and look the frame up in the played-frame history, so they agree across rates, loop wraps and seeks (the key-lock start pad is no longer left out).

### Name registry for effects
- **Where:** `om-engine` FX factory (`fx/factory.rs`, `FxFactory`)
- **Why:** rack layouts are lists of names, so effects are added by registering a constructor under a name without touching core; built-ins cannot be silently overridden.
- **Reuse when:** any user-extensible family of processors (sampler voices, analysis stages): register constructors by name, build from data.
- **Notes:** a `BTreeMap<String, Creator>` where `Creator` is a boxed closure returning `Box<dyn Effect>`; the eight built-ins are registered first. Built on the control thread; construction never happens on the audio thread.

### Data-driven presets
- **Where:** `om-engine` FX presets (`fx/presets.rs`: `builtin_presets`, `find_preset`, `apply_preset`)
- **Why:** presets are plain data applied through the same command path, so they can load from files.
- **Reuse when:** shipping starting points for any parameterised unit (EQ curves, mapping defaults).
- **Notes:** built-in presets are a static table. Loading user preset files from disk is not built yet.

### Generic worker pool (FIFO job queue + job handle)
- **Where:** `om-core` (`jobs.rs` `WorkerPool<J>`, `JobHandle`, `JobCtx`); `om-analysis` `AnalysisService` is built on it.
- **Why:** one place for the queue, the N worker threads, progress, cancel, wait, panic containment and join-on-drop, so a feature supplies only a job type and a handler.
- **Reuse when:** a set of independent jobs runs in the background, served FIFO by a fixed number of threads, and callers want status, progress, cancel or a completion callback. Do not use it for timers or periodic scans (WatchFolders stays a dedicated thread) or for work that is already persisted and paced by its own owner (PrepQueue feeds the pool-backed `AnalysisService`).
- **Notes:** `new(workers, name, handler)`; `submit(job)` returns a `JobHandle` (id, status Queued/Running/Done/Failed/Cancelled, progress 0..1, `cancel()`, `wait(timeout)`). The handler gets a `&JobCtx` and must poll `is_cancelled()`; a running job is never killed. A panic fails only its job (`Failed` with the message) and the worker carries on. `submit_with_listener` runs a panic-guarded callback on the worker once the job is final. `cancel_all()`, `queued_len()`, and `Drop` (cancel queued and running, then join) complete the API. Waiting is condvar-based; no polling loops in the pool.

### Background job service (worker threads + shared job handle)
- **Where:** `om-analysis` (`service.rs` `AnalysisService`, `job.rs` `AnalysisJob`, `job_runner.rs` the job body)
- **Why:** run slow work (decode + analysis) off the UI/audio threads with progress, cancellation and waiting, without callers owning threads.
- **Reuse when:** any long-running background task (library scan, stem precompute, export).
- **Stem service:** `om-stems` `StemService` is a `WorkerPool<StemRequest>` with one worker. Each job opens its own library connection (WAL) and never shares the owner thread's `Library`. The model gate checks what is on disk and never downloads, so a refused job does no network I/O.
- **Notes:** runs on the generic `WorkerPool` (see above); status, progress and cancellation come from its `JobHandle`, and `AnalysisJob` adds the results. `submit()` returns `Arc<AnalysisJob>`. Listeners run on the worker after the final status. `Drop` on the service cancels pending jobs and joins the worker threads. The job body is a plain function, so it is testable without threads.

### Content-addressed result cache
- **Where:** `om-analysis` cache (`result_cache.rs` `ResultCache` trait, `sqlite_cache.rs` `SqliteResultCache`)
- **Why:** analysis is expensive; results key on the SHA-256 of the audio bytes plus producer id and version, so renames and moves keep results and bumping a version invalidates old rows.
- **Reuse when:** caching anything derived from file content (waveforms, stems, artwork thumbnails).
- **Notes:** the cache is a trait with a `rusqlite` implementation. Tests use `Connection::open_in_memory()`. Payloads are JSON strings owned by each analyser.

### Estimator + analyser wrapper + engine adapter
- **Where:** `om-analysis` (pure estimator modules such as `bpm`, `key`, `structure` and `vocal_activity`, the `Analyzer` implementations, and `AnalysedBeatGrid` in `beat_grid.rs`, which implements `om-engine`'s `BeatGrid`)
- **Why:** algorithms stay testable without the service; the cached payload is plain data; the engine sees an immutable snapshot through its trait, so the engine never depends on analysis (`om-analysis` depends on `om-engine`).
- **Reuse when:** every analysis feature (key, waveform, structure, stems): pure estimator, then the wrapper, then an adapter for the consumer's trait.

### Optional auxiliary clip with source-aware cache reuse
- **Where:** `om-analysis` (`AnalysisInput` with `vocal_stem_id`, `ClipSource::vocal_stem_id`/`load_vocal_stem`, `Analyzer::analyze_with_input`/`cached_result_usable`) and `om-ui` `LibraryServices`'s prep source factory
- **Why:** an analyser can improve when a separated stem exists, without making every analysis depend on stems or letting a cached full-mix fallback mask the better stem result when it arrives later.
- **Reuse when:** an analyser has a cheap fallback path and a source-dependent better path whose cache row must upgrade but never downgrade. The source reports a stable stem identity first, the job runner decodes the auxiliary clip only for analysers that ask and enforces its alignment contract, and the analyser compares the identity recorded in its payload with the current one so upgrades happen and a failed stem converges.

### Opt-in streaming analyser
- **Where:** `om-analysis` (`clip_stream.rs` `ClipStream`, `ClipSource::open_mix_stream`, `Analyzer::begin_stream` -> `StreamingAnalysis`, fed by `job_runner.rs`)
- **Why:** a long file need not be held in memory by an analyser that only keeps per-frame summaries.
- **Reuse when:** an analyser's state grows with frames, not samples. Keep whole-clip and streamed paths one implementation so their payloads cannot differ.

### Pyramid of levels (multi-resolution data)
- **Where:** `om-analysis` waveform data (`waveform_data.rs`, `WaveformData` with levels built by `WaveformPoint::merge`, the same rule the strip columns use)
- **Why:** zoomed and overview views read pre-reduced data instead of scanning samples per paint.
- **Reuse when:** any per-time data drawn at many zooms (energy, stems, spectrogram).
- **Notes:** coarser levels are built by merging the finer points: min and max, and RMS as the square root of the mean of squares. Keep merge rules associative.

### Licence-gated, verified download
- **Where:** `om-stems` (`manifest.rs` model manifest, `weights.rs` `Downloader` trait with the URL implementation)
- **Why:** third-party weights/assets are fetched only after the user accepts their licence and only installed if the SHA-256 matches the manifest.
- **Reuse when:** any large optional asset not shipped in the repo (models, sample packs, skins from a catalogue).
- **Notes:** a `Downloader` trait with a URL implementation. Run it off the UI thread. Manifests are JSON so users can point at mirrors. Tests use `file://` URLs, no network.

### Streamed pipeline around a swappable network
- **Where:** `om-stems` (`pipeline.rs` `HtDemucsPipeline` over the `StemInference` trait, `resample.rs`, `spectral.rs`; the ONNX network is `onnx.rs`, feature `onnx`)
- **Why:** everything except the neural network (resampling, segmenting, overlap-add, normalisation, STFT) is plain Rust that tests drive with a fake network that splits the signal exactly; ONNX Runtime stays optional.
- **Reuse when:** any model that works on fixed-size windows of a long signal (other separators, denoisers, beat or key networks).
- **Notes:** a `StereoSource` is pulled and a `StemSink` is pushed in chunks, so memory is a few segments whatever the track length. Output length equals input length. Cancellation and progress go through `AnalysisContext`, checked once per segment. The model's tensor names and shapes are explicit data (`ModelContract`, carried in the manifest), not code. `om-stems` keeps `forbid(unsafe_code)`: `ort`'s API is safe.

### Analyzer registry (extension point)
- **Where:** `om-analysis` (`analyzer.rs` `Analyzer` trait, `registry.rs` `AnalyzerRegistry`)
- **Why:** built-in and plugin analysers are looked up by id.
- **Reuse when:** adding any analysis feature; register an analyser, do not special-case it in the service.
- **Notes:** `analyze(&self)` may run concurrently. The registry hands out `Arc<dyn Analyzer + Send + Sync>`, so removal during a running job is safe.

### Safe wrapper over a native library (pimpl replacement)
- **Where:** `om-stretch` (`rubberband.rs` `RubberBandStretcher` behind the `Stretcher` trait, FFI calls in `ffi.rs`; see `openmixer-workbench/docs/spikes/DECISIONS.md`)
- **Why:** keeps the dependency's raw types out of the engine's public API and states the real-time contract in one place.
- **Reuse when:** wrapping any external DSP or codec library (ONNX Runtime via `ort` is the Rust path for stems).
- **Notes:** the struct owns the native handle and frees it in `Drop`; a private module replaces the pimpl. `prepare()` allocates (control thread); other calls are audio-thread and allocation-free. Only the wrapper's module may contain `unsafe` (a per-module `allow`), each block with a `// SAFETY:` line, and the load/teardown path is leak-checked.

### Stem cache (atomic directory entries, LRU by mtime)
- **Where:** `om-stems` (`cache.rs` `StemCache`, `StemCacheSink`, `StemKey`; `wav.rs` streaming 16-bit WAV). The index is `om-library` `track_stems` (migration 8, `TrackStemsDao`).
- **Why:** a separation is large and slow. An entry is one directory `<hash>-<sep>-v<n>/` with four WAVs and `meta.json`. It is streamed into `.tmp-*` and renamed into place only when complete, so a cancel, an error or a crash leaves nothing a lookup can see (`open` removes `.tmp-*`). `Drop` of an unfinished sink removes its directory, which also covers panics.
- **Reuse when:** any derived per-file artefact that is large and keyed by content: waveforms on disk, artwork thumbnails, analysis caches.
- **Notes:** the directory is the source of truth; the library row is an index that `StemService` keeps in step (`forget_track`, `reconcile`, and the cap's eviction delete rows with their directories). Deleting a track must call `StemService::forget_track` first: SQLite cascades the rows but cannot remove directories. A hit touches `meta.json`, and `evict_lru` removes the least recently touched entries first. Key changes (content hash, separator id or version) are misses. Single process per cache root.

### Model installer (licence answer gates the download)
- **Where:** `om-stems` `ModelInstaller` (`model.rs`) over `WeightManager` (`weights.rs`); the app's `StemsHost` (`crates/openmixer/src/stems_host.rs`) and the `StemHost` trait in `om-ui` (`stems.rs`).
- **Why:** a model download is the only network I/O in stems. The user's answer to the licence dialog is an argument to the install job, so a declined answer fails at the licence step before any byte is fetched.
- **Reuse when:** any optional model or asset the app downloads on the user's behalf.
- **Notes:** the worker owns the downloading `WeightManager`; state reads use a second manager with a refusing downloader, so polling the state cannot start a transfer. The UI never names `om-stems` types: it talks to `StemHost`, which the app implements. Tests count downloader calls.

### Wider frame ring with a stride published by the producer
- **Where:** `om-engine` deck decoder (`deck/decoder.rs`), `Playback` (`deck/playback.rs`), `LoopPrefetch` (`deck/prefetch.rs`), stems in `deck/stems.rs`.
- **Why:** stem mode needs eight floats per source frame through the same SPSC ring that carries two in plain mode, without a second ring, a second interpolator or a second time-stretcher. The mix to stereo happens where frames are pulled, so everything downstream stays stereo.
- **Reuse when:** a consumer must change its element width on a live stream (multichannel sources, per-stem or per-mic data).
- **Notes:** the producer stores the stride before the ack sequence number and the consumer adopts it only when it drains the stale ring, so a ring never mixes strides. A hand-over that changes the sources bumps the epoch under the same lock that publishes them, and the producer holds production until it has acknowledged that epoch. The ring is allocated for the widest stride and the producer limits depth to the same frame count in both modes. Control values (gains, mutes, filters) are atomics read once per block; smoothers live on the audio side.

### Position-indexed segment window
- **Where:** `om-engine` live stems: `deck/stem_window.rs` (`StemWindow`, `SegmentWriter`, `PinnedSegment`, `StemWake`), `deck/stem_window/grid.rs` (`SegmentGrid`), `deck/live_stems.rs` (`LiveStemReader`, `MixSource`) with `live_stems/cursor.rs` and `live_stems/mixture.rs`. Design: `openmixer-workbench/docs/spikes/realtime-stems-design.md`.
- **Why:** a background worker computes fixed, overlapping segments of a track in any order while the deck's decoder thread reads frames by position, in either direction, without locks, allocation or `unsafe`, and without an audible switch when audio arrives or runs out.
- **Reuse when:** results computed per fixed window of a track (separation, denoising, beat or key networks) must be read at arbitrary positions while they are still being computed.
- **Notes:**
  - The grid is anchored at frame 0 (segment c covers model frames `[cH, cH + N)`, mapped to file frames by exact rational scaling), so a back-jump reuses segments. At most two segments overlap a frame.
  - K slots of `AtomicF32` cells, each with a tag (segment, generation) and a pin count, follow the hazard protocol of `LoopPrefetch`. The single writer takes the unpinned slot farthest from the decoder's published want frame (an old copy of the segment or an empty slot first, behind the direction of travel on a tie), stores WRITING (SeqCst), re-checks the pin and backs off if a reader pinned it, writes, then publishes the tag and bumps `version`. A reader pins, re-loads the tag and treats a mismatch as missing; it never retries or waits.
  - Raw segments are combined at read time with the offline triangular weights, so a stretch read with both neighbours present equals the offline overlap-add. On entering an overlap a reader stream freezes which segments it uses; a segment arriving mid-region is not blended in.
  - Every other change is a linear crossfade of X frames. The reader keeps weights over a few compositions (fallback, one segment, a pair) and moves them toward a target, draining first the composition whose audio ends soonest; a lone segment starts fading out X frames before its last frame. Each weight changes by at most 1/X per frame (plus the pair's own slope), which tests check with a test-only trace.
  - Missing audio is a defined fallback (a quarter of the mix per bus) and the last bus is the residual of the mix the reader decoded itself, so the buses sum to the file whatever the window holds.
  - Each contiguous run of reads (the ring, a loop prefetch) keeps its own crossfade state, matched by position, so interleaved runs do not disturb each other.
  - The decoder publishes want frame, reposition count, direction and rate; `StemWake::notify` wakes the worker without a lock, and a lost wake-up costs one wait timeout.
  - Deck integration (`deck/decoder.rs`, `deck/decoder/live.rs`): the decoder, not the reader, publishes the want frame, always the ring's read head (never a loop prefetch read), so the worker keeps the segments the ring stream uses. In fallback it keeps at most `max(8192, 8192 * rate)` frames in the ring; once a ring chunk is separated (or the head is in a body region) it may fill up to one crossfade before the window's ready horizon. A loop prefetch slot filled with fallback is refilled when `StemWindow::version` moves and a new segment covers it, and the audio thread moves to the refilled slot on its next wrap.

### Deadline-first worker over position windows (live stems worker/window protocol)
- **Where:** `om-stems` `live/` (`LiveStemService` in `mod.rs`, `worker.rs`, `scheduler.rs`, `watch.rs`, `output.rs`, test doubles in `testing.rs`); the window side in `om-engine` (`StemWindow::publish_hold`, `begin_write_keeping`, `close`; `Deck::load_live_stems`). Tests: `om-stems/tests/live.rs`. Design: `openmixer-workbench/docs/spikes/realtime-stems-design.md`.
- **Why:** one inference session serves every live deck, always on the segment some reader needs soonest, while the decoder and audio threads never wait on it or see it: they only talk to their window.
- **Reuse when:** a slow background computation per fixed window of a track feeds several real-time readers that jump around (other per-segment networks, analysis computed on demand).
- **Notes:**
  - The whole protocol is on the window. The decoder publishes its want (frame, reposition count, direction, rate) and, while a loop is active, the hold: the segments its prefetch slot plays, which the want (the ring head, past the loop) cannot name. A deck that loads another track, attaches another window or is dropped closes its window; the worker treats a closed window as unregistered. One `StemWake` per worker wakes both the worker and the watcher.
  - Planning is pure arithmetic over a `DeckView` (`scheduler.rs`): the hold first, then the segments the reader is in, then segments from the first one the reader can still enter when a run started now ends (predicted from the measured run time plus a margin, at the published rate), in the direction of travel, up to slots - 1. An overlap freezes its composition on entry, so a segment that arrives after the reader passed its overlap is useless.
  - Across decks the worker takes the missing segment with the earliest deadline (frames until the reader needs it, over rate times file rate); a tie goes to the deck that repositioned first. It writes with `begin_write_keeping`, so a write never evicts a segment the deck's plan keeps, and a plan keeps at most slots - 1, so a slot is always free.
  - Stale runs: a watcher thread wakes with the decoders and stops a run that went stale through `RunStop` (`ort`'s `RunOptions::terminate`), under the worker's flight lock and only if the run id still matches, so a stop never lands on the next run. A run that finishes anyway is written only if it is still useful at that moment.
  - Degrading: the network is built on the worker thread inside `catch_unwind`; a failure leaves the service `Unavailable` and `register` refuses. A failing segment is retried `max_retries` times and then left to the reader's fallback. The worker allocates per deck at registration and reuses its buffers from segment to segment.
  - Testing: `ControlledInference` (Gate releases runs one at a time; Delay acts as a network of fixed latency; runs can be stopped or made to fail) over a `MemorySource` makes the schedule deterministic at window level; real decks measure the seek-to-stems gap (M1).

### Measured tier choice with a hysteresis monitor (live stem tiers)
- **Where:** `om-stems` `live/` (`bench.rs` measures, `tier.rs` `select_tier` and `offered_tiers` decide, `downgrade.rs` `DowngradeMonitor` watches at run time; tiers in `catalog.rs`, results cached in `bench_cache.rs`). Tests: unit tables in each module, `om-stems/tests/live_tiers.rs`.
- **Why:** pick the best quality a machine can sustain from a short measurement, and step down later without flapping when the start-up number was optimistic.
- **Reuse when:** any optional heavy computation with quality levels and a real-time budget (other networks, analysis depth).
- **Notes:** measuring and deciding are split: the decision is a pure function of results and a policy struct (table-tested, no clock), and the monitor is a plain state machine fed observations by its caller (no thread, no clock). Hysteresis is a band (the streak grows above one threshold, restarts only below a lower one, holds between) plus a settle count after each step; it never steps back up within a session. Policy numbers are placeholders until measured (design Task 8).

### Forward-only migration list
- **Where:** `om-library` migrations (`migrations.rs`)
- **Why:** the schema evolves by appending numbered migrations; each runs in its own transaction and is recorded in `schema_version`.
- **Reuse when:** any later subsystem needs library tables (search index, history, plugin tables): append a migration with the next version.
- **Notes:** the Rust version starts a fresh database (no migration from older schemas). A database newer than the list is refused. Never edit a shipped migration. Steps are checked by their own version, not only by the highest applied version: an FTS5 step skipped on a SQLite build without FTS5 does not block later non-FTS5 steps, and is applied later when an FTS5 build opens the database. The open path passes its FTS5 detection into migration so code and tests use one decision. Before upgrading a file library that already has a schema, the open path copies it with `VACUUM INTO` to `<file>.v<current>.bak` (keeping two); the applied check runs inside the write transaction; schema 14 records imported BPM/key flags and schema 15 adds `COLLATE NOCASE` sort indexes. A `<file>.lock` beside the library and beside `preferences.json` keeps a second app copy out.

### DAO per entity over an RAII transaction
- **Where:** `om-library` (`track_dao.rs` `TrackDao<'a>`, `cue_dao.rs` `CueDao<'a>`, `playlist_dao.rs`)
- **Why:** keeps SQL out of callers; `rusqlite::Transaction` rolls back on drop, and `savepoint()` nests, so DAO calls compose and roll back together.
- **Reuse when:** adding a table: add a DAO that borrows `&Connection` (or `&mut Transaction`) and returns plain value records.
- **Notes:** one writer thread owns the write connection; the UI opens its own read-only connection (WAL). Dense `position` columns keep ordered child sets.

### Metadata reader registry (extension point)
- **Where:** `om-library` ingest (`metadata.rs` `MetadataReader` trait and `MetadataReaderRegistry`, with the built-in `lofty` reader)
- **Why:** tag formats vary; ingest asks the registry for the reader owning a file's extension, so new readers need no ingest change.
- **Reuse when:** adding a tag source or a new supported file type: implement the `MetadataReader` trait and register it. Later registrations win per extension.
- **Notes:** the registry decides which files are scanned at all. Ingest state (mtime, size, missing) lives in its own table, so the track record stays a pure value.

### Background rescan with injectable clock
- **Where:** `om-library` watch folders (`watch_folders.rs` `WatchFolders`)
- **Why:** a worker thread owns its own database connection and rescans after a trailing debounce quiet window of OS filesystem events (via an injectable `WatchBackend`), with interval polling as fallback and slow reconciliation; tests drive time with a fake clock and fake backend instead of real event timing.
- **Reuse when:** any periodic background task over the library (import refresh, analysis queue feeding).
- **Notes:** `Clock` is a type alias for a closure returning monotonic milliseconds (`Arc<dyn Fn() -> i64>`). The default is the system clock; tests inject a fixed one. Backend setup/recursive watches run off the control thread; any watcher failure clears `events_active` and falls back to polling. The worker thread owns its own connection (WAL). `Drop` on the watcher signals the worker to stop, detaches the OS watcher worker (so large/network recursive watches do not stall shutdown), and joins the scan thread.

### Search field registry + compile-to-SQL (extension point)
- **Where:** `om-library` search (`search_fields.rs` `SearchFieldRegistry`, `search_compiler.rs`, `search_parser.rs`; `proptest` covers the parser)
- **Why:** a query string parses to generic filter terms; each registered field turns its term into SQL text made of code-constant names and `?` placeholders, with user values only in the bound parameters.
- **Reuse when:** adding a filterable or sortable attribute: register a field with the search engine.
- **Notes:** functions return `Result<SqlFragment, LibraryError>` (thiserror, through the crate's `Result` alias), so a bad field or value fails rather than returning "no results". Custom compile functions must never splice user text into the SQL string. Text match is LIKE-contains with escaped wildcards.

### Importer registry + parse/merge split (extension point)
- **Where:** `om-library` import (`library_importer.rs` `LibraryImporterRegistry`, `import_source.rs` `ImportSource`, `itunes_importer.rs`, `rekordbox_importer.rs`, `traktor_importer.rs`, `virtualdj_importer.rs`, `serato_importer.rs`, `engine_importer.rs`, `import_merge.rs`, `import_writer.rs`)
- **Why:** importers only turn a foreign library into a neutral `ImportedLibrary` (no database code); one writer merges any importer's output in a single transaction, so every format gets the same dedupe and rollback behaviour.
- **Reuse when:** adding another library format (register an importer) or another bulk write that must be all-or-nothing and re-runnable.
- **Notes:** merge policy (local data wins, imports fill gaps) is documented in the merge module. Re-import is idempotent. A failed lookup aborts the import rather than counting as "new". `recognises` and `parse` take an `ImportSource`: the chosen file or folder, plus `xml()`, which sniffs the start of the file and parses the document at most once, on first use. A format that is not XML checks `path()` and never triggers the parse. When no importer takes the source, `into_error()` reports its read or XML error before "not recognised".

### Imported beat grids and track colours
- **Where:** `om-library` (`import_model.rs`, `import_grid.rs`, `import_merge.rs`, `import_writer.rs`, `track_record.rs`, `track_dao.rs`, migration 9 in `migrations.rs`), `om-analysis` (`BeatGridModel::from_tempo_markers`), `om-ui` (`library/services.rs`, `library/hub.rs`), `om-ui-tauri` (`library.rs`, `web/src/lib/library/`)
- **Why:** imported grids and colours must survive rescans and re-imports, and an imported grid must remain usable without the analysis cache.
- **Reuse when:** storing other library-owned data that automatic analysis may only fill when absent.
- **Notes:** importers produce an importer-neutral grid in seconds (`ImportedBeatGrid`); the writer converts it to the frame-based `BeatGridModel` at the track's sample rate (validated finite 8 kHz to 384 kHz, 0 unknown falls back to 44100, out-of-range refused) and stores it as JSON in `tracks.beat_grid`, marked manual. An imported grid that cannot be built is counted in `ImportReport::errors` with the track path instead of being dropped silently. Track colour is an opaque ARGB value in `tracks.colour_argb` (0 = none; any source alpha is replaced by `0xFF`). **Precedence decision:** a stored library grid wins over automatic analysis: `analysis_for`, `has_beat_grid` and `phrase_for` read it before the cached analysed grid, and `apply_prep_results` keeps its BPM while still writing key. Analysis still runs for waveform/key/structure. **BPM rule:** `tracks.bpm` follows the grid actually persisted on the row (writer, insert, `set_colour_and_grid`, merge and scan refresh); `update()` does not write grid columns, so it derives BPM only from the stored grid, else the incoming BPM. Narrow analysis writers write the stored grid BPM even when BPM is NULL or inconsistent, repairing the row. A source's separate BPM tag only fills a row without a usable grid. `TrackAnalysis::analysed` treats a valid stored grid as satisfying tempo once a waveform exists, so imported-grid tracks are not re-queued for tempo alone; a missing waveform still triggers analysis, and prep-queue discovery selects tracks with no BPM or a stored grid and no queue row. Import merge fills colour and grid only when the local row has none (local data wins). Migration 9 adds both columns with defaults, so schema-8 databases open unchanged.

### Following a replaced beat grid
- **Where:** `om-analysis` (`grid_follow.rs`, `sqlite_cache.rs` `PREVIOUS_BPM_ID`), `om-library` (`cue_follow.rs`), `om-ui` (`library/services/grid_reanalysis.rs`, `LibraryEvent::CuesMoved`)
- **Why:** saved positions are audio frames, so a new grid must move only what was anchored to the old one, and the cache otherwise drops the old grid when it stores the new one.
- **Reuse when:** an analyser version changes something user data was placed against.
- **Notes:** keep the replaced result under a second cache id, apply the move on the owner thread when the new result lands, in one library transaction, then record a marker so it runs once. The rule is idempotent, so a crash between the two is safe.

### Two-phase library import with owner-granted writes
- **Where:** `om-ui` library services (`library/import_job.rs`, `library/services.rs`)
- **Why:** large foreign-library reads must not block the 30 Hz control loop, but the atomic merge must coordinate with writes from that loop.
- **Reuse when:** a long import can be parsed independently, then committed through a connection owned by another thread.
- **Notes:** one worker reads through its own connection while the control thread continues normally. At the write boundary the owner pauses scan starts under the watcher's state mutex and waits for an active pass to finish. It then holds watched-folder edits, defers replayable owner writes and makes other edits fail fast. On completion it restores writes and resumes the watcher, preserving any queued scan. Keep the merge in one transaction so errors roll it back as a unit.

### Owner-thread pump over a background service (PrepQueue)
- **Where:** `om-library` prep queue (`prep_queue.rs` `PrepQueue` with `pump()`, `prep_queue_dao.rs`)
- **Why:** analysis workers must not touch the database connection, so their listeners only copy the final job snapshot into a mutex-guarded inbox (or send it over a channel); the thread that owns the connection calls `pump()` to apply results, update rows, notify observers and submit more.
- **Reuse when:** a persisted queue feeds the analysis service or another worker pool and results must land in the database.
- **Notes:** at most `max_in_flight` jobs sit in the service, so priority and order stay editable. Progress is read from the job on `list()` rather than written to the database. `rusqlite::Connection` is `Send` but not shared, so only the owner thread uses it.

### Data-driven main layout + named slots (extension point)
- **Where:** `om-ui` layout (`main_layout.rs`, `compute_layout`)
- **Why:** the window is a list of rows of cells, each a deck index or a named slot; `compute_layout` turns it into rectangles without any UI objects, so a different arrangement is a data change.
- **Reuse when:** adding a panel (mixer, library, a plugin view): name a slot in the spec and fill it through the layout API. Empty slots show a placeholder.
- **Notes:** the layout function is pure and unit-tested. Decks the engine lacks are skipped.

### Mixer widgets: binding + descriptor-built FX controls
- **Where:** `om-ui` (`binding.rs`, `widgets/mixer.rs`, `widgets/fx_panel.rs`, `meter.rs`); drawn by the web front end
- **Why:** widgets read snapshots and send commands; they never write engine state directly. FX controls are built from parameter descriptors, so a new effect gets controls with no UI code.
- **Reuse when:** adding a control surface for another engine object, or another meter.
- **Notes:** the meter ballistics are a plain struct (peak, release, hold, clip latch, dt-based) with no drawing code, so tests use synthetic levels. Thresholds and colours are theme tokens.

### Library services composition
- **Where:** `om-ui` `library/` (`services.rs` `LibraryServices`, `track_source.rs`, `track_loader.rs`)
- **Why:** one place owns start-up and shutdown order (library writer, result cache, analysis service, prep queue, watch folders). Rust drops struct fields in declaration order (first declared, first dropped), so declare the fields in reverse start-up order to tear down in reverse. Local variables are the opposite (see the composition root entry).
- **Reuse when:** a view needs track rows (implement a row-source trait with `count()` and `fetch(offset, limit)`), a new sidebar node, or another load gesture (send a load command).
- **Notes:** the UI thread owns the library connection and the prep queue (a timer calls `pump()`). Watch folders have their own thread and connection and only bump an atomic counter. Widgets never open databases.

### Widgets send commands only (DeckBinding, MixerBinding)
- **Where:** `om-ui` `widgets/` and `binding.rs`; models for the web front end's controls
- **Why:** the `om-ui` widget bindings send a `Command::Param` (a `ParamId` built from the typed enums, never a string) through the router's `CommandSink`; the Tauri production window instead sends `(id, value)` from the front end to `dispatch_control`, which parses the id once with `ParamId` and dispatches it on the main thread. Reads come from a pulled `EngineSnapshot`. MIDI mappings use the string façade for the same ids.
- **Reuse when:** any new control surface. Tests build the binding with `new` (the string recording rig) or with a recording `CommandSink` in `sink`, and assert both the write and the engine's resulting state.
- **Notes:** toggles send the opposite of the engine state and mirror it back when the snapshot changes.

### Preferences model + applier
- **Where:** `om-ui` (`preferences.rs` model, `preferences_applier.rs` applier, `settings.rs` pages) and `openmixer` (`app_targets.rs` implements the targets)
- **Why:** one plain, versioned, serde-loaded model; subsystems sit behind a targets trait so the applier is tested with mocks and pushes only the sections that changed.
- **Reuse when:** adding a setting (a field with a default in the model, plus a target method if a subsystem must react) or a settings tab.
- **Notes:** target methods must be idempotent. The audio section talks to a settings-model trait; tests use a fake that opens no device. Watch folders live in the library database, not in the preferences.

### Device-free composition
- **Where:** `crates/openmixer` (`composition.rs`, `AppComposition`, the composition root)
- **Why:** engine, command routing, MIDI mapper, preferences, library and views are wired once, so the UI gate tests the same wiring the app ships.
- **Reuse when:** adding any window-level wiring: put it in the composition function; the real binary and the test rig only swap in the audio device.
- **Notes:** the composition root is the only place that holds concrete types and `Box<dyn ...>` objects. Local variables in the composition function drop in reverse declaration order, so declare objects that others reference before them; they then drop after those references (struct fields work the other way, see Library services composition).

### UI gate: rig + scripted operator
- **Where:** `crates/openmixer/tests/ui_gate.rs`
- **Why:** the soak drives the engine directly; the gate proves the wiring by using the widgets' own paths and then asserting the widget and the engine agree.
- **Reuse when:** a new panel needs end-to-end coverage: add its actions to the scripted scenario and count them, so the gate fails if an area is never exercised.
- **Notes:** the gate uses the same composition root as the binary, so window wiring is never duplicated in the rig. Runs: `cargo test -p openmixer --test ui_gate` (about 8 s), `-- --ignored` (10 minutes), and `openmixer --smoke` for the window.

### Typed error enums per crate, AppError at the composition root
- **Where:** each crate's error type, next to the code that fails: `om-core` (`ParamError`, `CommandError`), `om-audio` (`AudioError`), `om-controllers` (`MidiError`, `TraceError`, `HidError`), `om-library` (`LibraryError`, `ImportError`), `om-analysis` (`RegistryError`, `CacheError`), `om-engine` (`SourceError`), `om-stretch` (`StretchError`), `om-stems` (`ManifestError`, `WeightError`, `StemError`), `om-plugins` (`PluginError`), `om-ui` (`SettingsError`, `LoadError`, `LayoutError`, `PreferencesError`, `ThemeError`), and `openmixer/src/error.rs` (`AppError`).
- **Why:** callers match on causes instead of strings, and status lines show the `Display` text of the enum. A `String` error loses the cause and cannot be matched.
- **Reuse when:** a function can fail. Return a `thiserror` enum from the crate, never `Result<_, String>`. The composition root converts subsystem errors into `AppError` with `#[from]`, so `?` works across the composition.
- **Notes:** subsystem variants use `#[error(transparent)]`, so their text reaches the status line unchanged. `AppError` also carries composition-only failures (for example no audio device open, or a device restore that failed). The binary does not use `anyhow`. A failed lookup is an error, never a "not found" default (see the importer entry).

### Poison-recovering locks (LockExt)
- **Where:** `om-core` (`sync.rs`, the `LockExt::lock_unpoisoned` trait), used by `router.rs` and `jobs.rs`.
- **Why:** a panic while holding a `Mutex` poisons it. The values these locks guard stay structurally valid across such a panic, so callers take the guard instead of turning one panic into a second.
- **Reuse when:** any control-thread `Mutex` in this workspace. Use `lock_unpoisoned()` rather than `lock().unwrap()`.
- **Notes:** the panicking thread still fails its own work. Only the lock is recovered. The audio path takes no locks at all, so this trait is not for it.

### Services container and MidiHost (typed optional services)
- **Where:** `openmixer/src/composition.rs` (`Services`, with typed `Option<..>` fields for the library and MIDI services; `Services::midi_host()` returns `Option<&dyn MidiHost>`). `om-ui/src/settings/midi.rs` (the `MidiHost` trait). `openmixer/src/midi.rs` (`MidiService`, which implements `MidiHost`).
- **Why:** the settings page, the preferences applier and the composition reach a service through one `&self` trait. A typed `Option` shows which services are attached, so there is no string-keyed hook and no second copy of the MIDI control path.
- **Reuse when:** a settings page or a preference section must drive a service. Add a method to the owning host trait (take `&self` and lock inside the service), and an `Option<Arc<..>>` field in `Services` when the service attaches on demand.
- **Notes:** methods take `&self` because the MIDI threads share the service. Preference targets must be idempotent, since the applier may push a section twice.

### Pure ramp plan with a control-tick runner (stem transitions)
- **Where:** `om-automix/src/stem_fade.rs`. `StemFade` and `StemFadePlan` are values; `StemFadeRunner` is the only part that sends.
- **Why:** a transition is a function of the beat position. Values come from `value_at(beat)`, so repeating a tick sends the same numbers, and a fade always ends on exactly `to` (the end is tested with `>=`, not with a `t` that may round to 0.9999). Tests run the plan over simulated 30 Hz ticks with a mock sink, with no audio.
- **Reuse when:** a control-side ramp must reach the engine as `Command::Param` (automix, macros, a fade-out on stop). Keep the curve and the window in the plan and pass only the beat to the runner; do not keep a timer in the ramp.
- **Notes:** a `Mute` fade and any zero-length fade are steps. `restore_values` is the first `from` per id, and a cancel restores only the fades that started. A fade whose deck has no stems is reported once and then ignored. A backwards beat jump (seek) re-sends the overlapped fades at the new position.

### Beat-driven plan with an idempotent control-tick controller (automix)
- **Where:** `om-automix/src/plan.rs`, `planner.rs`, `moves.rs`, `controller/`. The app side is `openmixer/src/automix_service.rs`.
- **Why:** a transition is a value (`TransitionPlan`: steps with `at_beat`, `length_beats`, `from`, `to`, `curve`) and the controller only asks it for `values_at(beat)`, sending what changed. A stalled control clock therefore jumps to the right value instead of replaying ticks, and the last tick lands every control exactly on `to`. The planner is deterministic and pure; the controller sees the engine only through `EngineSnapshot`, `CommandSink` and a small `AutomixHost` trait, so a fake host, a fake sink and simulated snapshots test every state and cancel path without audio.
- **Reuse when:** something on the control side must move several controls over musical time (macros, scripted fades). Keep the schedule in the plan, take the position from the snapshot, and detect the user by comparing the snapshot with the value last sent (plus an explicit notice from the binding layer), never by owning the control.
- **Notes:** the user always wins: a moved control cancels the plan and is never set back. The watch keeps the last two sent values, but forgives the older one for one tick only, so a user returning a control to its previous value is still seen. The host (library, track loader) is not `Send`, so the control thread builds it from a factory.

### Recipe table with declared needs and fallbacks (automix)
- **Where:** `om-automix/src/recipe.rs` (table and `select`), `moves.rs` (one arm per `MoveSpec`).
- **Why:** a hand-over is data: what it needs, its moves in order and what it falls back to, so choosing one is separate from building it and every fallback has a reason.
- **Reuse when:** adding a strategy. Add a recipe (and a `MoveSpec` only for a new move); do not branch on the style in the planner.

### Settings page model with an apply callback (automix)
- **Where:** `om-ui::settings::automix` (`AutomixSettingsPage` over `Preferences`, `AutomixControl` trait), implemented by `openmixer::automix_settings::AppAutomixSettings`
- **Why:** each edit is stored, saved once and pushed into the running service, and the page's logic runs headless.
- **Reuse when:** a settings page must change a running subsystem live.
- **Notes:** the page returns `Ok(changed)`; a change calls `apply` once; a failed push keeps the stored value and reports the error. The window's start-up path calls the same `apply_automix_prefs`, so the two cannot disagree.

### Config and queue settings handed to the runner (automix)
- **Where:** `openmixer::automix_service` (`AutomixShared::update_config` writes a pending `AutomixConfig`, applied by `AutomixRunner::step`), `openmixer::automix_queue::SharedQueueSettings` (read by `AppAutomixHost::next_track` before each pick)
- **Why:** the Automix page changes settings from the window thread while the runner owns the controller; no lock is held across a tick.
- **Reuse when:** a setting must change a running controller or host without a restart.
- **Notes:** the runner applies a pending config on its next step; a running plan keeps the length and gap it was planned with.

### Published text feed (search publish)
- **Where:** `om-ui::library::SearchFeed` (`Arc<Mutex<String>>`), written by `LibraryBrowser` on every search change, read by `LibraryQueue` for `QueueSource::CurrentSearch`
- **Why:** one component publishes what the user sees; another reads it when it needs it, without the browser knowing about the queue.
- **Reuse when:** a second view needs a value the first one owns, and a stale copy would be wrong.
- **Notes:** the feed holds the typed text, which can run ahead of the query the browser has applied.

### Plain-command ring with a retire ring (sampler)
- **Where:** `om-engine/src/sampler/` (`SamplerControl`, `SamplerAudio`), the same shape as `StageInsert`/`StageChain`.
- **Why:** the audio thread must not allocate, lock, block or drop. Control sends plain `SamplerCmd`s on an `rtrb` ring; the only heap thing that crosses is an `Arc<Sample>`, and what the audio thread releases (a replaced sample, a finished voice's clone) goes back on a second ring for the control side to drop. A full ring drops a trigger and counts it instead of blocking. Continuous values (gain, pitch, mode) are latest-wins atomics, not commands, so they cannot be lost.
- **Reuse when:** the audio thread needs to own or release shared heap data. If the retire ring is full, park the value (a per-voice `limbo` slot) so the owner stays reusable and retry next block; stall the command queue (`peek`) rather than reorder it. The control thread must call `reclaim` on its tick (`DjEngine::update_control`), but the audio side must not depend on it: a finished voice holding the pad's current sample only decrements the count (the pad keeps the last reference).
- **Latest-wins flags beside the ring:** a lost command must not strand a voice. `held[pad]` (set before a trigger is queued, cleared before a release) is polled each block to end gate voices. Loop pads latch (second trigger stops); release never ends a loop.
- **Notes:** `Arc` clones on trigger are an atomic increment, not an allocation. Voices that must outlive a stolen or replaced slot get spare slots so a fade-out never needs the slot of the voice that replaces it.

### Device input fanned into rings, with a control-side worker (DVS)
- **Where:** `om-audio/src/input.rs` (`open_input`), `om-dvs` (`DvsInput`), `om-engine/src/dvs.rs` (`DvsThruTap`, `DvsLink`), `openmixer/src/dvs_service.rs`.
- **Why:** the capture callback only pushes into preallocated rings, one for the decoder thread and one for the output audio thread. The worker opens the device, decides, and sends ordinary control ids; status returns to the engine snapshot through atomics. A service that drives a deck's tempo marks it externally clocked (`Deck::set_externally_clocked`) so sync neither steers it nor reads its moves as the DJ's.
- **Reuse when:** adding another live input (microphone, line-in). Inject the opener so tests run without hardware.

### Blocking media worker that follows the snapshot (video)
- **Where:** `openmixer/src/video_service.rs` (`VideoService`, worker) and `video_service/renderer.rs` (`Renderer`), over `om-video`.
- **Why:** decoding can block for seconds, so it cannot share the control loop. The worker reads deck positions and the crossfader from the engine snapshot, renders at its own rate and publishes status atomics (`VideoLink`) and the latest frame.
- **Reuse when:** an output follows the mix but may block (lighting, visuals). Keep the blocking part thread-free so tests step it, and inject the inputs.
- **Notes:** settings changes bump a revision that wakes the worker; stop is bounded and detaches a thread stuck in a read.

### Switchable network sender over the latest settings (DMX, OSC)
- **Where:** `openmixer/src/net_output.rs` (`NetOutput`, `Pump`), used by `dmx_service.rs` and `osc_service.rs`.
- **Why:** an opt-in output must not exist until enabled, must follow edits live, must never block the window on a name lookup or socket, and must let receivers go (dark frames, stream terminated) before a successor sends.
- **Reuse when:** adding another periodic network sender. Implement `Pump`; the runner joins the previous worker on the new thread, so stopping never blocks the caller and goodbyes never follow new data. Protocol encoding stays pure in the owning crate.

### Thread-safe feed beside a window-thread host
- **Where:** `om-ui-tauri/src/settings.rs` (`VideoFeed`, `VideoFeedSlot`), implemented in `openmixer/src/gui_tauri_settings.rs`.
- **Why:** `SettingsHost` is thread-local to the window's thread, so an `async` Tauri command is always refused by it. Work that must stay off that thread gets a small `Send + Sync` trait, taken from the host before it is installed and managed as app state.
- **Notes:** a test keeps `async` commands in `commands.rs` away from `with_host`.

### Audio-thread tap with an off-thread worker (recorder, loudness, broadcast, lighting)
- **Where:** `om-engine/src/recorder/` (`RecorderTap`, `RecorderControl`), `om-engine/src/loudness/` (`LoudnessTap`, `LoudnessControl`) and `om-broadcast` (`BroadcastTap`, `BroadcastControl`); `om-lighting` (`LightingTap`, `LightingFeed`) has the same shape, drained by `openmixer/src/lighting_service.rs`; each is created as a `(tap, control)` pair and the tap lives in `DjEngineAudio`. A worker whose stop can wait on the network is stopped on a helper thread by its service (`openmixer/src/broadcast_service.rs`).
- **Why:** measuring or writing the master output needs allocation, files or heavy maths that the audio thread may not do. The tap copies each master block into a preallocated `rtrb` ring behind an atomic enable flag; a worker thread owned by the control side drains it. A full ring drops frames and counts them (`dropped_frames`); the audio thread never blocks.
- **Reuse when:** a feature has to observe the audio the callback produces (meters, recording, analysis of the live output) without touching the render path's real-time rules.
- **Notes:** off by default (one relaxed load per block, no thread until `enable()`); results come back through atomics (`LoudnessControl::reading`) or a status call, never a lock the callback takes. `assert_no_alloc` tests cover the tap (`om-engine/tests/loudness_alloc.rs`, the recorder tests).

### Encode once, fan out through bounded queues (connector)
- **Where:** `om-connector` (`ConnectorTap` and `AudioFeed`, `pump.rs`, `hub.rs`, over `om-broadcast`'s `OpusPipeline`; `video_pump.rs`, `video_hub.rs` for PNG frames; `fanout.rs` holds the shared queues).
- **Why:** several local clients want the same live stream, and a slow one must not delay the others or the audio thread.
- **Reuse when:** one expensive producer serves many consumers that may stall.
- **Notes:** one pump thread owns the ring and the encoder and only encodes while someone listens. Each listener has a bounded queue; a full queue loses the new page and is counted. Pages carry the stream's epoch, so a retired Ogg writer's last page (written on drop) cannot become the next stream's header. The host supplies state through a `SnapshotSource` closure, so the crate has no engine dependency. Video follows the same shape with a two-frame queue (a slow client skips to recent pictures), a `VideoFeed` closure that only copies a new picture, and at most 15 encodes a second while watched, 2 otherwise.

### Front-end bridge (ADR 0009)
- **Where:** `om-ui-bridge` (toolkit-free) and `om-ui-tauri` (the Tauri v2 window and its Svelte front end in `web/`), behind the `gui-tauri` feature of `openmixer`. The binary's `gui_tauri.rs` composes the window from the start-up steps in `openmixer::startup`. Full description: `docs/features/tauri-trial.md`.
- **Why:** a web front end must not reach into the engine or restate what Rust already knows. `om-ui-bridge` turns engine state into wire formats (`pack_snapshot`, `pack_peaks`, `theme_css`), lists the front end's controls with ids and ranges read off the `om-ui` widget models (`slice_controls`, `fx_controls`), and turns (id, value) into one `ParamId` dispatch (`dispatch_control`). `om-ui-tauri` is a thin shell: the window, the Tauri commands, the stream thread, the control and library-import threads, the artwork worker, and the detached media and notification workers.
- **Reuse when:** any window needs engine state or sends controls; put the conversion in `om-ui-bridge` and keep the shell thin. When the front end needs a value the app already computes (a range, a band height, a meter scale, a lane colour), take it from the `om-ui` model that computes it, never a copy typed in TypeScript.
- **Rule:** `om-ui-bridge` has no window dependency (no Tauri, no webview) and is tested headless. Shared formats are pinned by fixtures both sides test: `fixtures/ui-bridge/snapshot-v6.bin` (packet), `fixtures/ui-bridge/meter-table.txt` (meter scale), `fixtures/ui-bridge/fader-law.txt` (fader taper) and `fixtures/ui-bridge/knob-text.txt` (knob captions).
- **Notes:** data flows one way in each direction. Out: the `om-ui-stream` thread reads `DjEngine::snapshot()` at 30 Hz and sends a little-endian binary packet (version 6) through a Tauri channel; the front end interpolates between packets using the effective rate. Bulk data is sent on request: peaks (four bytes per point) and track info when `deck-changed` fires, the theme CSS and lane ink once at start. In: the front end sends (id, value); the `control` command parses the id with `ParamId` and dispatches it, on Tauri's main thread, never the audio thread. Unknown ids and non-finite values are refused with an error and nothing is dispatched.

### Single safety gate before a physical output (laser)
- **Where:** `om-laser/src/gate.rs` (`Gate::apply`), called by `openmixer/src/laser_service.rs` on every frame before `Dac::send`.
- **Why:** limits are enforced on the data that leaves, not trusted from whatever produced it; armed state is per session and any fault drops it.
- **Reuse when:** an output can hurt someone or damage equipment. Refuse (blank) rather than clamp, and test the refusals.

### Delay compensation by padding to the slowest path
- **Where:** `om-engine` (`mixer/pdc.rs`, `ProcessStage::latency_frames`; ADR 0007)
- **Why:** parallel paths that sum must carry the same latency.
- **Reuse when:** adding a source that mixes into master or the cue bus, or a stage with latency.
- **Notes:** preallocate the line on the control thread, read the latency per block on the audio thread and crossfade when it changes. A new source mixed in after the channels needs its own line.

## Idioms and their Rust equivalents

What the code uses in place of common object-oriented patterns.

- **Abstract base classes and virtual dispatch:** traits and generics. Use `dyn` only where a runtime choice is needed (composition root, registries).
- **`std::unique_ptr` ownership and non-copyable macros:** `Box`, `Vec` and `Arc`; types are move-only unless they derive `Clone`.
- **RAII wrappers around handles:** `Drop` impls on the wrapping struct (for native handles, transactions and threads).
- **`std::atomic` with explicit memory orders:** `std::sync::atomic` types with the same orderings, used in the same few places.
- **Templates:** generics with trait bounds.
- **Seqlock and retry-on-contention snapshots:** the engine snapshot is a plain copy taken on request (see "Pull-based engine snapshot"). `LoopState` and the FX `BeatLink` use a seqlock; see "Immutable snapshot publication".
- **String-id `ParameterRouter` and prefix registry:** kept as the string façade for plugins and fixtures. Ids are parsed once into `ParamId` at the control boundary, and `Command` is the typed form (see "Typed control surface").
- **Pimpl:** a private module inside the crate.
- **Framework result types and logger:** `Result<T, E>` with `thiserror` enums per crate (see "Typed error enums"), and `tracing` for logging.
- **Leak detector macros:** no equivalent needed; ownership makes leaks rare and `assert_no_alloc` covers the audio thread.
- **Message-thread-only checks and `VBlankAttachment`:** the web front end's animation loop; state that is UI-only lives on the UI thread by construction.
