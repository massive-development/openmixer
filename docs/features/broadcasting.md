# Live broadcasting (Wave 8)

Sends the master output to an Icecast-compatible server as Ogg Opus. Built and tested against a loopback mock server only; see [Limits](#limits).

## Audio path

- `om-broadcast` (`Broadcaster::create() -> (BroadcastTap, BroadcastControl)`). The tap is in `DjEngineAudio` and takes the same final master block as the recorder and the loudness meter; the control is `DjEngine::broadcast()` / `broadcast_handle()`.
- Audio thread: one relaxed atomic load while off. While on air, interleaved `f32` pushes into a preallocated `rtrb` ring (2 s at 96 kHz, 4 s at 48 kHz). Frames that do not fit are dropped and counted. No allocation, lock or I/O (`om-broadcast/tests/realtime.rs`, `om-engine/src/alloc_guard.rs`).
- Worker thread: resample to 48 kHz if the device runs at another rate (it may change while on air), encode Ogg Opus, send as an HTTP source client: `PUT <mount>` with Basic auth and `Ice-Name`, `Ice-Description`, `Ice-Genre`, `Ice-Public: 0`. `http://` is plain; `https://` is rustls with the `webpki-roots` bundle and certificate verification.
- Timeouts: 5 s to connect, 5 s per socket read or write, 10 s for the handshake.
- **Reconnect** (`Reconnect` in `BroadcastConfig`): a connection that drops after the server took the stream is set up again, after 1, 2, 4, 8, 16 and then 30 s, for ten tries (about three minutes); a connection that lasted 30 s starts the count again. Audio while away is discarded, and each connection sends fresh Ogg headers. A first connection that fails is not retried: that is a settings problem.
- **Stop** never waits for a network timeout. A healthy stream gets up to 750 ms to send its tail; a worker that is connecting, waiting to retry or stuck on the socket is cut and left to exit. Quitting while on air takes the same path.
- Recording and broadcasting are independent: either, both or neither can run.

## Control and state

| Id | Meaning |
|----|---------|
| `broadcast.start \| stop \| toggle` | A value of 0.5 or more triggers (reserved `Namespace::Broadcast`) |
| `broadcast.live` | 1 while the server is taking the stream |
| `broadcast.state` | 0 off, 1 connecting or reconnecting, 2 live, 3 stopped with an error |
| `broadcast.elapsed` | Seconds on air |
| `broadcast.bytes` | Ogg bytes accepted by the socket |
| `broadcast.dropped` | Frames the ring dropped |

The reads come from `EngineSnapshot.broadcast` (`BroadcastSnapshot`, `Copy`, filled from the broadcaster's atomics).

`openmixer::broadcast_service::BroadcastService` is the `broadcast.*` target:

- `start` connects in the background. Without a server, or with settings the broadcaster refuses, it stays off and reports why.
- `stop` ends the sender on a helper thread (`om-broadcast-stop`), so the window and MIDI threads never wait even for the tail. Start and stop presses are ignored until it finishes.
- `toggle` starts when off and otherwise stops (also while reconnecting); after a failure the first press clears the error, the next goes on air again.

## Track titles

Icecast refuses URL metadata updates (`/admin/metadata`) for Ogg mounts, so the title travels in the stream itself: `TITLE` and `ARTIST` in the `OpusTags` header. A change ends the logical Ogg stream and chains a new one with a new serial number on the same connection. The window's control thread picks the deck on air (`broadcast_service/now_playing.rs`): the loudest playing deck by channel fader and crossfader, holding the current one until another is clearly louder, so a deck cued with its fader down is not announced. With nothing audible the last title stays.

## Settings

Preferences version 6 adds the `broadcast` section (`BroadcastPrefs`): `server`, `mount` (default `/openmixer`), `username`, `password`, `name` (default `OpenMixer DJ`), `description`, `genre`, `bitrateKbps` (default 128, clamped to 32 to 256). A stored value the broadcaster would refuse falls back to its default on its own, including a server URL with credentials in it.

The password is stored unencrypted in the preferences file, which is written readable by its owner only (mode 0600 on Unix). `Debug` output redacts it, errors and logs never carry it, and the settings page never receives it back (it only learns whether one is set).

`om_ui::settings::BroadcastSettingsPage` validates each edit by parsing only (no network), stores it and pushes it through `BroadcastHost::apply`. A change applies to the next broadcast; one already on air keeps its settings.

## Window

- **Top bar:** the On air button (`web/src/lib/header/BroadcastButton.svelte`) beside Record reads `Go live`, `Connecting`, `Reconnecting`, `Live 01:15` or `Failed`, and sends `broadcast.toggle`. The tooltip holds data sent, bitrate, dropped frames or the error. It uses the text colour and amber; red stays for recording.
- **Notices:** while reconnecting or after a failure the middle of the top bar says so (`Broadcast failed: <reason>`), and one desktop notification is sent when the connection drops and one when the broadcast fails ([system notifications](tauri-trial.md#system-notifications)).
- **Settings > Broadcast:** `web/src/lib/settings/BroadcastPage.svelte` (`--settings=broadcast`). Fields apply on Enter or when they lose focus.
- Commands: `broadcast_toggle`, `broadcast_settings`, `broadcast_change`; the status is `HeaderState.broadcast`.

## Tests

`cargo test -p om-broadcast` (loopback source server: auth, resampling, rate change, drops, refusals, hang-ups, reconnect, prompt stop, chained titles), `-p om-engine` (no allocation while on air), `-p om-ui` (preferences and page), `-p om-ui-tauri`, `-p openmixer` (service and page host). Nothing connects beyond 127.0.0.1 and nothing plays audio.

## Limits

- Not verified against a real Icecast server, and a successful TLS connection has not been exercised (only a TLS failure).
- One server and one mount; Ogg Opus only; no listener counts.
- Title updates rely on the server and listeners' players handling chained Ogg streams; this is also unverified against a real server.
- A MIDI mapping can send the `broadcast.*` ids, but MIDI learn does not offer them.
