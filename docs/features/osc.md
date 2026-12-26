# OSC output

An **optional** output, off by default, that sends deck, beat and mixer state over OSC 1.0
(UDP) so visuals and lighting software can follow the mix. Modules: `om_connector::OscEncoder`,
`openmixer::osc_service`, `om-ui` `OscSettingsPage`, Settings → OSC (`--settings=osc`, commands
`osc_settings`, `osc_change`, `osc_status`).

## One model with the connector

OSC is built from the same state object that the [connector](connector.md) serves as
`GET /state` JSON, so the two cannot drift. Every JSON leaf is one message: the path of the leaf
is the address, with decks named by letter. The connector does not have to be enabled.

| JSON | OSC address | Type |
|---|---|---|
| `decks[0].state` (`empty`, `paused`, `playing`) | `/openmixer/deck/a/state` | `s` |
| `decks[0].track.id`, `.title`, `.artist` | `/openmixer/deck/a/track/id`, `/title`, `/artist` | `i`, `s`, `s` |
| `decks[0].bpm`, `.effectiveBpm`, `.effectiveRate` | `/openmixer/deck/a/bpm`, … | `f` |
| `decks[0].beat` (beats since the first downbeat) | `/openmixer/deck/a/beat` | `f` |
| `decks[0].bar`, `.beatInBar` | `/openmixer/deck/a/bar`, `/beatInBar` | `i` |
| `decks[0].positionSec`, `.durationSec` | `/openmixer/deck/a/positionSec`, … | `f` |
| `decks[0].fader`, `.key` | `/openmixer/deck/a/fader`, `/key` | `f`, `s` |
| `mix.crossfader`, `.masterGain` | `/openmixer/mix/crossfader`, `/masterGain` | `f` |
| `video.enabled`, `.readyA`, `.readyB` | `/openmixer/video/…` | `i` |
| `broadcast.live`, `.state` | `/openmixer/broadcast/live`, `/state` | `i`, `s` |
| `recording.active`, `.elapsedSec` | `/openmixer/recording/active`, `/elapsedSec` | `i`, `f` |

Booleans are `i` 0 or 1. A `null` sends nothing: when a deck's `state` is `empty`, ignore its
other values. Beat, bar and tempo from a grid need a track with a beat grid.

The connector's `set` object (and its `setStart`/`setEnd` events) is not sent: sets are followed
by the connector server while it runs, and OSC does not need it to run.

## Sending

Messages travel in `#bundle`s (time tag "immediately") of at most 1400 bytes. At most
**Updates a second** (1–60, default 30) times a second the changed values are sent, and every
value is repeated once a second so a late or lossy receiver catches up.

## Settings

`osc` in the preferences: enabled (off), host (default `127.0.0.1`), port (default 9000) and
rate. There is no control id. Unattended, smoke, drive and demo runs do not auto-start it.

## Security

OSC is unencrypted and unacknowledged. Send it only to a machine you trust.

## Limitations

Not tried with a particular visuals application. Output only: incoming OSC is not read.
