# OpenMixer user guide

OpenMixer DJ is a pre-release, open-source DJ application. Linux is the main development and test platform; the packaging workflow also builds Windows and macOS installers, but those platforms have only been exercised in CI, not checked by hand on real hardware. Features marked unverified below have been built and tested headlessly or on the silent mock device, not heard through a sound card or tried on a real controller.

For build, test and architecture details see [docs/guidelines/build.md](guidelines/build.md) and [docs/features/tauri-trial.md](features/tauri-trial.md). Packaging internals and the release audit are in [docs/packaging.md](packaging.md). The hardware verification list is [docs/testing/hardware-checklist.md](testing/hardware-checklist.md), and common build problems are in [docs/troubleshooting.md](troubleshooting.md).

## Getting OpenMixer

### Run from source

Install Rust with [rustup](https://rustup.rs/) (the toolchain is pinned in `rust-toolchain.toml`) and Node 22.12 or newer (22.12+, 24, or 26+; 23 and 25 are refused by the front-end tools). On Ubuntu or Debian install the build libraries:

```bash
sudo apt-get install build-essential cmake pkg-config libasound2-dev libclang-dev libdbus-1-dev libwebkit2gtk-4.1-dev
```

Build the Svelte front end first: it is embedded in the executable at compile time, so a cargo build without it opens a blank window. Then run the window:

```bash
cd crates/om-ui-tauri/web
npm ci
npm run build
cd -
cargo run -p openmixer -- --mock-device
```

Drop `--mock-device` to open your audio output device. A headless start-up check that opens no window or sound card is:

```bash
cargo run -p openmixer -- --headless --smoke
```

On WSL, run the window with `WAYLAND_DISPLAY=` (empty) to force X11, keep Node on a Linux path, and use `--mock-device` so the sound card is never opened. See [docs/troubleshooting.md](troubleshooting.md) if `npm` or WebKitGTK misbehaves.

Optional build features are **off** in the default build and in packages made by `tools/package.sh`:

- real stem separation: `--features onnx` (runtime loaded at run time; source builds need the ONNX Runtime library via `OPENMIXER_ORT_DYLIB` or beside the app, and the stem model; final 1.0 installers include the CPU runtime, alpha packages omit it)
- CLAP plugin hosting: `--features clap`
- ffmpeg decode fallback: `--features ffmpeg` (needs the `ffmpeg` executable)

### Packages built by the project

At the time of writing the only published GitHub release is the source-only `v0.1.0-alpha.1`; no packaged release has been published yet. `v0.1.0-alpha.2` release notes exist on `main`, but there is no alpha.2 tag or release yet. Check the repository's **Releases** and **Actions** pages for current artifacts rather than assuming an installer is available.

Builders produce installers with `tools/package.sh` on the target OS (Linux `.deb`, `.rpm`, `.AppImage`; Windows `.msi` and setup `.exe` from Git Bash; macOS `.app.zip` and `.dmg`). The package workflow runs the same script on Ubuntu 22.04, Windows 2022 and Apple-silicon macOS:

```bash
tools/package.sh                    # this OS, every bundle type
tools/package.sh --bundles deb,rpm  # some bundle types
tools/package.sh --docker           # Linux packages in a Debian 12 container
```

Packages land in `target/packages/<os>/` with `SHA256SUMS-<os>.txt`. MacOS packages cannot be built on Linux or Windows; Linux packages from the workflow target glibc 2.35 and newer, while `--docker` targets glibc 2.36 and newer.

### Signing and first launch

Unless signing keys or CI secrets are configured, installers are **unsigned**:

- **Linux:** packages and the AppImage run without a signature; verify the checksum, and the `.asc` signature if one is attached.
- **macOS:** the `.app` is ad-hoc signed and not notarised without Apple credentials. On first launch macOS blocks it: open it once, then go to **System Settings → Privacy & Security** and choose **Open Anyway**.
- **Windows:** without SignPath configuration SmartScreen says "Windows protected your PC": choose **More info**, then **Run anyway**. When SignPath is configured, only the `.msi` and setup `.exe` are signed; the app inside the installer is not.
- **Checksums and provenance:** verify with `sha256sum -c SHA256SUMS-linux.txt` (macOS: `shasum -a 256 -c SHA256SUMS-macos.txt`), `gpg --verify SHA256SUMS-<os>.txt.asc SHA256SUMS-<os>.txt` when the `.asc` file is present, and `gh attestation verify <file> --repo massive-development/openmixer` for workflow artifacts built outside pull requests.

See [docs/packaging.md](packaging.md) for the full signing matrix and release process.

## First run and the mock device

A plain run opens the stored audio output (or the system default). If no device can be opened or started, the window starts without sound and the top bar says why (**"No sound: …"**); plug a device in, open **Settings → Audio** and pick it, with no restart. If the stored device is missing and the system default is used instead, the top bar names both; your stored choice is kept until you pick another on the Audio page. A sound server or default device is opened with its own channel count (usually stereo), so there is no separate headphone pair on it: pick the interface itself for headphone cue.

`--mock-device` always uses the silent mock device and shows **"Demo mode: no audio output. Choose an output in Settings."** The Audio settings page notes that choices do not reach a sound card in a mock run. The device, rate and buffer chosen there are not saved; the master and cue pairs are. Nothing in the mock path plays audio.

`--demo-library` and `--demo-scene=NAME` use a scratch library, samples, stems and preferences under the temp directory (`openmixer-smoke-<pid>`), run on the silent mock device and never touch your library or preferences; that scratch folder is removed when the window closes unless it holds a bench report. Any `--demo-*` flag redirects preference saves to a scratch path and suppresses the mock-device notice.

- `--demo-library`: loads two generated tracks into decks A and B and eight generated samples into the sampler, on the silent mock device.
- `--demo-scene=NAME`: stages a scene on deck A and implies the demo library. Names: `sampler`, `cues`, `meters`, `stems`, `fx`, and `track`. `track` plays a real file named by `OPENMIXER_DEMO_TRACK`; `stems` uses the mock stem separator.
- `--demo-map`: attaches a mock MIDI controller and loads the demo controller map into the scratch map folder. It does not by itself select the silent mock audio device or a scratch library; combine with `--mock-device` for silent audio, and use `OPENMIXER_LIBRARY_DB` and `OPENMIXER_PREFS` if you want a scratch library and preferences.
- `--mock-stems`: uses the mock stem separator (no model, no ONNX Runtime), as does a non-empty `OPENMIXER_MOCK_STEMS`.
- `--demo-automix` and `--demo-record`: present in the flag list but stage nothing in the Tauri window.

## Command-line flags

The window is the default build; `--ui=tauri` is accepted and ignored. The binary has no `--help`; use `tools/package.sh --help` for the packaging script.

| Flag | Effect |
|---|---|
| `--mock-device` | Silent mock audio device; shows the demo-mode notice. |
| `--demo-library` | Generated tracks and samples in a scratch library; silent mock. |
| `--demo-scene=NAME` | Stage deck A as `sampler`, `cues`, `meters`, `stems`, `fx`, or `track` (needs `OPENMIXER_DEMO_TRACK`); implies `--demo-library`. |
| `--demo-map` | Mock MIDI controller plus the demo map in the scratch folder. |
| `--mock-stems` | Mock stem separator; also `OPENMIXER_MOCK_STEMS`. |
| `--demo-lighting` | Demo run that streams WLED output to a stand-in strip on loopback. |
| `--video-output` | Open the video output window at start. |
| `--midi-list` | List every MIDI input, then exit. |
| `--midi-capture[=MATCH]` | Record one MIDI input's messages until Enter (`--midi-capture-out=PATH` writes them to a file); see [recording and simulating MIDI hardware](features/mapping-editor.md#recording-and-simulating-midi-hardware). |
| `--midi-sim=PATH` | Play a recorded MIDI trace into the window in place of MIDI hardware. |
| `--hid-list` | List every HID interface, then exit. |
| `--hid-capture=VID:PID[:INTERFACE]` | Record a device's report descriptor and input reports until Ctrl-C (`--hid-capture-out=PATH` writes them to a file). |
| `--smoke` | Window smoke check: exits 0 after the front end has painted and received a snapshot; with a demo library it also checks the deck A play round trip. Needs a built `web/dist`. |
| `--no-plugins` | Loads no plugin this run (C-ABI, CLAP or built-in); the Plugins page says so and the stored slots are kept. |
| `--headless` | With `--smoke`, runs the start-up check with no window (also the default when built with `--no-default-features`); `--headless --smoke --mock-stems` also checks mock live stems. |
| `--version` | Prints `openmixer <version>` and exits. |
| `--ui-fps-cap=N` | Cap waveform-lane drawing at 0–1000 fps (0 uncapped, default 60). |
| `--debug-panel` | Show the frame-time counter in the top bar. |
| `--ui-bench=SECONDS`, `--ui-drive-out=PATH` | Tooling flags for `tools/ui-bench.sh` and `tools/ui-drive.py`; see [docs/features/tauri-trial.md](features/tauri-trial.md). |

## Main window and core controls

The window has two decks (A and B), a mixer, waveform lanes, an optional sampler drawer, an FX strip, an optional library band and the Settings overlay. Layout is keyboard- and screen-reader-labelled; Tab follows deck A, mixer, deck B.

### Top bar

- **Sampler** toggles the pad drawer; **FX** toggles the effects strip and shows how many units are running.
- **AUTOMIX** has Off/On, a transition-length chip, the next track/state, a progress bar, and Start/Skip/Cancel when available.
- **Library** toggles the library band so the stage can take its height.
- The notice area shows the mock-device message or what is wrong with the audio output when there is one.
- **Latency** shows output latency and dropouts (for example `11 ms 0 dropouts`); it turns amber after a dropout or when no audio device is open.
- **LUFS** opens the master loudness panel: momentary and short-term loudness, integrated loudness, loudness range, true peak, an **OVER** lamp above -1 dBTP, dropped-frame warning and Reset.
- **Record** starts and stops mix recording; `R` does the same when you are not typing in a text field. While recording it shows elapsed time, and an amber "Low disk" when less than 1 GB is left; a failure shows "Recording stopped" with the reason.
- **Settings** opens the settings overlay; while it is open the mixer behind it takes no clicks or keys.
- Closing the window while a deck plays, or while recording or on air, asks first.

### Decks

- **Load** opens the system file dialog; files can also be dropped from the desktop onto a deck (its header, panel or waveform lane decides the deck; elsewhere the half of the window decides it). A file from a library is added and analysed first; a playing deck refuses a load, and the reason a load failed shows in the deck header for a few seconds.
- The header shows cover art, title, artist, key, BPM, the bar and beat under the playhead (`bar.beat`, `--` without a beat grid) and remaining time. The deck you last clicked or tabbed into is outlined.
- **Grid corrections:** each deck's **Grid** tab has `×2` and `÷2` to fix a half/double-tempo grid, `Downbeat` to move the grid so the nearest beat at the playhead is a downbeat, `Grid ←` / `Grid →` to nudge it by 1/16 beat, and the Meter menu for beats per bar (3/4 to 7/4). Each edit becomes the track's own stored grid (it wins over automatic analysis and survives re-analysis). A low-confidence analysed grid shows a **Check** mark beside the BPM read-out.
- The overview bar seeks by click or drag. The waveform lane scrubs by drag and zooms with the mouse wheel between 1 and 64 seconds (default 8 seconds); clicking or dragging the overview also seeks. Focused lanes accept Left/Right (one beat, Shift four beats) or 0.5 s without a grid, Home/End, `+`/`=` and `-` to zoom, and `0` to reset zoom.
- The tempo fader spans 0.92 to 1.08 (default 1.0), drags from where it is (hold Shift for fine moves), moves 0.05% per arrow key and does not reset on double-click. Hold **−** or **+** under it to nudge the deck slower or faster for beatmatching by ear. Read-outs show BPM, Pitch and Elapsed.
- **Key Lock** keeps the pitch while the tempo changes, **Snap** puts cues and loops on the beat, **Slip** carries the track's position on underneath loops and reverse, **Rev** plays backwards, **Lead** makes this deck the tempo leader, and **Reloop** (left of the loop sizes) returns to the last loop.
- **Cues** tab: eight hot-cue pads. Click an empty pad to set it at the playhead or a set pad to jump to it; Shift-click, Alt-click, Ctrl-click or Delete/Backspace on a focused pad clears it. Loop sizes run from 1/4, 1/2, 1, 2, 4, 8, 16 to 32 beats (on narrow deck columns they wrap into two rows); clicking a lit size ends its loop.
- **Stems** tab: see [Stems](#stems).
- Transport: **Cue** (stopped, it sets the deck's main cue at the playhead; playing, it jumps back to that cue, or the start when none is set, and pauses; the cue is saved with the library track), **Play/Pause**, and **Sync**. Play and pause fade over 3 ms, so they do not click. If a file cannot be read further, or a deck's decoder crashes, the deck stops and its header says why; loading a track clears it. Loading or unloading a track also turns Slip off. Double-clicking knobs and most faders restores their default; Shift drags knobs finely.

### Mixer

Each channel strip has **GAIN** (trim), **HIGH**, **MID**, **LOW** EQ, **FILTER**, a channel fader and a stereo level meter. The centre has master gain and meter plus the A/B crossfader. Under the fader, **Left / Thru / Right** choose which side of the crossfader brings the channel in; Thru means the crossfader does not fade it. Deck A starts on the left and deck B on the right. Each strip ends in a **Cue** (headphones) button, and the master column has **Phones** `MIX` (cued channels to master) and `VOL` knobs. Choose the headphone cue output pair on the Audio settings page to hear them. Turning an EQ band all the way down removes it completely. The master output is limited at 0 dBFS (instant attack, 200 ms release, no added delay): quieter audio passes unchanged, and louder sums are turned down instead of clipping.

### Library browser

The Library button shows the band under the decks: a sidebar (All tracks, History, Playlists, Watch folders, Prep queue, Missing files), search box, toolbar, status/analysis line and track table. The table is virtualised and drag targets are pointer-based.

- Double-click or Enter loads the selected row into the suggested deck; dragging a row onto a deck loads it there; dragging tracks onto a playlist or row adds/reorders them; dragging a playlist onto a folder moves it.
- Toolbar: **Copy** (copies selected tracks as text), **Analyse**, **Split stems** and **Cancel stems** when a stems host is attached, **New**, **Rename**, **New folder**, **Delete playlist**, **Remove from playlist**.
- With the library focused and no text field active: Up/Down select, Enter loads, `p` prepares stems, `/` focuses search, Ctrl/Cmd+C copies. Escape clears the search only while the search box has focus.
- The status line shows analysis progress, the selected track's BPM/key/duration, and whether it is analysed, queued, analysing or failed.
- **Missing files:** a moved or renamed file keeps its row, cues, playlists and history (matched by content hash when its old path is gone; copies whose old file still exists stay separate). Rows whose file is gone show **Missing**; the **Missing files** sidebar node lists them (`missing:yes` in search). Select one and use **Locate…** to point it at its new file (the file is read again for tags and hash) or **Remove** to delete the track from the library without touching the file on disk. A scan names files it could not read or folders it could not enter in the status line instead of re-reading them on every pass; a file with the wrong extension is read by its contents.
- Imported BPM and keys are kept: analysis only fills empty values and never replaces what another program's library supplied, even after a tag edit in another program. Upgrading a library first copies it to `<library>.v<N>.bak` beside it (the two newest copies are kept).
- Analysis also measures EBU R128 integrated loudness and true peak for each track. The Library settings page has **Auto gain on track load** (off by default): when on, a loaded track's deck channel trim is set toward -14 LUFS, limited to a -1 dBTP true peak and ±12 dB. The setting takes effect after a restart.
- Only one OpenMixer runs against a settings folder or library at a time; a second launch is refused with a desktop notice instead of overwriting settings. If the library cannot be opened or written, the window opens a temporary in-memory library and shows why nothing will be saved, so decks still load.
- Supported audio file types, the same in the Load dialog and the library: MP3, WAV, AIFF/AIF, FLAC, OGG/OGA (Vorbis), AAC and M4A/M4B/MP4 (AAC or Apple Lossless). AAC must be the low-complexity profile with one or two channels, so HE-AAC files may not load. An MP3 without a length header is measured when it loads by counting its frames. Opus is not decoded, so the Load dialog does not offer it and the library does not add it.

### Sampler

The top-bar **Sampler** button opens a drawer with a 4×2 pad grid. Keys `1`–`8` press pads while the drawer is open and no text field has focus; Space/Enter press a focused pad. Pad modes are one-shot, gate (plays while held) and loop; the mode button cycles the selected pad's mode. **Stop** silences all pads, **Load…** assigns an audio file to the selected pad, **Clear** empties it, and Gain and Pitch sliders adjust the selected pad. The sample bank lives in `<user config>/OpenMixer/samples` (`sampler.json` beside the sample files).

### FX strip

The top-bar **FX** button opens racks for **Channel A**, **Master** and **Channel B** (more channels scroll sideways). Each rack offers the built-in effects: echo, reverb, flanger, phaser, crush, gate, roll and tapestop, with a lamp per unit and a count on the FX button for running units. Selecting a unit shows its On/Off switch, wet/dry mix and parameter knobs; the unit's tempo line is shown beside them. The master rack keeps time with the deck that plays (the sync leader when it plays), never with a stopped one. **--demo-scene=fx** starts with channel A's echo running.

### Automix and recording in the top bar

Automix is described under [Automix](#automix). The Record button writes a streaming WAV of the master output; long recordings split before the 4 GiB WAV limit into `-partN` files without dropping a frame. Changing to an audio device with another sample rate while recording also starts a new part, at the new rate. After a write error (a full or unplugged disk) the files are closed with everything that reached them. A desktop notification reports the saved path (or part count and folder) when a recording stops, or the failure reason. Recording, Automix, stems, live stems and notifications are unverified by ear or on real desktops.

## Settings

Open **Settings** in the top bar. The overlay has these pages, in this order: Audio, Appearance, Library, Sync, Automix, Recording, Broadcast, Turntables, Video, Connector, Discord, Lighting, Timecode, Laser, DMX, OSC, Link, MIDI, Mapping, Plugins, Stems. Close with Escape, the Close button or a click on the scrim. Changes are saved to the preferences file and pushed to the running app where the subsystem allows it. On launch, `--settings[=TAB]` opens the overlay at the named page (for example `--settings=midi` or `--settings=lighting`; the Turntables page is `dvs`); the Settings button also works.

The show-output pages are all off by default and none has been tried on real hardware or receiving software:

- **Lighting:** a WLED light strip driven from the master mix ([WLED lighting](features/lighting.md)). Flashing light can trigger seizures: **Maximum flashes per second** (default 3) limits what OpenMixer draws.
- **Timecode:** MIDI timecode (MTC) and linear timecode (LTC) that follow the playing deck ([timecode](features/timecode.md)).
- **Laser:** figures over IDN or Ether Dream. Off by default: turn it on on the Laser page, then arm it with the operator confirmation (disarmed on every start). The main screen has no laser control; disarm on the page or map a button to `laser.disarm`. It is not a safety system; read [laser](features/laser.md) first.
- **DMX:** Art-Net or sACN ([DMX](features/dmx.md)), with its own **Maximum flashes per second**.
- **OSC:** performance state as OSC messages, output only ([OSC](features/osc.md)).
- **Link:** your tempo and bar over Ableton Link, for software that supports it. Turning it on moves every app in the session to your beat ([Ableton Link](features/link.md)).

USB HID controllers have no editor: you write a report map for your device and put it in the `hid-maps` folder ([HID controllers](features/hid-controllers.md)); the MIDI settings page shows their status.

### Audio

- **Audio system** (host), **Output device**, **Sample rate**, **Buffer size**, **Master output** pair (`Outputs 1-2`, `Outputs 3-4`, …), **Headphone cue output** (`None` or an output pair).
- Up to 16 outputs of an interface are opened; the ones not chosen for master or headphones stay silent. Devices that take only integer samples (16, 24 or 32 bit) work as well.
- The device list is read again each time the page opens, so a device plugged in meanwhile appears. Devices that share a name are marked apart (on ALSA with their address, such as `hw:1,0`); the choice is remembered by device, not only by name.
- A change the device refuses keeps the previous setup. If that cannot be reopened either, sound stops and that device is retried (see below) while you pick one that works.
- **Unplugged output:** the top bar says **"… disconnected. Reconnecting…"** and the latency readout shows **No audio**. The same device is retried every two seconds and, once it is back, plays on from where the music stopped. OpenMixer never moves to another output by itself; pick one here to stop waiting.
- The stats line shows latency, round trip, sample rate/buffer, CPU load, peak callback time against budget, and dropouts (late callbacks plus underruns the audio system reports, so one glitch can count twice). With no device open it shows the setup error or "No audio device running".
- In a `--mock-device` run a note says choices do not reach a sound card.

### Appearance

- **Theme:** Midnight (default), Daylight and Harbour (theme ids `openmixer.dark`, `openmixer.daylight`, `openmixer.harbour`).
- **Density:** Automatic, Roomy or Compact. Automatic follows the window: Roomy where it is tall enough, Compact in a smaller one. Theme and density switch immediately and are saved.

### Library

- **Watch folders:** add a folder (music in it is added and analysed), remove a folder (keeps its tracks and deletes no files), **Scan now** with scanning status. Removing a watch folder does not delete audio files.
- **Scan when OpenMixer starts** applies at the next start. **Scan again every** 1 to 1440 minutes (default 5) applies to the running library when changed.
- **Import from another program** reads the other program's files without writing them and keeps what is already in OpenMixer. Supported sources: **iTunes / Music Library.xml**, **Rekordbox XML**, **Traktor collection.nml**, **VirtualDJ database.xml**, **Serato library folder**, and **Engine DJ library folder**. Choose a file or folder, then follow the progress line; skipped or invalid entries are under **What did not come over**. The page also lists which importers are registered.
- An in-memory library (no file) cannot use watch folders, scanning or import.

### Sync

- **Lock to the leader** mode: **Tempo only**, **Tempo and beat** (default), **Tempo and bar**, **Tempo and phrase**. Each mode shows a note describing it. Phrase mode also moves a follower that is a bar or more off the phrase there in one step, except inside a loop or when the target is outside the track. A loop shorter than half a beat on either deck keeps the tempo matched without nudging the phase, and when the leader stops the follower stays at the matched tempo.
- **Keep sync on:** **When the deck is paused**, **After a hot cue or a jump in the track**, **When a new track is loaded** (all on by default).
- Sync matches a follower deck to a leader, including half/double tempo choices; a MIDI map can also edit these settings. See [docs/features/sync.md](features/sync.md) for leader selection and details.

### Automix

Off at every start; nothing is mixed automatically until you turn it on. The style, length and queue you chose are kept.

- **Automix on**, **Style** (Auto, Crossfade, Bass swap, Echo out, Cut, Stem bridge), **Transition length** (Auto, 8, 16 or 32 beats; stored default 16).
- **Queue** source: **Whole library** (shuffled), **Current search** (the library search, live), or a playlist/folder in its order wrapping at the end.
- **Smart pick** prefers matching key and tempo; **Largest tempo gap** is 0–20% (default 6%); **Start the next track by itself when the playing one nears its end**.
- The top-bar strip has Off/On, the length chip, next-track/state text, progress/remaining, Start, Skip and Cancel. Moving a control or pausing, loading or seeking a deck cancels a running plan; loops do not, and a looped outgoing deck does not lengthen it. Three separate audio dropouts on the mixing decks during one transition cancel it and turn Automix off. Three consecutive load failures turn it off. Unverified by ear.

### Recording

- **Folder** (typed or Browse; empty means the default `<music folder or home>/OpenMixer Recordings`), **Format** (16-bit, 24-bit default, 32-bit float), **Stop a recording that runs the disk below 200 MB** (on by default).
- Changes apply to the next recording, not one in progress. Recordings are WAV files, split into `-partN.wav` parts before the 4 GiB WAV limit and where the sample rate changes; each part is written as `name.wav.part` and renamed when it is finished, so a folder scan never takes a growing recording (a crash leaves the `.part`, named on the next start). Stopping sends a desktop notification with the path/parts or error. Quitting stops and finishes a recording that is still running.

### Turntables

Control one deck with a turntable playing **OpenMixer timecode** (other makers' timecode records are not read). Export the timecode as a WAV on this page, then cut or burn it, or play it from a phone or a second computer into a line input. Turn on **Control a deck with timecode vinyl** and choose the **Deck**, **Input device**, **Input channels** (the pair you are wired to) and **Record length** (**Latency correction** trims a deck that trails or leads the needle). The page shows what the input reads and what to fix.

- **Mode:** **Absolute** follows the needle's position and speed; **Relative** follows speed and movement only, so hot cues and loops stay where you put them; **Internal** leaves the deck alone; **Thru** mixes the input into the master for ordinary records, and needs an input device chosen by name.
- The controlled deck shows a chip with the signal state and an **ABS / REL / INT** switch. While the record drives a deck, **Sync** does not change its tempo, and other decks can sync to it. When the turntable lets go, the deck keeps the platter's last steady speed.
- Not tried with a real turntable or interface. See [DVS](features/dvs.md).

### Video

Turn on video mixing, then give each of decks A to D a clip: a PNG picture, a folder of PNG frames or a video file (video files need `ffmpeg` installed, or `OPENMIXER_FFMPEG` set to it). Choose a clip with **File…** or **Folder…**, type its path, or drop it on the deck's row. The picture follows the deck's position and the crossfader fades between the clips on its two sides. The page shows a preview, and **Open output window** puts the mixed picture on a second display (fullscreen if you turn that on). The computer is asked not to sleep its displays while that window is open or a deck is playing. On Wayland only a fullscreen output can be put on a chosen display. Video has no sound. See [video](features/video.md).

### MIDI

- **Input devices:** **All inputs** is on by default; turn it off to choose devices individually. The list is polled so a controller plugged in while the page is open appears within about a second. A device that is replugged or does not open at first is retried on the same poll. If the MIDI backend failed to start, the page says MIDI is unavailable and points at the terminal. Two identical controllers are listed as `Name` and `Name #2`. Unplugging one releases the buttons it held.
- **Controller map:** shows the map file in use; **Load map file…** (JSON), **Load the current map**, **Use the default map**. Default map: `<user config>/OpenMixer/controller_map.json`; learned bindings go to `<user config>/OpenMixer/midi-user-map.json` when no map file is set. A map that does not load is reported here and in the top bar, and is copied to `<file>.bad` before anything is saved over it. A save over a file that was never loaded keeps it as `<file>.old`, and every save keeps the previous file as `<file>.bak`.
- **Built-in maps:** a new install has no bindings. **Generic 2-deck, 4-channel mixer** and **Generic 8 knobs, 8 pads** copy that map into the settings folder, load it and make it the map in use; learned bindings are saved into the copy, and using the button again keeps it (delete the file for a fresh copy). The layouts are generic, so check the controls against your controller.
- **MIDI learn:** pick a target, press **Learn**, then move a control on the controller; a finished learn saves the live map and reports where or why no control arrived. **Cancel learn** or leaving the page stops waiting. Learnable targets cover deck transport/tempo, mixer channel controls, sync, stem controls and every sampler pad's trigger, gate, volume, pitch and mode. Learned sampler pad targets default to useful ranges (volume 0..1.5, pitch -12..12, mode 0..2); MIDI changes to pad settings last for the session, while pad edits in the drawer store them in `sampler.json`. Targets also include jog wheels, library browse and **Load into Deck**, and **Shift**.
- **Control type and soft takeover:** **Control** says how to read the control being learned; **Automatic** suits buttons and ordinary knobs, choose an encoder type for endless knobs. **Soft takeover** ignores a knob or fader until it reaches the value on screen.
- **Shift layer:** bind a button to **Shift**, then hold it while learning another control to give that control a second function.
- **Recording and going live:** controllers start or stop these once per press, and the page names what the loaded map can start or stop.
- **HID controllers:** the page lists HID devices in use and why one would not open.

### Mapping

- The binding table with a text/group/channel filter, add, duplicate, delete, undo/redo, and an edit form that shows parse errors as you type and refuses **Apply** while invalid.
- Learn selected or **Learn new binding**, **Save** (writes a `.bak`), **Import**/**Export** JSON controller maps, **Reset** (asks first), conflict resolution (**Keep first**/**Keep second**), and a MIDI monitor polled twice a second (newest first). Edits reach the running mapper at once; undo history lasts for the window session. Each binding has **Invert**, **Soft takeover** and **Shift layer** boxes.

### Plugins

- **Folder:** default `<user config>/OpenMixer/plugins`; **Reload the plugin folder** loads shared-library (C ABI) plugins (`.so`, `.dll`, `.dylib` exporting `openmixer_plugin_entry`) and lists failures with reasons.
- **Built-in plugins:** the example **Gain** plugin can be loaded and unloaded from the page.
- **Plugin slots:** the page has a slot per deck and one on the master. Pick a loaded plugin there and it processes that channel (or the master); **Bypass** passes the slot dry and **None (dry)** removes it. The slot is stored in `plugins.slots` and filled again after the plugin loads, the folder reloads and the app restarts; a slot whose plugin is not loaded says so and passes dry. With `--no-plugins` nothing is loaded and the page says so.
- **Loaded plugins:** each row shows the plugin's name, where it sits with its cost and any fault, and reported latency (for example `Latency 128 fr / 2.9 ms`), and has **Window** when the plugin has its own window, **Parameters** for the generic slider panel with per-parameter **Reset**, and **Unload**. The engine compensates for it: the other channels, the sampler and the headphone cue are delayed to match the slowest channel, so decks stay in time (up to 1 second of plugin latency; more plays late). Playheads and waveforms can lead the sound by the same amount. A plugin that stops or writes invalid audio is bypassed and the header says so; the sound passes dry and the slot can be restarted by choosing None and the plugin again. A plugin's own window embeds on X11, floats on Wayland or falls back to the parameter panel; this path is unverified on a real display, as under the old window.
- **Problems:** what failed to load or was refused on the last load is listed on the page with its reason, and the notice gives the count. Plugins run inside OpenMixer, so a plugin that crashes stops the music. A file that took the app down while loading is skipped on the next start and listed there with **Try again**.
- **CLAP plugins** appear only in builds with the `clap` feature (not the default or the packaged build). The page has the standard-folder switch, shows found `.clap` files (subfolders to a depth limit, file symlinks, and `CLAP_PATH`) and asks you to accept the in-process warning, which says that a crashing plugin stops the music; **Withdraw acceptance** unloads the CLAP plugins again. Plugin themes are counted on the page; a newly loaded plugin's theme appears in Appearance after the next start.

### Stems

Stems split a track into drums, bass, vocals and other. Two paths exist:

- **Prepared (offline) stems** are the high-quality path, cached under `<library folder>/stems` beside the library database. A replaced track file or a new model makes the old stems count as not prepared, so prepare the track again. A preparation running while a deck separates live pauses until the decks are done. Real separation needs an `onnx` build with the ONNX Runtime library and the htdemucs model: final 1.0 installers include `onnx` and the pinned CPU runtime; alpha packages and the default build have `onnx` off, so the page reports separation unavailable until you build/install with it. The model manifest and weights are not bundled in the repository or packages.
- **Live stems** (ADR 0010) separate while a track plays; the preference is on by default, live stems start when a track loads without cached stems, and the first seconds after a load or seek use the full mix. They need an `onnx` build with the runtime and the model; without them the deck shows why live stems cannot run (for example `This build can't split stems while playing.`). **--mock-stems** and `--demo-scene=stems` use the mock separator.

The **Stems** settings page:

- **Live stems:** status line, **Split stems while playing** switch, **Processor** (Automatic, CPU and the graphics devices; the default build lists CUDA (NVIDIA), Graphics card, ROCm, Core ML and DirectML disabled because no GPU provider is built in, while a Linux `--features ep-cuda` build offers CUDA and Graphics card, not yet run on GPU hardware), **Quality** (Automatic/Full; shorter tiers are not hosted yet and are disabled), memory in use (whole app, Linux only), **Test speed again**.
- **Stem model:** state line; when a model manifest is installed beside the library, it shows the licence text and **Accept licence and download** (nothing is fetched before you accept) or **Cancel download** while downloading. Model weights are not bundled.
- **Cache:** used and cap, **Cache size (GB)** 1–1000 (default 20), **Prepare stems for newly analysed tracks** (off by default; only newly analysed tracks after the library opened), **Load a track's stems with it (from the next start)** (on by default), **Clear stem cache…** with an inline confirmation that removes every prepared set.
- On a deck's **Stems** tab: status, **Load stems**/**Stems off** (only while the deck is stopped), **Prepare**, **All on**, and per-stem mute, solo, volume and filter controls (filter reads Off, Low-pass or High-pass with depth). A Live chip shows whether live stems are active. While live separation is pending, stem changes (from the window, a controller or Automix) are queued and shown as queued. If live stems stop (switched off or restarted, failed, or too slow for this computer) the deck goes on with the plain track, the stem controls disable and a note says why.
- Stems and live stems have been tested headlessly and on synthetic audio only; they have not been listened to by ear.

## Preferences, data and environment variables

Default locations use the OS user config folder (`dirs::config_dir()`: on Linux usually `~/.config`, on Windows `%APPDATA%`, on macOS `~/Library/Application Support`):

| What | Default location |
|---|---|
| Preferences | `<config>/OpenMixer/preferences.json` |
| Library database | `<config>/OpenMixer/library.db` (legacy `<data>/OpenMixer/library.db` is used when the new file does not exist yet) |
| Plugin folder | `<config>/OpenMixer/plugins` |
| Controller maps | `<config>/OpenMixer/controller_map.json`; learned `midi-user-map.json` |
| Sampler bank | `<config>/OpenMixer/samples` (`sampler.json` and samples) |
| Recordings | `<music folder or home>/OpenMixer Recordings` |
| Prepared stem cache | `<library folder>/stems` |

Environment variables read by the current app:

- `OPENMIXER_PREFS`: preferences file path (demo runs redirect preference saves to a scratch path instead).
- `OPENMIXER_LIBRARY_DB`: library database path.
- `OPENMIXER_THEME`: session theme override (`openmixer.dark`, `openmixer.daylight`, `openmixer.harbour`).
- `OPENMIXER_LOG`: stderr log level (`error`, `warn`, `info` default, `debug`, `trace`).
- `OPENMIXER_MOCK_STEMS`: non-empty uses the mock stem separator.
- `OPENMIXER_ORT_DYLIB`: ONNX Runtime library to load in an `onnx` build (`ORT_DYLIB_PATH` is the fallback).
- `OPENMIXER_DEMO_TRACK`: the audio file for `--demo-scene=track`.
- `OPENMIXER_BENCH_OUT`: bench report path for `--ui-bench` (default `ui-bench.json` in the scratch folder).
- `OPENMIXER_STEMS_DEVICE`: compute device override for stems (`auto`, `cpu`, `cuda`, `rocm`, `coreml`, `directml`; in the default build only `auto` and `cpu` are available and any other choice falls back to CPU with one log line. A Linux build with `--features ep-cuda` registers CUDA for `auto` and `cuda`; it has not been run on GPU hardware).
- `OPENMIXER_STEMS_ORT`: ONNX Runtime session option overrides for debugging in `onnx` builds.
- `OPENMIXER_FFMPEG`: `ffmpeg` executable path in builds with the `ffmpeg` feature.

The waveform palette names (`low-band`, `colour`, `three-band`, `mono`, `colour-blind`) exist in `om-ui`, but the current Tauri window's strip ink is fixed to Low-Band; `OPENMIXER_WAVE_STYLE` is not read by the app (it is only used by the `om-ui` example).

## Known limits and where to check hardware

- **Pre-release and unverified on hardware.** The code is tested headlessly on Linux on a host with no display, GPU, MIDI device or real audio session. Audio quality, latency under load, MIDI controllers, record/play behaviour, loudness meter accuracy beyond partial EBU conformance vectors, desktops notifications and media keys all need a real machine check. The checklist is [docs/testing/hardware-checklist.md](testing/hardware-checklist.md); known gaps are tracked in the [open issues](https://github.com/massive-development/openmixer/issues).
- **Platforms.** Linux is the main development and test platform. The release binary has passed a first-start smoke check in CI; the installed Windows and macOS packages have not been run or checked by hand. The packaging workflow runs that smoke on tag and dispatch runs only. WSL needs `WAYLAND_DISPLAY=`.
- **Packaging.** No stable release is published yet; packaged artifacts are unsigned unless keys/secrets are configured, macOS is not notarised without credentials, and the app inside the Windows installer is not signed even when the installer is. See [docs/packaging.md](packaging.md) and [docs/releasing.md](releasing.md).
- **Unheard features.** Stems and live stems, Automix, recording, sampler playback and varispeed/key-lock have not been judged by ear. Media keys may show next/previous/seek buttons the app ignores. System notifications require a desktop notification service. Plugin own-window support is unverified on a display.
- **Core gaps.** Real stem separation requires `--features onnx`, the ONNX Runtime library and a downloaded model: final 1.0 packages include the runtime (alpha packages omit stems); CLAP requires `--features clap` and is off in packages built by `tools/package.sh`. Stem GPU providers are not built in by default; the opt-in `ep-cuda` feature on Linux adds CUDA and is unverified on GPU hardware. The old GPUI-only flags `--demo-automix` and `--demo-record` stage nothing here (they run as mock/scratch demo runs).
