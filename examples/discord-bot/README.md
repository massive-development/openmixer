# Reference Discord bot for the OpenMixer connector

This example shows how a **user-run** Discord bot can consume OpenMixer's local
connector: subscribe to performance events over SSE and stream the master
output into a Discord voice channel through ffmpeg.

OpenMixer ships **no bot and hosts nothing**. The connector is a local HTTP
server that only listens on the loopback interface while you enable it in
**Settings → Connector**. This example is a reference for bot developers: it is
not compiled into the app and never runs unless you run it yourself.

## Who is responsible for what

The bot's operator is responsible for the music they play and broadcast
(licences) and for the terms of service of the platform the bot connects to
(Discord or anything else). OpenMixer only provides the local connector and
this reference consumer. See `docs/features/connector.md` for the same notice.

## Setup

Needs Node 22.12 or newer (required by `@discordjs/voice`).

```bash
cd examples/discord-bot
npm install discord.js @discordjs/voice libsodium-wrappers
export DISCORD_TOKEN="your bot token"          # from the Discord developer portal
export OM_CONNECTOR_URL="http://127.0.0.1:8788" # default
export OM_CONNECTOR_TOKEN="…"                   # copy from Settings → Connector
node bot.mjs --voice-channel-id 123
```

The bot joins the given voice channel, sends OpenMixer's master output
(`GET /audio.ogg`) into it, and logs the `setStart`, `setEnd`, `deck` and
`broadcast` SSE events. Posting them to a text channel is left to you.

## What the example covers

- **Events:** a `fetch`-based SSE reader on `GET /events` using the
  `Authorization: Bearer` header; reconnects every 3 s.
- **Audio:** `/audio.ogg` is already Ogg Opus 48 kHz stereo in 20 ms packets,
  which is what Discord carries, so it goes to `@discordjs/voice` as
  `StreamType.OggOpus` with no ffmpeg and no re-encoding. The token stays in a
  request header, never on a command line. The player tolerates a few seconds of
  network gap; when the stream ends (OpenMixer quits or the connector restarts)
  the bot connects again.
- **Error handling:** connection failures, 401 (wrong token) and 503 (not ready
  or too many clients) are reported and retried; a rejected Discord token stops
  the bot. One bot takes two of the connector's client slots (events and
  audio), three with video.

## Video

OpenMixer exposes the mixed video output as `GET /video.mjpg` (a
`multipart/x-mixed-replace` stream with `image/png` parts) and `GET /video.png`
(single latest frame). Discord's bot API cannot "Go Live" on its own; a bot can
use the video stream with ffmpeg as it would any camera or RTMP source (or
pipe it to OBS). The example does not do this by default. Run

```bash
node bot.mjs --video-file out.mp4
```

to record the mixed video (ffmpeg on `PATH`; it is used only by this example,
not by OpenMixer). The bot strips the multipart framing and feeds the PNG bytes
to ffmpeg as `image2pipe`, stamped with their arrival time because frames come
at an uneven rate. Ctrl-C closes the file. An existing file is not overwritten.

## What has been checked

Against a running OpenMixer on a mock audio device, with the real
`@discordjs/voice` player and Ogg demuxer but a stand-in for Discord: audio
packets at 50 per second, events, a connector restart, a wrong token and video
recording. **Not** checked: a real Discord login, voice connection or
encryption.
