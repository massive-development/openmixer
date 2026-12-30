# Video mixing

One clip for each of decks A to D, following the decks' positions and faded by the mixer's crossfader, with a live preview in **Settings > Video** and an output window for a projector or second screen. Off until you turn it on; video has no sound.

## Parts

| Where | What |
|---|---|
| `om-video` | Frames, the mixer, PNG and ffmpeg sources, clip sync and `VideoEngine`. No window, no app state. |
| `openmixer/src/video_service.rs` | The `video.*` target, the `om-video` worker thread, status and the latest frame. `video_service/renderer.rs` owns the engine. |
| `om-engine/src/video.rs` | `VideoLink`: status atomics copied into `EngineSnapshot::video`. |
| `om-ui/src/settings/video.rs` | `VideoSettingsPage` over the `video` preferences section. |
| `web/src/lib/settings/VideoPage.svelte` | The page, its preview and the output window controls. |
| `om-ui-tauri/src/video_output.rs` | The output window: create, place, watch displays, close. `video_output/follow.rs` decides where it goes (pure, tested without hardware). |
| `web/src/VideoOutput.svelte` | What the output window shows: the picture on a canvas. |

## Clips

The source is chosen from the path:

- **PNG file:** a still picture, shown for as long as the deck is past the clip's start. Other pictures (JPEG, BMP, TIFF, …) go through `ffmpeg` and are stills too: an image format, or a stream that ends after exactly one frame.
- **Folder:** its `.png` files, played at the output frame rate in plain filename order, so zero-pad the numbers (`frame-002.png` before `frame-010.png`). At most 100 000 files.
- **Anything else:** a video or picture file, decoded by the external `ffmpeg` program. Anamorphic video is shown at its intended shape.

PNG files over 64 MiB and pictures over 4096×2160 are refused.

Assign a clip in **Settings > Video**: **File…** or **Folder…** on the deck's row, a path typed there, or a file or folder dropped on the row.

### ffmpeg

Nothing is linked: `ffmpeg` is run as a subprocess that writes raw RGBA frames to a pipe. `OPENMIXER_FFMPEG` names the program; otherwise `ffmpeg` on `PATH` is used. PNG clips need neither.

- No shell: arguments are passed one by one, so a file name cannot add options or commands.
- The input is given as `file:<path>` with `-protocol_whitelist file`, so a clip cannot make ffmpeg fetch from the network. `-nostdin` and `-an` are set.
- A frame that takes more than 5 s is an error. A failed clip stays failed (it is not respawned every tick) until **Reload clips** or a path change.
- ffmpeg widens non-square pixels (`scale=iw*sar:ih,setsar=1`), then scales and pads to the output size, and resamples to the output rate.
- Before decoding, `ffmpeg -i` is run once per clip and its report read for the duration and the container format. `ffprobe` is not needed.

## Following the decks

Video decks A to D follow decks 1 to 4 (a two-deck engine leaves C and D without a position). The position is track time, `position_frames / file_sample_rate` from the engine snapshot; a deck with no track has none. The clip frame is

```
index = floor((position - start) * clip_fps)
```

so pause, scrub, hot cues, loops, reverse and tempo changes need no state: the picture is wherever the deck is. Before the start time there is no frame. With **Loop clips** the index wraps past the end; without it the clip ends and drops out.

Each video file has a decode thread of its own, so one clip seeking never holds up the others or the mix. Asking it for a frame never blocks: it answers from memory, else with the frame it showed last, while the wanted one is decoded.

- **Forward:** a few frames are decoded ahead; a jump of up to 2 s reads through the running ffmpeg, anything further restarts it with `-ss`.
- **Memory:** recently decoded frames are kept, up to 160 MiB a clip (about 6 s of 640×360, 1.5 s of 720p or 0.6 s of 1080p at 30 fps). A loop that fits plays from memory after its first pass; a longer one restarts ffmpeg at each wrap and holds the last frame until it arrives.
- **Reverse:** earlier frames are fetched in one read before the playhead reaches them.
- **Length:** taken from the duration ffmpeg reports, so a looping clip opened past its end wraps at once. If the video stream is shorter than that (or no duration is given), the exact length is found by reading the file on the decode thread.

## The mix

Each picture is scaled to fit the output keeping its shape, on black, with a triangle filter: linear interpolation when enlarging, widened by the scale factor when shrinking so fine detail does not alias. A still is scaled once, not on every frame.

Every deck sits on one side of the crossfader: decks 1 and 3 (A and C) on the left, 2 and 4 (B and D) on the right. A channel assigned to the left or right side moves its clip there; thru keeps the natural side, so the crossfader still fades the picture. The pictures showing on one side are averaged, and the output is `left * (1 - x) + right * x`, where `x` is the crossfader position, `0..=1`, taken linearly. The crossfader curve and the channel faders that shape the audio do not apply. A side with no picture leaves the other in full whatever the crossfader says, and with none the output is black.

## Threads

The `om-video` worker owns the engine and renders at the output rate; it is never the control loop or the audio thread. Video files are decoded on an `om-video-decode` thread each. The worker sleeps while video is off; turning video off drops the engine, which kills any ffmpeg child. Stopping waits up to 2 s for the worker and 500 ms for each decode thread, then leaves a still-blocked thread to finish on its own.

While nothing changes (paused decks, stills) the engine does not mix again and the frame keeps its number, so nothing is sent to the preview, the output window or a connector client.

The preview is scaled to fit 640×360 and PNG-encoded only when the page asks, on a worker thread of the window shell, never on the thread that draws the window.

## Output window

**Settings > Video > Open output window** (or start with `--video-output`) opens a second window that shows only the mixed picture, letterboxed. **Output display** picks where it goes; **Automatic** takes the first display that is not the primary one, and moves to one that is plugged in later. With **Fullscreen** on it covers that display. Around the picture it is black in every theme (`--om-video-matte`). In the window, `F` or a double click switches fullscreen and `Escape` leaves it. Closing the main window closes it too. The window opens without taking the keyboard from the main window, so on a single display a fullscreen output can open behind it: switch to it with Alt-Tab, after which its keys work.

- **Unplugging:** when its display goes, the window becomes a normal (not fullscreen) window on the primary display, so it does not cover the DJ's screen, and returns when the display does. A chosen display that is absent at opening is waited for the same way. With **Automatic**, a different display plugged in instead of the lost one is taken too; a display that was already connected is not. Displays are checked once a second.
- **Display identity:** name and position. A display that comes back elsewhere is matched by name when only one secondary display has it; the primary is never matched by name, because alike monitors share one.
- **Wayland:** apps cannot place their own windows there. A fullscreen output goes to the chosen display (through GTK's `fullscreen_on_monitor`); a windowed one opens where the desktop puts it, and the page says so.
- **Display sleep:** while the output window is open or any deck is playing, the window shell asks the system to keep the displays awake ([`keepawake`](https://crates.io/crates/keepawake): `org.freedesktop.ScreenSaver` and a logind idle inhibitor on Linux, `SetThreadExecutionState` on Windows, IOPM assertions on macOS). Where the desktop has no such service it logs a warning and carries on. It does not stop a lid close or a manual lock.
- **Frames:** the window pulls frames from the video worker, at most one per screen refresh and only when there is a new one. Up to 1280×720 they are raw RGBA. Larger ones are converted to I420 (BT.709, limited range, 1.5 bytes a pixel) on the command's thread and drawn with WebCodecs `VideoFrame`, so colour has half the resolution there; a webview without `VideoFrame` gets RGBA. Nothing is compressed, and nothing runs on the audio or control threads.
- **Threads:** the `SettingsHost` is thread-local to the window's thread, so `async` commands read frames and the output choice from the `VideoFeed` app state instead.

## Settings

The `video` section of `preferences.json` (version 8):

| Key | Default | Range |
|---|---|---|
| `enabled` | false | |
| `deckAPath` … `deckDPath` | empty (no clip) | |
| `deckAOffsetSeconds` … `deckDOffsetSeconds` | 0 | 0 to 86 400 |
| `loopClips` | true | |
| `width` | 640 | 160 to 1920 |
| `height` | 360 | 120 to 1080 |
| `fps` | 30 | 1 to 60 |
| `outputDisplay` | empty (automatic) | a display id, `name@x,y` |
| `outputFullscreen` | false | |

Edits apply live. A new path or output size reopens the clips; a new start time or loop setting only re-times them.

## Ids and state

- `video.enable`: 0.5 or more enables, below disables. It changes the running state, not the stored setting.
- `video.reload`: 0.5 or more reopens the clips; ignored while video is off.
- Read-only `video.enabled`, `video.frames` (frames rendered), `video.ready.a` to `video.ready.d`.

## Status and preview

Each deck reports `empty` (no clip), `idle` (clip open, no track), `loading` (the first picture is still being decoded), `waiting` (before the start), `showing`, `ended` or `failed` with the reason. A missing ffmpeg also gives a hint naming `OPENMIXER_FFMPEG`. The page reads status about 4 times a second and the frame about 8 times a second while it is open and visible, so the preview is choppier than the output rate. The frame arrives as base64 PNG and is shown through a `blob:` URL, which the window's content policy allows.

## Tests

- `om-video/tests`: frames, sources, sync and the engine. ffmpeg behaviour, the decode thread included, is tested against a fake script; the frame cache and the decode planner have unit tests beside them.
- `om-ui-tauri`: the display follower, the output window against a fake window system, and the keep-awake rules against a fake system.
- `openmixer/src/video_service/tests.rs`: PNG clips in temp folders with set deck positions: mixing, the four decks and their crossfader sides, the preview size, offsets, looping, live setting changes, reload, bad paths, the ids, the snapshot and the worker.
- `web/src/lib/settings/video.test.ts`: the page's wording, frame decoding and request guard.

## Limits

- No output to other software (NDI, Spout, virtual camera).
- The output window has not been tried on real hardware: no second display or projector, cable unplugging, or Windows/macOS run. On a virtual X server with `openbox`, the running app opened fullscreen on a chosen RandR monitor, parked in a window on the primary when that monitor was removed, returned fullscreen when it came back, answered `Escape`, `F` and double click, and exited cleanly. Only one monitor existed at a time, so two displays side by side are covered by unit tests only.
- Measured there with software rendering, release build, one deck playing, on a shared 12-core machine at load average 2 to 4: the main window drew 57 to 60 fps with the output closed or at 640×360 and 1280×720, and 57 to 59 fps with a 1920×1080 output; the output got about 30, 29 and 28 fps. As RGBA, 1080p reached only 16 fps: moving 8 MB a frame into the webview was the limit. Runs at load 6 to 8 were much worse and noisier. A debug build manages only about 3 fps at 720p. Check this on real hardware before relying on a large output.
- No audio from video files.
- The ffmpeg tests use fake programs. A real `ffmpeg` (7.0.2, static, Linux) was run by hand on small generated MP4 and JPEG clips: looping, stills, anamorphic shape and a video stream shorter than its container. Large files, other codecs and playback smoothness have not been measured.
- The Wayland path and the display inhibitors have not been run on a real desktop.
- Large output sizes are costly: mixing and scaling run on the CPU. Measured on an x86-64 container in a release build: encoding a textured 1920×1080 frame as PNG takes about 16 ms and 4 MB (the reason the preview is encoded off the window's thread at 640×360), scaling a 4K still to 1080p about 37 ms (once per still; a 4K PNG sequence cannot keep a high frame rate) and 1080p to 720p about 11 ms. Re-measure with `cargo test --release -p om-video --test frames -- --ignored --nocapture`.
- Four video files at once run four ffmpeg processes, and their frame caches can reach 640 MiB together.
- `video.*` ids are not in the MIDI learn list.
