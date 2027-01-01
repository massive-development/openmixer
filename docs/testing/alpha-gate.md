# Alpha gate session (about 45 minutes, Linux, real sound card)

This is the short, ordered version of the alpha gate in issue #128. Run it on a native Linux install with a real sound card and headphones or monitors, from a source build (no package is published yet). Tick a box only after you saw or heard it. Write what you saw next to any failure and open an issue per failure. The longer checklist for optional features is [hardware-checklist.md](hardware-checklist.md).

The Tauri window is the only window (the GPUI window was removed). It has the decks, mixer, FX strip and meters, Load by dialog or drop, the library browser with cover art and DJ-library import, offline and live stems, sampler, Automix bar and Record button, loudness meter and latency readout, media keys/now-playing, system notifications, and the settings pages (Audio, Appearance, Library, Sync, Automix, Recording, Broadcast, Turntables, Video, Connector, Discord, Lighting, Timecode, Laser, DMX, OSC, Link, MIDI, Mapping, Plugins, Stems, About). The loudness meter is in the top bar but has not yet been compared with another meter.

Install the build libraries ([README](../../README.md#building)), then build the front end and start the window. The front end is embedded in the program at compile time, so without the first line the window opens blank ([troubleshooting](../troubleshooting.md)).

```bash
(cd crates/om-ui-tauri/web && npm ci && npm run build)
cargo run --release -p openmixer
```

Use scratch data for your preferences and library:

```bash
export OPENMIXER_PREFS=/tmp/om-check/prefs.json
export OPENMIXER_LIBRARY_DB=/tmp/om-check/library.db
mkdir -p /tmp/om-check
```

The stem cache and model folder sit beside the library file, so they move with it. These are **not** redirected, so the session may read or write your own (`<config>` is `~/.config` by default):

- the sampler bank, `<config>/OpenMixer/samples`
- the controller maps, `<config>/OpenMixer/controller_map.json` and `midi-user-map.json`
- the plugin folder, `<config>/OpenMixer/plugins`
- recordings, `<music or home folder>/OpenMixer Recordings`, unless you pick another folder in Settings, Recording

Have two or three real tracks of different tempo and key ready (WAV, FLAC or MP3).

## 1. Before you listen (5 min)

- [ ] `cargo run --release -p openmixer -- --version` prints the version you expect.
- [ ] `cargo run --release -p openmixer -- --headless --smoke` exits 0.
- [ ] The window opens with no "mock device" banner. If the banner shows, note the message: the output did not open (#135).
- [ ] The window opens at 1600 x 960 and fits a 1080p display without clipping; at its smallest size (1280 x 720) the library still shows its search row and at least four tracks.

## 2. Two decks to a real device (#135, #128)

- [ ] Load track 1 on deck A and track 2 on deck B with the Load button; then load a third by dropping a file on a deck.
- [ ] Play A. Sound comes out of the device you expect, no clicks, no crackle. Run it 5 minutes and watch for dropouts.
- [ ] While playing, open `top` or the system monitor: CPU is moderate. Note the figure.
- [ ] Real-time priority: `chrt -p $(pidof openmixer)` or `ps -eo pid,cls,rtprio,comm | grep openmixer` shows a real-time class on the audio thread (#263). Note the result either way.
- [ ] Under load (for example `stress-ng --cpu 4` for a minute) the audio does not break up. Note when it does.

## 3. Mixer, EQ and sync by ear

- [ ] Crossfader and channel faders move the right deck; the meters follow.
- [ ] EQ low, mid and high kill their bands; filter sweeps cleanly, no zipper noise.
- [ ] Pitch fader changes speed; key-lock on keeps the pitch steady and keeps the displayed position and sync aligned across loops, seeks and rate changes.
- [ ] Sync two tracks: beats stay locked for a full minute. Then turn Sync off on one deck, push and pull it with the − and + nudge buttons under its tempo fader, and listen for flams.
- [ ] On Settings → Sync, try Beat, Bar, Phrase and Tempo-only modes; phrase mode moves to the phrase in one step.
- [ ] Hot cues and loops: set, trigger, and loop wrap are seamless.
- [ ] Waveform scrolls smoothly (no stutter) with both decks playing.

## 4. Beat grid on real music (#280 changed the phase)

- [ ] On three real tracks (one with a heavy off-beat bass or open hats), the grid sits on the kick, not half a beat late.

## 5. Platform check

- [ ] Quit and restart: nothing crashes, the window state is sane.
- [ ] Unplug the output device while playing, then plug it in again. Note what happens (the app must not crash).

## 6. Stems, Automix, sampler, recording and FX (all four are in the Tauri window) (#131, #132, #147, #148)

Stems are in each deck's Stems tab and the sampler is in the drawer; Automix, recording and the FX button are in the top bar. Real stems need a build with `--features onnx` and the htdemucs model. No model or manifest is shipped or hosted, so a plain build offers no download: first follow [Stem model from a source build](#stem-model-from-a-source-build).

- [ ] Stems: separate one real track; listen for seams and clicks, mute and solo each stem.
- [ ] Live stems: with live stems on, load a decoded track and check the countdown/Live chip and pad changes queued while pending; listen for the change from fallback to separated audio (not yet listened to).
- [ ] Automix: one transition on real decks, listen for phase, EQ and bass swap; check it starts on a bar.
- [ ] Sampler: 8 pads, latency and clicks, loop latch and gate.
- [ ] Recording: record 30 s of a mix, open the file, check level and no glitches.
- [ ] FX: open the FX strip, try units and mix/parameter/tempo controls, and check gate/flanger/phaser cycles lock to the beat grid.

## 7. Headphone cue and MIDI (#135, #146)

- [ ] With an output that has a second channel pair (Settings, Audio, Headphone cue output): the cue stream plays on that pair (it failed on WSLg).
- [ ] With a class-compliant MIDI controller: it appears in the input list and the generic map moves the right controls.

## 8. Library settings and import

- [ ] In Settings → Library, add and remove a watch folder with the folder picker and press **Scan now**; check the scan status and result.
- [ ] Add, change and remove cover art in a watched folder; confirm the deck header and library thumbnail refresh after the scan settles (deleted art shows the placeholder).
- [ ] Leave a watch folder open, drop in a new audio file without pressing **Scan now**, and confirm it appears after a short quiet debounce; sustained writes scan once they stop.
- [ ] Change scan-on-start and the interval, restart with the scratch preferences, and confirm the saved values persist.
- [ ] Import a DJ-library export with both the file and folder pickers (including Serato's `_Serato_` folder or Engine DJ's `Engine Library` folder); check progress, imported tracks/playlists/cues, and the bounded problems report for invalid entries.
- [ ] Check cover art in the deck headers and the library Art column; missing covers show the placeholder.
- [ ] Start a rescan of a large watch folder and begin an import while it is still running; confirm the import waits for the scan.
- [ ] During the merge, request another rescan; confirm it runs after the import finishes.

## Report

Per failed item: build commit, OS and desktop (X11 or Wayland), sound card, what you heard. Tick the matching boxes in #128 and #263 when done.

## Stem model from a source build

The **Accept licence and download** button in Settings, Stems appears only when `models/htdemucs.manifest.json` lies beside the library file. You make that manifest for a model file you exported yourself. With the scratch variables above the folder is `/tmp/om-check/models`; without them it is normally `~/.config/OpenMixer/models`.

1. In a throwaway Python (3.9 or newer) virtualenv, install `torch`, `demucs`, `onnx` and `onnxscript`, then export the model (about 174 MB). Keep it outside the `models` folder:

   ```bash
   python3 tools/export_htdemucs.py --out "$HOME/htdemucs.onnx"
   ```

2. Write the manifest, with the local file as its address. The manifest the export prints has a placeholder address, so do not use that one. Do this before starting the app, which reads it at start-up.

   ```bash
   mkdir -p /tmp/om-check/models
   python3 tools/export_htdemucs.py --manifest-only "$HOME/htdemucs.onnx" \
     --url "file://$HOME/htdemucs.onnx" > /tmp/om-check/models/htdemucs.manifest.json
   ```

3. Build and start with ONNX Runtime (the build downloads it, so it needs network):

   ```bash
   cargo run --release -p openmixer --features onnx
   ```

4. Open Settings, Stems, read the licence and press **Accept licence and download**. The app copies the file, checks its size and SHA-256, and writes `htdemucs.onnx`, `htdemucs.onnx.sha256` and `htdemucs.onnx.license` into `models`. Copying the model there by hand is not enough, because the licence must also be accepted.
5. Prepared stems: let the track be analysed, select it in the library and press **Split stems** (or `p`). Then use **Load stems** on the deck while it is stopped.
6. Live stems are on by default. After the install the app measures the computer (the full tier needs 16 GB of memory); then load a track without prepared stems.

`--mock-stems` tries the controls without a model.
