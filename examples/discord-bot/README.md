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

```bash
cd examples/discord-bot
npm install discord.js @discordjs/voice libsodium-wrappers
# ffmpeg must be on PATH (it is only used by the example, not by OpenMixer)
export DISCORD_TOKEN="your bot token"          # from the Discord developer portal
export OM_CONNECTOR_URL="http://127.0.0.1:8788" # default
export OM_CONNECTOR_TOKEN="…"                   # copy from Settings → Connector
node bot.mjs --voice-channel-id 123 --announce-channel-id 456
```

The bot joins the given voice channel, streams OpenMixer's master output
(`GET /audio.ogg`, Ogg Opus) into it via ffmpeg, and logs the `setStart`,
`setEnd`, `deck` and `broadcast` SSE events (posting them to the announce
channel is left to you).

## What the example covers

- **Events:** a `fetch`-based SSE reader on `GET /events` using the
  `Authorization: Bearer` header; reconnects with a small backoff.
- **Audio:** ffmpeg is spawned with the token passed only via its `-headers`
  argument (never in a URL query on the command line of a shared shell history)
  and decodes the Ogg Opus stream to 48 kHz stereo PCM for
  `@discordjs/voice`.
- **Error handling:** connection failures, 401 (wrong token), 503 (stream not
  ready — e.g. video or audio disabled) are reported and retried.

## Video

OpenMixer exposes the mixed video output as `GET /video.mjpg` (a
`multipart/x-mixed-replace` stream with `image/png` parts) and `GET /video.png`
(single latest frame). Discord's bot API cannot "Go Live" on its own; a bot can
use the video stream with ffmpeg as it would any camera or RTMP source (or
pipe it to OBS). The example does not do this by default — run
`node bot.mjs --video-file out.mp4` to record the mixed video with ffmpeg
(stripping the multipart framing and feeding PNG bytes as `image2pipe`) as a
demonstration of consuming the stream. Bot developers choose the video path
that fits their stack; the connector only provides the local stream.
