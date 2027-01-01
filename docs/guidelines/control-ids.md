# Control paths, control ids and demo flags

Control paths, and what is live today:
- **UI (production window):** `DeckBinding::typed` and `MixerBinding::typed` send `Command::Param { id, value }` through the router's `CommandSink`, with no string formatting or parsing. The binding constructors without a sink (`new`) write through the string façade; the widget test rig uses them.
- **Web front end (Tauri window, ADR 0009):** the front end never types an id or a range. It reads the `controls` command once: a map from a stable front-end key (`deck0.play`, `ch1.eq.low`, `mixer.crossfader`) to the canonical id and the range, default, detent, kind and label that `om_ui_bridge::slice_controls` takes from the `om-ui` widget models. It then sends `control(id, value)`; `om_ui_bridge::dispatch_control` rejects a non-finite value, parses and validates the id with `ParamId`, and calls `ParameterRouter::dispatch` once, in the Tauri command handler on the main thread. A new control for the web window is a new key in `om-ui-bridge/src/control.rs` and its shape in `control_spec.rs`. Details: [docs/features/tauri-trial.md](../features/tauri-trial.md).
- **MIDI mappings and plugins:** the string façade, `ParameterTarget::set_parameter(&str, f64)` on the router. It parses the id once there and dispatches typed ids the same way.
- **Typed entry point:** `Command` and `CommandSink` are used by tests, by automix and by the Wave 7 features. The router's sink accepts `Command::Param` and `Command::Automix` (routed to the `automix` target). `LoadStems` and `SamplerAssign` are handled by `DjEngine::command_sink(fallback)` (`EngineCommands`): `DjEngine::register_stem_set(dir)` turns a stem directory into the `StemSetRef` handle the command carries, `DjEngine::register_sample(Arc<Sample>)` / `load_sample(path)` the `SampleId` for `SamplerAssign`; the router's sink still rejects both.
Rules: writers never write engine state directly; readers pull an `EngineSnapshot`; the audio thread takes no locks and never parses an id. The one exception on the read side is `DjEngine::read_state`: a toggle or relative MIDI message asks for a single value, which it reads without building a snapshot.

- Demo flags (`--demo-map`, `--demo-library`, `--demo-automix`, `--demo-record`, `--demo-lighting`) are listed in `openmixer::flags::DEMO_FLAGS`; `--demo-scene=NAME` takes a value, so `flags::demo_run` matches it by prefix instead. A demo run never writes the user's files: `composition::prefs_save_target` sends settings saves to `<scratch>/preferences.json` when `flags::demo_run` is true, and the recording and map paths also live in the scratch folder. Any new `--demo-*` flag must be added to `DEMO_FLAGS`, and its state must stay in memory or in the scratch folder. Covered by `openmixer/tests/demo_prefs.rs`.

## Controller ids

- `deck.<d>.jog`: signed ticks, positive is forward. Playing, each tick bends the speed by 1% (25% at most), fading out in about a quarter of a second; paused, each tick seeks 10 ms. The tempo fader is not moved.
- `library.browse` (signed rows), `library.browse.up`, `library.browse.down`, `library.load.<d>` (0.5 or more acts). The window applies them on its control loop, so they work while the library is open in the app and are refused headless. `library` is a reserved namespace.
- `controller.shift`: held shift layer. The MIDI mapper consumes it; it never reaches the router. `controller` is a reserved namespace.
- `ParamId::is_delta_id` marks ids that take ticks (a mapper sends the ticks of one turn, not a running total). `ParamId::is_edge_id` marks `record.*` and `broadcast.*`, which a mapper forwards on a rising edge only; the router itself stays level-triggered, so the window's buttons and OSC send plain presses.

## Deck main cue

- `deck.<d>.cue` (value >= 0.5 presses Cue; < 0.5 is a no-op): stopped, it sets the deck's main cue at the playhead; playing, it jumps to the main cue (or the start when none is set) and pauses. A jump outside an active loop exits the loop. Loading or unloading a track clears it; seeking, play/pause and loop changes keep it.
- `DeckSnapshot.main_cue` carries the frame or `None` (driver `DeckState.main_cue`, window `DeckInfo.mainCue`). The library persists it in the reserved `MAIN_CUE_SLOT` row of `cues`, alongside the hotcues, and restores it on load.
- The state id `deck.<d>.cue` (MIDI feedback) stays the read-only "loaded and stopped" flag, not whether a main cue is set; the control id with the same spelling is the Cue button. `om-ui::widgets::transport::TransportPanel` sends the control id, and MIDI learn offers it per deck.

## Deck reverse

- `deck.<d>.nudge.back` and `deck.<d>.nudge.forward` (held from 0.5) play the deck 4% slower or faster while held, without moving the tempo fader; loading or unloading a track releases them.
- `deck.<d>.reverse` (on from 0.5) plays the deck backwards at its rate, from the audio it keeps in memory; loading or unloading a track switches it off. A learned MIDI button plays backwards only while held. DVS sends it for backspins and scratches. See [DVS](../features/dvs.md#reverse-playback).

## Sync ids

- `sync.mode`: 0 beat, 1 bar, 2 phrase, 3 tempo only. Saved maps use 0 and 1, so a new mode is only ever appended.
- `sync.keep.pause | jump | load`: on from 0.5, on by default. Sync stays on when its deck is paused, jumps (seek or hot cue) or gets a new track.
- `sync.leader` (deck index, negative for none) and `deck.<d>.sync.master` pick the leader explicitly. Without a pick, sync chooses one; see [sync](../features/sync.md).
- `deck.<d>.rate` is the user's tempo fader; `DeckSnapshot::effective_rate` is what the deck plays at (fader × temporary sync correction × a held nudge). Read-only `deck.<d>.sync.state` is 0 off, 1 armed, 2 tempo-matched, 3 locked; a playing sync-enabled leader is 3 (locked to its own beat). `EngineSnapshot` and the snapshot packet carry the same state.
- A MIDI change of `sync.mode` or `sync.keep.*` lasts for the session; only the Sync settings page stores it.

## Broadcast ids

- `broadcast.start | stop | toggle`: a value of 0.5 or more triggers. `broadcast` is a reserved namespace; the target is `openmixer::broadcast_service::BroadcastService`.
- Read-only `broadcast.live | state | elapsed | bytes | dropped`; `state` is 0 off, 1 connecting or reconnecting, 2 live, 3 error. See [broadcasting](../features/broadcasting.md).

## DVS ids

- `dvs.enable` (0.5 or more enables, below disables) and `dvs.mode` (0 absolute, 1 relative, 2 internal, 3 thru; rounded and clamped). `dvs` is a reserved namespace; the target is `openmixer::dvs_service::DvsService`. The controlled deck is a preference, not part of the id.
- Read-only `dvs.enabled | locked | position | speed | remaining`; position and remaining are vinyl seconds. See [DVS](../features/dvs.md).

## Video ids

- `video.enable` (0.5 or more enables, below disables) and `video.reload` (0.5 or more reopens the clips; ignored while video is off). `video` is a reserved namespace; the target is `openmixer::video_service::VideoService`.
- Read-only `video.enabled | frames | ready.a | ready.b | ready.c | ready.d`. See [video](../features/video.md).

## Connector ids

- `connector.enable` (0.5 or more starts the local connector, below stops it) for this session; the stored setting is not changed. `connector` is a reserved namespace; the target is `openmixer::connector_service::ConnectorService`.
- There are no read-only `connector.*` ids: address, client count and drops come from `ConnectorService::status()`, not from `EngineSnapshot`. See [connector](../features/connector.md).

## Discord ids

- `discord.enable` (0.5 or more starts the built-in Discord bot, below stops it) for this session; the stored setting is not changed. `discord` is a reserved namespace; the target is `openmixer::discord_service::DiscordBotService`.
- There are no read-only `discord.*` ids: phase and message come from `DiscordBotService::status()`. See [Discord bot](../features/discord-bot.md).

## Lighting ids

- `lighting.enable` (0.5 or more starts the output, below stops it), `lighting.brightness` (0..1, clamped) and `lighting.pattern` (0 spectrum, 1 VU meter, 2 pulse; rounded and clamped, new ones only appended). Session only: stored settings are not changed, and a later change of the same setting on the page wins. Non-finite values are ignored. `lighting` is a reserved namespace; the target is `openmixer::lighting_service::LightingService`. MIDI learn offers all three.
- There are no read-only `lighting.*` ids: status comes from `LightingService::status()`. See [WLED lighting](../features/lighting.md).

## Laser ids

- `laser.disarm` (0.5 or more disarms; below does nothing). It returns at once and the output stops within a frame. There is deliberately no `laser.arm` or `laser.enable`: enabling and arming are confirmed acts on the Laser page. `laser` is a reserved namespace; the target is `openmixer::laser_service::LaserService`. MIDI learn offers it as a button. See [laser](../features/laser.md).

## Sampler ids

- `sampler.pad<0..7>.trigger`: velocity 0..1 (above 1 clamps; 0 or less releases, which ends gate voices only; on a loop pad a second non-zero trigger stops it). `.gate`: on from 0.5 (velocity 1, gate behaviour whatever the pad mode), off below 0.5. `.volume`: linear gain 0..1.5. `.pitch`: semitones -12..12. `.mode`: 0 one-shot, 1 gate, 2 loop; the value rounds to the nearest mode and clamps. Non-finite values are rejected.
- Read-only state ids (`StateId`): `sampler.pad<n>.loaded|playing|volume|pitch|mode`, with mode in the same 0/1/2 encoding, so MIDI feedback rules can follow pad state.
- MIDI learn offers all eight pads' trigger, gate, volume, pitch and mode. Learn defaults: volume 0..1.5 (initial 1), pitch -12..12, mode 0..2.
- A MIDI change of a pad's gain, pitch or mode reaches the sampler's latest-wins atomics through the router and lasts for the session; only a pad edit in the sampler strip stores it in `sampler.json`.

## Plugin control targets

- A plugin registers its target with the router (`register_target`, a string prefix). The router holds its reentrant gate across every target call, and registration and unregistration wait on the same gate. So a slow or blocking `set_parameter` stalls MIDI and UI dispatch for everything else. Do not block, wait on I/O or take a long lock in `set_parameter`; hand the work to a thread or queue and return `true` at once.

## How to add a control id

1. `om-core/src/param_id/mod.rs`: add the variant to the owning enum (`DeckParam`, `MixerParam`, ...) and its line in the grammar doc comment.
2. `om-core/src/param_id/parse.rs`: parse it in the sub-namespace `FromStr`. `Display` in `mod.rs` must print it back exactly. If it carries an index or a bounded value, check it in `ParamId::validate` (`om-core/src/param_id/validate.rs`), which hand-built ids and `dispatch_control` rely on.
3. `om-core/src/param_id/tests.rs`: add the id to `GOLDEN`. Every id must round-trip canonically.
4. The owning target's `set_param` match arm (for example `om-engine/src/mixer/control.rs` or `deck_control.rs`): handle the variant and return `true`. Return `false` for variants it does not own.
5. If the value is readable: add a `StateId` variant (`om-core/src/state_id.rs`), a field on `DeckSnapshot` or `MixerSnapshot` with its read arm (`om-core/src/snapshot.rs`), and fill the field in `DjEngine::snapshot()` (`om-engine/src/dj_engine.rs`).
6. If a UI control or MIDI target uses it: build the id from `ParamId` in `om-ui/src/binding.rs`, and list it in `learnable_targets` (`om-ui/src/settings/midi.rs`) when MIDI learn should reach it.
7. Test with `nice -n 19 env CARGO_BUILD_JOBS=3 cargo test -p om-core -p om-engine`, and add a binding test in `om-ui` when step 6 applies.
