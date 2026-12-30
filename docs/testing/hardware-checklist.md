# Hardware checklist: platform refresh

Everything in the platform refresh (#218 to #229, #241, #250) was built and tested headless on a host with no display, GPU, MIDI device or audio session. This list is what a person has to confirm on real hardware. Tick a box only after you saw it work. Write what you saw next to any item that fails and open an issue per failure.

Use a scratch preferences file and library so your real data stays untouched:

```bash
export OPENMIXER_PREFS=/tmp/om-check/prefs.json
export OPENMIXER_LIBRARY_DB=/tmp/om-check/library.db
mkdir -p /tmp/om-check
```

Build the full app once (Linux build needs `libwebkit2gtk-4.1-dev`):

```bash
(cd crates/om-ui-tauri/web && npm ci && npm run build)   # writes web/dist, embedded by the cargo build
cargo build -p openmixer --features clap
```

## 0. Automated gates not yet run on real hardware

- [ ] `cargo run -p openmixer -- --smoke` exits 0.
- [ ] The 10-minute gate: `cargo test -p openmixer --test ui_gate -- --ignored` passes. (The weekly `soak` CI job runs it on the mock device and has passed since 2026-11-01; run it here on a quiet machine too.)
- [ ] `cargo test --workspace` passes on a quiet machine (no other builds running). Note any test that still fails; several timing tests flaked under load during the refresh.
- [ ] Optional leak check of the CLAP path: `tools/clap_leak_check.sh` reports 0 definitely lost, 0 indirectly lost.

## 1. Window and look (UI rewrite: #223, #229, #222 UI, CLAP panel)

The window is the Tauri window with a Svelte front end; the GPUI window these checks were written for is gone, and the items below cover the Tauri window unless noted.

- [ ] The window opens at 1600 × 960 (`tauri.conf.json`) and fits a 1080p display; resize it to the minimum (`main_layout::MIN_WINDOW`, 1280 × 720) without clipping.
- [ ] Capture the window (`import -silent`, ImageMagick) and compare it with `docs/screenshots/` (virtual-display captures at 1600x960). Look for: spacing, fonts, colours, dark and daylight themes, the settings tabs, the library table, dialogs.
- [ ] Dark and daylight themes both apply to the buttons, inputs, table, tabs and dialogs (the front end styles only from the `--om-*` theme variables).
- [ ] Cover art (#338): deck headers and the library Art column show real covers; a track with no usable cover shows the placeholder tile; a cover added, removed or replaced in a track file refreshes after a rescan, without a restart (a removed cover shows the placeholder).
- [ ] Library: the track table scrolls smoothly with a large library, sort arrows show, row selection works, the sidebar tree selects folders and playlists.
- [ ] Mixer strip (#379, #154): a channel's `Cue` button lights and the cued channel is heard in the headphones, `MIX` and `VOL` under the master act on the phones, and the meter beside the knob column reads well at arm's length in a dark room.
- [ ] Pads (#155): loop, one-shot, gate and loop-mode sampler colours tell apart on the real display, in the dark and daylight themes, and a playing sampler pad is obvious.
- [ ] Buttons fire on click release (this changed from press); a drag off the button cancels.
- [ ] Keys: `/` focuses library search and does not type a slash; typing searches as-you-type after a short debounce, Enter commits at once, Escape clears it and returns focus; focus stays in the box while results arrive, stale replies do not overwrite newer text, and leaving the box does not cause a row click to select the wrong row; while a search is pending/in flight the toolbar and row actions wait (and naming returns the box to the previous query, not the playlist name); sidebar rows move with ArrowUp/ArrowDown/Home/End; Up/Down move table selection, Enter loads, `p` prepares stems and Ctrl+C copies; keys 1 to 8 trigger sampler pads only when no text field is focused, and type digits when the search box or a settings field is focused.
- [ ] Dialogs: clear stem cache, reset mapping, and leave with unsaved mapping each ask before acting and Cancel does nothing.
- [ ] Notices: the mock-device notice shows in the top bar, and the settings pages show their status messages.
- [ ] Keyboard-only: Tab reaches every control in settings and the library; focus rings are visible.
- [ ] Narrow window (#333): at the minimum window the deck read-outs, tabs, pads, loops and transport stay inside their deck columns; in a deck column of 400 px or less the tabs take a row of their own and the Stems tab covers the loop row, which stays on Cues.
- [ ] Sampler drawer (#327): open and close the sampler drawer at the default and minimum widths without overflow.

## 2. Audio

- [ ] The audio device list shows your real devices and playback works (no clicks, no xruns in the debug panel at the default buffer).
- [ ] Real-time priority (Linux, on by default through the `realtime-dbus` feature; needs `libdbus-1-dev`): run the default build under a desktop with rtkit, and check that xruns drop under CPU load compared with a build without it (`cargo build -p openmixer --no-default-features --features gui-tauri`). Promotion has never been tried on a real desktop. See issue #263.
- [ ] Varispeed (#241, sinc 128): play a tonal track at rates 0.9, 1.0 and 1.08 and compare by ear with the old build (`git checkout` the commit before #246). Listen for pre-ringing at the start and end of a track, aliasing above rate 1 on bright material, and clicks when changing rate, seeking, looping or loading. The last ~130 source frames of a track are known not to play.
- [ ] Key-lock position and sync (#340): with key-lock on, the displayed position matches what plays across rate changes, seeks and loop wraps, and two decks stay locked with sync on.
- [ ] Loop wrap at several rates is seamless; two decks at different rates stay in sync with sync on.
- [ ] Sync modes (#328, #330): on Settings → Sync try Beat, Bar, Phrase and Tempo-only; phrase mode moves to the phrase in one step, half/double tempo matches, and Keep sync on holds across pause, seek/hot cue and load.
- [ ] FX strip and beat-phase lock (#326, #334): open FX from the top bar, switch units, and check mix, parameter and tempo controls change the sound; the gate, flanger and phaser cycles follow the beat grid of the deck their rack follows, including after rate changes or loop wraps.
- [ ] Sampler pads and stems: samples play at the right pitch and length (the resamplers were replaced with rubato). Check a 48 kHz sample on a 44.1 kHz device and the other way round.
- [ ] Live stems (ADR 0010): with `--features onnx`, the htdemucs model installed and its licence accepted, the Stems page shows the live state and Processor/Quality choices (CPU only; no GPU provider); load a track with live stems on, check the countdown and Live chip, queue pad changes while pending, and confirm fallback to the plain mix when unavailable. Not yet listened to.
- [ ] Loudness meter (#222): open the LUFS panel in the top bar. Play a track and check momentary, short-term and integrated LUFS, LRA and true peak look plausible against another meter. Play a hot signal and confirm the true-peak clip lamp. Reset clears the values. The dropped-frames warning must stay off in normal use.
- [ ] Latency readout in the top bar (#149): compare the milliseconds with a loopback measurement, and check that dropouts stay at 0 in a normal set and count up when the machine is overloaded.
- [ ] Optional: run EBU Tech 3341 and 3342 reference files through the meter (obtain them from the EBU). Cases 6 to 8 of 3341 and 5 to 6 of 3342 are the ones not covered by the synthetic tests.

## 3. MIDI (#220, midir backend)

- [ ] With a controller plugged in, the MIDI input list shows it and input reaches the app.
- [ ] Port ids changed: a controller saved by the old backend must be re-picked once. After picking, unplug and replug it and check the saved choice still matches.
- [ ] "Midi Through" and openmixer's own port do not appear in the list.
- [ ] Two identical controllers: note which one wins (known: the first one).
- [ ] Learn mode and a controller map still work with a real device.
- [ ] If you rely on sysex from a controller, note that sysex is ignored (as before).

## 4. Desktop integration (#229)

- [ ] File and folder pickers: the dialogs for the recording folder, the controller map (Mapping and MIDI pages), sampler pads, track loading, Library watch folders and Library import open the system file dialog (`tauri-plugin-dialog`, portal on Wayland) and return the chosen path.
- [ ] Library settings: add and remove a watch folder, run **Scan now**, and check the scan result; change scan-on-start and interval, restart, and check persistence. Import a DJ library from both a file and a folder (including Serato's `_Serato_` folder and Engine DJ's `Engine Library` folder; try Engine DJ both closed and running); check progress and the bounded problems report.
- [ ] Copy: the Copy button and Ctrl/Cmd+C copy the selected tracks; paste into a text editor to check the text.
- [ ] System notifications when a recording stops and when the stem queue empties (#323, #263): on a real desktop check that a stopped recording shows "Recording saved" with its file path (and a split recording its part count and folder; a write failure shows "Recording stopped"), that an emptied stem queue shows "Stems ready" (or the failure wording), and that there is no notification at startup or for an empty queue. Check Linux, Windows and macOS; notifications are disabled in `--smoke`, `--ui-bench`, `--ui-drive-out` and demo runs.
- [ ] Media keys and the desktop now-playing widget (MPRIS on Linux, SMTC on Windows, remote command centre on macOS): Play, Pause, Stop and Toggle drive the lead deck (sync leader, else first playing, else last lead or first loaded deck); Play/PlayPause on an empty deck do nothing, and Pause then Play resumes the same deck; the widget shows that deck's title, artist and playing state, and clearing the track clears the metadata (especially on Windows). Next, Previous and Seek may still appear in the desktop UI because `souvlaki` advertises them, but they are ignored. Check on Linux, Windows and macOS, and that the app still runs when no media session is available. The media worker and control-loop wiring are tested headless with a fake backend (`docs/features/tauri-trial.md#media-keys-and-now-playing`).

## 5. CLAP plugin host (#225, ADR 0007)

Needs a build with `--features clap` and at least one real CLAP plugin (also try the fixture, `examples/plugins/clap-gain-fixture`).

- [ ] A plugin placed in your plugin folder is listed on the Plugins page and loads.
- [ ] First run: the app asks before scanning the standard CLAP folders, and shows the in-process warning before the first CLAP plugin loads; both answers are remembered after a restart (the dialogs are tested headless only).
- [ ] Plugin state: change a plugin's settings, unload and reload it (and restart the app); the settings come back.
- [ ] The Plugins page row and the parameter panel header show the plugin's latency in frames and milliseconds.
- [ ] With a latent CLAP effect on one channel, two beatmatched decks stay aligned on master and in the headphones, and adding or removing the effect does not click.
- [ ] Audio passes through the plugin; bypass works; changing a parameter in the generic parameter panel changes the sound.
- [ ] Plugin GUI on X11: the plugin window opens embedded and is not painted over by the app. This is the main unverified risk in ADR 0007.
- [ ] Plugin GUI on Wayland: a floating plugin window opens; close it and confirm the app does not crash (the plugin must be closed before its parent window is destroyed).
- [ ] A plugin that offers only an X11 GUI on Wayland shows the generic panel.
- [ ] A plugin that crashes or panics in `process` is bypassed without taking the app down (a native crash is not caught, by design).
- [ ] Quit the app with a plugin open: it exits cleanly with no hang.
- [ ] Watch memory while loading and unloading a plugin repeatedly; it should stay flat.

## 6. Library database (#250)

- [ ] Startup, scanning a large folder and analysing tracks are noticeably faster than before.
- [ ] Power-loss behaviour (accepted risk): the library database and analysis cache now use `synchronous=NORMAL` in WAL mode. After a hard power-off, the last few seconds of changes may be missing but the database must open and not be corrupt. Optional: pull the plug during a scan and check it opens.
- [ ] A library created before this change still opens.
- [ ] Play some tracks, open Library → History: the plays appear newest first with deck and time; **Load** loads one (a double-click loads once), a deleted/missing file reports a status error, **Older** and **Newer** reach plays past the first 100 and back to the newest (a rapid double-click moves one page only), leaving and returning to History starts at the newest page, and the history survives a restart.

## 7. Video and projector (#458)

Needs a second display or projector, `ffmpeg`, and two or three short video clips (include one anamorphic clip and one JPEG). None of this has been tried on real hardware. Note whether the desktop is X11 or Wayland and repeat the window items on both if you can.

- [ ] Assign clips with **File…**, **Folder…** and by dropping a file on a deck's row; the drop does not load anything onto an audio deck.
- [ ] Open the output fullscreen on the projector, with **Automatic** and with the display picked by name. It covers the projector, never the DJ's screen.
- [ ] **Wayland:** the fullscreen output lands on the chosen display (try each one). Windowed, the page says the desktop places it.
- [ ] The surround is black with the daylight theme, and there is no white flash when the window opens.
- [ ] Unplug the projector: the output drops to a window on the laptop. Plug it back: it returns fullscreen. With **Automatic**, plug a different display instead: it moves there.
- [ ] **Display sleep:** set the screen to blank after 1 minute. With the output open, and separately with only a deck playing, the screens stay on for 5 minutes without touching the keyboard or mouse; with both stopped they blank again. On Linux check `systemd-inhibit --list`, on Windows `powercfg /requests`, on macOS `pmset -g assertions`.
- [ ] **Loops:** run a 1, 4 and 16 beat loop on a video clip at 640×360 and at your output size. After the first pass the picture loops without freezing, and the other decks' pictures never stutter.
- [ ] **Reverse and scratching:** hold reverse for 10 s and scratch back and forth; note any hitches and how long they last.
- [ ] Hot cue far into a long clip: the old picture holds briefly, then the new one shows; the other decks keep moving.
- [ ] A looping clip on a deck loaded well past the clip's end shows at once.
- [ ] The anamorphic clip has the right shape; a JPEG stays on screen with **Loop clips** off.
- [ ] Four decks with video for 10 minutes: no audio dropouts; note CPU and memory use.

## 8. Turntables (DVS) (#457)

None of this has been tried with a real turntable or interface. See [DVS](../features/dvs.md).

**Without a turntable:** export the timecode (Settings → Turntables → Timecode file), copy the WAV to a phone or a second computer, and connect its headphone output to a line input with a stereo cable. Set **Record length** to the file's length, play it at full volume, and use the player's speed and seek controls as the platter.

- [ ] The Turntables page lists the interface, and with **Input channels** set to the pair you are wired to (try 3 and 4 if it has them) calibration reports nothing.
- [ ] Swap the plugs: it reports swapped. Invert one channel (crossed lead or a phase switch): it reports inverted.
- [ ] **Absolute:** the deck follows speed and position; a needle drop (or seek in the player) jumps the track.
- [ ] **Relative:** the deck starts at once when the record moves, also after holding it for several seconds; hot cues stay where you put them.
- [ ] A 1/4-beat loop or loop roll in relative mode keeps a steady pitch.
- [ ] Sync on the DVS deck does not change its speed; the other deck can sync to it.
- [ ] Turn DVS off (and separately switch to Internal) while playing: the deck keeps the platter's steady speed, not a braking one.
- [ ] A slow brake stops the deck; a dusty or scratched patch does not pause it.
- [ ] A fast backspin is heard backwards and the deck lands where the needle is in relative mode.
- [ ] Reverse or backspin a stem track after muting a stem: the mute applies to the reversed audio.
- [ ] The deck chip shows the state, and its ABS / REL / INT switch works, at your window size and at 1280×720.
- [ ] Unplug the interface and plug it back (also change its sample rate in the system): the input comes back by itself.
- [ ] **Thru:** with **System default** it stays silent and says why. With the interface chosen, play a record for 30 minutes: no clicks, gaps or growing delay.

## 9. DMX output (#479)

None of this has been tried on a real node or fixture. See [DMX](../features/dmx.md).

- [ ] Art-Net output reaches a real node and fixture on the expected universe and channels.
- [ ] sACN output reaches a real node on the expected universe and priority.
- [ ] Turning DMX output off or closing the app leaves fixtures dark.
- [ ] The **Maximum flashes per second** setting (default 3) and the photosensitivity warning behave as expected on real fixtures.
- [ ] Output resumes or reports a clear status after a node is unplugged or its address changes.

## 10. Timecode output (#480)

None of this has been tried with a real desk or LTC reader. See [Timecode](../features/timecode.md).

- [ ] MTC output locks a real desk or DAW at the expected frame rate, offset and full-frame locate.
- [ ] LTC output reads on a real reader or desk; a negative offset shows zero and stopped until the value passes zero.
- [ ] Start, stop, pause, seek, loop and reverse match the desk's display and audio.

## 11. Laser output (#481)

Read [Laser](../features/laser.md) before touching a projector. Use a qualified operator and the hardware emergency stop; never scan an audience.

- [ ] Ether Dream and IDN output reach a real projector or DAC; figures, blanking and disarm behave as expected.
- [ ] The safety gate limits, jitter-neighbourhood check, repeated tracing of small figures, and the Size and Lowest beam limits match the docs.
- [ ] Closing the main window, SIGTERM/SIGINT, an audio stall, and a mapped `laser.disarm` control all disarm or go dark.
- [ ] Loosening a limit while armed disarms; the header ARMED badge is always reachable.

## Reporting

For each failed item, note: the build commit, the OS and desktop (X11 or Wayland), the hardware, and what you saw. The areas most likely to need fixes are the X11 plugin embedding, the visual parity of the UI rewrite, the live-stem and stem-separation listening checks, and the varispeed path by ear.
