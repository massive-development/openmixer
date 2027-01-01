# Built-in Discord bot (issue #261 follow-up)

An **optional** bot, off by default, that joins one Discord voice channel, plays
the master mix into it and can post set and "now playing" messages. It runs under **the
user's own bot application and token**.

Modules: `om-discord` (the protocol), `openmixer::discord_service` (lifecycle,
`discord.enable`), `openmixer::secret_store` (keychain), `om-ui`
`DiscordSettingsPage`, Settings → Discord (`--settings=discord`, commands
`discord_settings`, `discord_change`, `discord_status`).

## Scope decision (owner, 2026-12-23)

This replaces the earlier "OpenMixer does not ship a bot" decision for Discord
only. OpenMixer now ships an optional built-in Discord bot that uses the user's
own bot application and token. OpenMixer still hosts no bot identity and no
service, and makes no connection to Discord unless the user enables the bot.
The operator remains responsible for the rights to the music played and for
Discord's terms of service; the settings page will not enable the bot until a
checkbox accepting this is ticked, and unticking it switches the bot off.

The [connector](connector.md) stays service-neutral, and `examples/discord-bot/`
remains an example of a separate consumer.

## Setup

1. In the Discord Developer Portal, create an application, open its **Bot**
   page and create the bot token.
2. Paste the token into Settings → Discord, then open the invite link the page
   builds from the token's bot id (scope `bot` and `applications.commands`,
   permissions `3148800`: View Channel, Send Messages, Connect, Speak) and add
   the bot to your server. A bot invited before slash commands existed has to be
   invited again with the current link.
3. Enter the voice channel ID and, for set and "now playing" messages, a text channel ID
   (Discord: Developer Mode, then right-click a channel → Copy Channel ID).
4. Accept the music-rights notice and enable the bot.

Enabling also switches the local connector on for the session, because the bot
reads the audio and track data from it. The connector's stored setting is not
changed, and it stays on when the bot is switched off.

## How it works

- `om-discord` is pure Rust on std threads: Discord's REST API, the gateway and
  voice gateway WebSockets, and UDP RTP encrypted with XChaCha20-Poly1305, with
  Discord's DAVE end-to-end encryption through the `davey` crate (MLS via
  OpenMLS).
- Audio is read from the connector's `/audio.ogg` over loopback, split into
  20 ms Opus packets and sent on; nothing is re-encoded. If nothing arrives for
  10 s (no audio device, a stalled callback) the bot stays in the channel and
  opens the stream again, waiting as long as the connector says the audio is not
  ready.
- Announcements come from polling the connector's `/state` once a second:
  "Set started." and "Set ended after …" at the ends of a
  [set](connector.md#sets), and during one a message for each deck that is
  playing a track not yet announced for it. Switching the bot off (or quitting
  the app) with every deck stopped posts "Set ended." without waiting; while a
  deck is still playing it posts nothing. Titles and artists are escaped, cut to Discord's limit and never ping anyone.
  A message Discord does not take is tried once more, then dropped.
- A helper thread does all starting, stopping and keychain work, so the window,
  MIDI and audio threads never wait for Discord. A dropped link is retried; an
  error that retrying cannot fix (bad token, missing channel) stops the bot and
  is shown on the page. Enabling it again retries.
- **Voice resume:** when only the voice link is lost (a dead socket, or close
  4015, a crashed voice server) the bot opens a new voice WebSocket and resumes
  the same session (opcode 7), keeping the UDP path and the encryption state; it
  does not leave and join again. If Discord refuses the resume, or after three
  resumes in a row without a stable 30 s, it joins afresh.
- **Gateway resume:** when the main gateway connection drops or Discord asks for
  a reconnect, the music plays on over the voice link while another thread
  resumes the session, and missed events are replayed. If Discord refuses the
  resume, or says the session cannot be resumed, the bot logs in again and joins
  afresh.
- **Channel moves:** a bot moved to another voice channel carries on there, also
  across later reconnects, until the bot is switched off; the channel ID in the
  settings is not changed.
- **Closed voice link (4014, 4022):** Discord closes it for a kick, a move, a
  new voice server or the end of a call, so the bot waits up to 3 s for the
  gateway to say which. It follows a move or a new server and stops only when its
  voice state says it was removed. If nothing is said it joins again once; a
  second such close within 30 s, or a join Discord does not answer, stops it with
  the reason.
- If the connector stops or restarts (for example after its port is changed or
  its token rotated) the bot's audio ends and the bot stops with a message.
- The control id `discord.enable` switches the bot for the session without
  changing the stored setting ([control ids](../guidelines/control-ids.md)).

## Commands

At start-up the bot registers four guild slash commands on its server, limited
to members with **Manage Server** or **Administrator**. The bot checks the
member's permissions again when a command arrives and answers ephemerally, so
only the member who ran it sees the reply.

- `/join [channel]` joins the configured voice channel, or the chosen voice or
  stage channel, and starts streaming. Run while connected, it moves the bot
  there; the configured channel ID is not changed.
- `/leave` leaves the voice channel. The bot stays connected to Discord and
  waits for `/join`.
- `/stream [on|off]` pauses or resumes the mix without leaving voice (default
  `on`).
- `/status` says whether the bot is streaming, paused or waiting, and in which
  channel.

## Security

- The token is kept **only in the OS keychain** (Secret Service on Linux,
  Keychain on macOS, Credential Manager on Windows), under service `openmixer`,
  account `discord-bot-token`. It is not written to the preferences, sent back
  to the settings page, or logged. If the keychain refuses it, the token is used
  for this session only and the page says so. On Linux every read or write opens
  its own D-Bus connection, so a lost one does not last.
- Demo runs and automated checks use an in-memory store and never touch the
  user's keychain or start the bot on their own.
- The other settings are in the preferences file's `discord` section
  (`enabled`, `consent`, `voiceChannelId`, `announceChannelId`).
- `deny.toml` ignores five advisories in the OpenMLS tree under `davey`, to be
  removed when `davey` updates it:
  - RUSTSEC-2026-0207, -0208, -0212: only on the post-quantum path, which DAVE
    does not use.
  - RUSTSEC-2026-0620: needs the AVX-512 backend (nightly or explicit cfg).
  - RUSTSEC-2026-0387: a p256 timing side channel in the voice handshake,
    accepted as an interim risk.

## Limits

- **Not yet tried against real Discord.** Tests use local mocks; the DAVE MLS
  exchange is covered by mock tests only.
- Stage channels work without end-to-end encryption, but the bot joins as
  audience: a stage moderator has to invite it to speak.
- A move or kick made while the main gateway connection is down is only seen if
  Discord accepts the resume; after a fresh login the bot joins the last channel
  it knew.
- One server and one voice channel at a time.
- The bot needs the View Channel, Connect and Speak permissions in the voice
  channel, and Send Messages in the announcement channel.
- `/leave` keeps the bot running until it is switched off; slash commands are
  only registered on the server of the configured voice channel.
