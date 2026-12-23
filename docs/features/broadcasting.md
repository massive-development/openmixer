# Live broadcasting (Wave 8)

Sends the master output to an Icecast-compatible server as Ogg Opus. Built and tested against a loopback mock server only; see [Limits](#limits).

## Audio path

- `om-broadcast` (`Broadcaster::create() -> (BroadcastTap, BroadcastControl)`). The tap is in `DjEngineAudio` and takes the same final master block as the recorder and the loudness meter; the control is `DjEngine::broadcast()` / `broadcast_handle()`.
- Audio thread: one relaxed atomic load while off. While on air, interleaved `f32` pushes into a preallocated `rtrb` ring (2 s at 96 kHz, 4 s at 48 kHz). Frames that do not fit are dropped and counted. No allocation, lock or I/O (`om-broadcast/tests/realtime.rs`, `om-engine/src/alloc_guard.rs`).
- Worker thread: resample to 48 kHz if the device runs at another rate (it may change while on air), encode Ogg Opus, send as an HTTP source client: `PUT <mount>` with Basic auth and `Ice-Name`, `Ice-Description`, `Ice-Genre`, `Ice-Public: 0`. `http://` is plain; `https://` is rustls with the `webpki-roots` bundle and certificate verification.
- Timeouts: 5 s to connect, 5 s per socket read or write, 10 s for the handshake.
- Recording and broadcasting are independent: either, both or neither can run.

## Control and state

| Id | Meaning |
|----|---------|
| `broadcast.start \| stop \| toggle` | A value of 0.5 or more triggers (reserved `Namespace::Broadcast`) |
| `broadcast.live` | 1 while the server is taking the stream |
| `broadcast.state` | 0 off, 1 connecting, 2 live, 3 stopped with an error |
| `broadcast.elapsed` | Seconds on air |
| `broadcast.bytes` | Ogg bytes accepted by the socket |
| `broadcast.dropped` | Frames the ring dropped |

The reads come from `EngineSnapshot.broadcast` (`BroadcastSnapshot`, `Copy`, filled from the broadcaster's atomics).

`openmixer::broadcast_service::BroadcastService` is the `broadcast.*` target:

- `start` connects in the background. Without a server, or with settings the broadcaster refuses, it stays off and reports why.
- `stop` joins the sender on a helper thread (`om-broadcast-stop`), because it can wait for a network timeout and ids arrive on the window and MIDI threads. Start and stop presses are ignored until it finishes.
- `toggle` starts when off and otherwise stops; after a failure the first press clears the error, the next goes on air again. There is no automatic reconnect.

## Settings

Preferences version 6 adds the `broadcast` section (`BroadcastPrefs`): `server`, `mount` (default `/openmixer`), `username`, `password`, `name` (default `OpenMixer DJ`), `description`, `genre`, `bitrateKbps` (default 128, clamped to 32 to 256). A stored value the broadcaster would refuse falls back to its default on its own, including a server URL with credentials in it.

The password is stored unencrypted in the preferences file, which is written readable by its owner only (mode 0600 on Unix). `Debug` output redacts it, errors and logs never carry it, and the settings page never receives it back (it only learns whether one is set).

`om_ui::settings::BroadcastSettingsPage` validates each edit by parsing only (no network), stores it and pushes it through `BroadcastHost::apply`. A change applies to the next broadcast; one already on air keeps its settings.

## Window

- **Top bar:** the On air button (`web/src/lib/header/BroadcastButton.svelte`) beside Record reads `Go live`, `Connecting`, `Live 01:15` or `Failed`, and sends `broadcast.toggle`. The tooltip holds data sent, bitrate, dropped frames or the error. It uses the text colour and amber; red stays for recording.
- **Settings > Broadcast:** `web/src/lib/settings/BroadcastPage.svelte` (`--settings=broadcast`). Fields apply on Enter or when they lose focus.
- Commands: `broadcast_toggle`, `broadcast_settings`, `broadcast_change`; the status is `HeaderState.broadcast`.

## Tests

`cargo test -p om-broadcast` (loopback source server: auth, resampling, rate change, drops, refusals, hang-ups), `-p om-engine` (no allocation while on air), `-p om-ui` (preferences and page), `-p om-ui-tauri`, `-p openmixer` (service and page host). Nothing connects beyond 127.0.0.1 and nothing plays audio.

## Limits

- Not verified against a real Icecast server, and a successful TLS connection has not been exercised (only a TLS failure).
- No reconnect after a dropped connection, and no notification when a broadcast fails: the button shows `Failed`.
- Stopping, and quitting the app while on air, can wait for the network timeouts.
- One server and one mount; Ogg Opus only; no track metadata updates; no listener counts.
- A MIDI mapping can send the `broadcast.*` ids, but MIDI learn does not offer them.
