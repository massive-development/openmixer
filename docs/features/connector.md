# Connector (issue #261)

The connector is an **opt-in local HTTP server** that lets programs the user
runs themselves — a Discord bot, an OBS plugin, an Icecast re-streamer, any
tool — observe and consume a running OpenMixer session. It is off by default
and opens no socket until it is enabled in **Settings → Connector**.

Modules: `om-connector` (server, auth, events, master audio tap and Ogg Opus
stream, video MJPEG stream, state JSON), the `connector` tap slot in
`om-engine`'s audio path, `openmixer::connector_service` (wiring, control ids,
settings mapping), `om-ui` `ConnectorSettingsPage`, Settings → Connector
(`--settings=connector`).

## Scope decision (owner)

The connector does not log in to any service and never makes an outbound
connection; it provides only the local interface. OpenMixer hosts no bot
service. It does ship an optional [built-in Discord bot](discord-bot.md) (owner
decision, 2026-12-23), which is a separate feature that consumes this interface
and runs under the user's own bot token. The bot's operator or developer is responsible for any
licences needed to play or broadcast music, and for the terms of service of
whatever platform their bot runs on (Discord, Twitch, YouTube, Icecast, OBS,
…). Nothing in the connector itself is Discord-specific.

A reference consumer that shows a user-run Discord bot reading events and
streaming master audio lives in `examples/discord-bot/` (not compiled into the
app, needs Discord credentials only at the operator's own runtime). Its
[README](../../examples/discord-bot/README.md#what-has-been-checked) says what
has been run against a live connector.

## Endpoints

The server binds to `127.0.0.1:8788` by default (host and port configurable).
Every endpoint requires the auth token except `/healthz`. JSON bodies are
versioned with `"v": 1`.

| Path | Auth | Response |
| --- | --- | --- |
| `GET /healthz` | none | `{"ok":true,"v":1}` |
| `GET /state` | token | full JSON state snapshot |
| `GET /events` | token | `text/event-stream`, SSE change events |
| `GET /audio.ogg` | token | live master output, Ogg Opus 48 kHz stereo |
| `GET /video.mjpg` | token | live mixed video, multipart stream with `image/png` parts |
| `GET /video.png` | token | latest mixed frame as a single PNG |

Unknown paths answer `404`, missing or wrong tokens answer `401` (constant-time
token comparison, token never logged), a stream that is not ready answers `503`
with a JSON error and reason, and connections beyond `maxClients` are refused
with `503`.

Requests are HTTP/1.1 GET only; normal requests close after the response and
only `/events` and the stream endpoints stay open. Slow consumers never block
anyone: audio pages and video frames are dropped and counted per client when a
client falls behind, and the tap drops frames (counted, `connector.dropped`)
rather than stalling the audio thread.

Each deck in `/state` carries `beat` (beats since the first downbeat of its grid), `bar`,
`beatInBar` (`null` without a grid) and `fader` (0 to 1). The [OSC output](osc.md) is built
from this same state.

## Events

The service polls the engine snapshot at ~10 Hz on its own thread and emits
SSE events only on change (same-type events at most every ~200 ms):

- `hello` — sent on connect, carries the full state of `/state`.
- `setStart`, `setEnd` — a DJ set began or finished (see [Sets](#sets)); `data`
  is the `set` object of `/state`.
- `deck` — deck id, track, play state, BPM and channel `fader`; not emitted on every
  position or beat tick (read `positionSec`, `beat`, `bar` and `beatInBar` from `/state`).
- `mix` — crossfader, master gain.
- `broadcast` — live/state changes.
- `recording` — start/stop and elapsed time.

Envelope: `{"v":1,"type":"…","atMs":<unix ms>,"data":{…}}`. The connector is
read-only (see [Commands](#commands-open-owner-decision)).

## Commands (open owner decision)

The connector accepts no commands, and nothing below is built or agreed.

Recommendation: stay read-only until a real consumer needs control. Today a
leaked token lets someone listen and watch; with commands it would let them
change what the audience hears.

If control is wanted, the smallest safe shape is:

- its own opt-in (**Allow control**, off by default) and its own token, so that
  read-only tokens stay read-only;
- loopback only: refused when the configured host is not a loopback address,
  because there is no TLS;
- `POST /command` with a short, typed allow-list (`skip` as the automix skip,
  `load` by library track id, never a file path, and possibly play and pause),
  not the whole control-id space, and applied through the same control path as
  MIDI;
- rejection of any request with an `Origin` header (a web page in a browser must
  not be able to send one), a rate limit and a log line per command.

A WebSocket or JSON-RPC API is not needed for this. It would mean a second
protocol to secure, and is worth it only for a client that must send many
commands a second.

## Sets

There is no "set" button, so the connector reads sets off the decks:

- A set **starts** once a deck has been playing for 2 seconds, so a cue stab
  starts nothing.
- A set **ends** once no deck has played for 60 seconds, so a restart or a short
  break ends nothing. Stopping the connector (or quitting the app) ends a
  running set at once.

Only deck playback counts (not the sampler or a live input), whatever the faders
are doing. `/state`, and so `hello`, carries the current or last set:
`"set":{"active":true,"startedAtMs":1766650000000,"endedAtMs":null}`.
`startedAtMs` is when playback began and identifies the set; `endedAtMs` is when
playback stopped, not when the 60 seconds ran out, so both can be a little older
than the event's `atMs`. All clients see the same boundaries. Sets are followed
only while the connector runs: restarting it forgets the last set, and music
already playing then starts a new one. A client that is not connected when a set
ends learns it from `/state`.

## Audio

The connector has its own master tap (`ConnectorTap`, added next to the
recorder, loudness and broadcast taps) so it never competes with the broadcast
ring. When enabled the audio callback does one relaxed atomic load and copies
interleaved stereo f32 into an `rtrb` ring — no allocation, no locks, no I/O,
no logging; a full ring drops and counts. One pump thread drains the ring,
encodes it once to Ogg Opus 48 kHz stereo (the same encoder as broadcasting)
and fans encoded pages out (one 20 ms packet per page, so a consumer can pass
the packets on without re-encoding) to the connected audio clients through bounded
per-client queues. With no audio clients the pump drains the ring without
encoding.

## Video

The mixed video output (deck A to D clips synced to track position, blended by the
crossfader — see [video](video.md)) is served as a multipart stream: the
connector pulls the latest mixed RGBA frame from the video service, PNG-encodes
it once per frame tick (at most 15 fps while someone is watching, 2 fps
otherwise) and writes each frame as a `multipart/x-mixed-replace` part with
`Content-Length`. PNG keeps the encoder pure Rust under the project's
permissive-licence rule; a JPEG path would need the IJG licence allowed in
`deny.toml` and is a deliberate non-goal. While video is disabled or no frame
is ready the video endpoints answer `503` with the reason, and an open stream
stays quiet and resumes when video returns. `/video.png` returns the latest
frame once, for bots that poll instead of streaming. An ffmpeg consumer strips
the multipart framing (the parts carry `Content-Length`) and feeds the raw PNG
bytes as `-f image2pipe -c:v png`; the reference bot in
`examples/discord-bot/` shows exactly that.

## Settings

Settings → Connector: enable toggle (off by default), host and port, token
display with rotate and copy, client cap, and live status (listening address,
connected clients, audio drop counts). The token is stored in
preferences next to the broadcast password (plain file, mode 0600, redacted in
Debug output); it is shown on the page because the operator must copy it to
their bot. The settings page reads status and errors from the service's
settings commands (the `videoStatus` pattern) — the only control id is
`connector.enable`, which toggles the running server for the session without
changing the stored setting.

## Limits

- Tested against loopback clients only (the tests' own, and the example bot and
  ffmpeg against the running app); not yet against real Discord or OBS. No test
  touches a real Discord service.
- No outbound connections, no reconnection logic needed on the app side.
- HTTP/1.1 GET only; no TLS (loopback by default — use an SSH tunnel if another
  host must reach it, and treat the token as a secret).
- No control commands (see [Commands](#commands-open-owner-decision)).
