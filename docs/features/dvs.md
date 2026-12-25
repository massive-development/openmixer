# Digital vinyl system (DVS)

Control one deck with a turntable playing **OpenMixer timecode**. `om-dvs` holds the codec, decoder, calibration and mode logic; `openmixer::dvs_service` runs them; the Turntables settings page configures them.

It is tested only with synthetic signals. See [Limits](#limits).

## OpenMixer timecode v1

An original, clean-room stereo signal. Third-party timecode records and files are not supported. At normal speed:

| Channel | Content |
|---|---|
| left | pilot tone, `A·cos(θp)`, 6000 Hz |
| right | position tone, `0.8·A·cos(θs)`, plus a direction marker `0.2·A·sin(θp)` |

The position tone rises linearly with the vinyl position, from 400 Hz at 0 s to 2000 Hz at the record length (default 900 s). Speed scales both phases, backwards too:

- speed = received pilot frequency / 6000;
- position comes from `6000 · f_position / f_pilot`, so it does not depend on speed, wow or flutter;
- direction is the sign of the right-channel marker's quadrature against the pilot (`+90°` or `−90°`), which a single tone per channel could not tell;
- swapped channels show as the pilot (always more than three times higher) on the right.

`TimecodeGenerator` renders the signal; `export_wav` writes it to a file.

## Exporting the timecode

Settings > Turntables > **Timecode file** writes a 16-bit stereo WAV: 44.1, 48 or 96 kHz, 30 seconds to 60 minutes (the field is empty for the current record length). The file is written under a `.part` name and renamed when complete; 15 minutes at 48 kHz is about 170 MB, an hour at 96 kHz about 1.4 GB.

How to use it:

1. **Cut a record** from the file (or burn it to a CD, or play it from any player) and feed the turntable or player output into the DVS input. Keep it lossless: MP3 or AAC would damage the pilot and marker.
2. **Without a turntable**, play the file from another device into a line input, or route it with a virtual cable, to try the modes. A player's pitch control behaves like a platter.
3. Set **Record length** to the file's length. The position tone spans the whole side, so a mismatch reads the wrong positions. The page offers this after an export.
4. Do not edit, normalise or resample-and-trim the file: a cut side is a different record length.

A lathe or CD cut has its own speed and level; calibration on the Turntables page reports level and channel problems. Real records and turntables are untested ([#166](https://github.com/massive-development/openmixer/issues/166)).

## Decoder

- Sample rates 44.1 to 96 kHz; speeds 0.1x to 2.4x in either direction. Slower reads as stopped.
- States: no signal, stopped, unreadable, acquiring (speed known, position not confirmed), locked.
- On clean synthetic input at 44.1, 48 and 96 kHz, at ±0.5x, ±1x and 1.08x, the tests require speed within 0.01 and position within 20 ms after 0.4 s of audio. One added-noise case (±, amplitude 0.01) meets the same bounds.

## Calibration

While an input is open (not in thru mode), about every 0.5 s of audio near normal speed (0.8x to 1.25x) is analysed. The page shows each finding with its hint, in the order to fix them.

| Code | Finding | What to do |
|---|---|---|
| `noSignalLeft` / `noSignalRight` | a silent channel | check the cable, cartridge lead and input selection |
| `lowSignalLeft` / `lowSignalRight` | below −30 dBFS | raise the input gain, use the phono input, clean the stylus |
| `clipping` | samples at full scale | turn the gain down, or use line level |
| `headroom` | peak above −1 dBFS | turn the gain down a few decibels |
| `mono` | both channels the same | turn off mono, check the stereo wiring |
| `swapped` | pilot on the right | swap the input plugs or cartridge leads |
| `lowFrequency` | rumble or hum | connect the ground wire, move cables from power supplies |
| `noise` | noisy signal | clean record and stylus, check connections |
| `invalid` | no timecode recognised | play an OpenMixer timecode record at normal speed |

## Modes

| Value | Mode | Behaviour |
|---|---|---|
| 0 | absolute (default) | the deck follows the needle's position and speed; a needle drop jumps |
| 1 | relative | the deck follows speed and movement only; hot cues and loops move it freely |
| 2 | internal | the record is read and shown, the deck is left alone |
| 3 | thru | the input is mixed into master (ordinary records); decks are left alone |

Controller behaviour (`DvsController`):

- **Reverse is silent.** The deck's rate range is 0 to 8, so backwards motion pauses it and walks it with seeks (at most every 30 ms). Backspins and scratches move the playhead but are not heard.
- Forward drift is corrected above 50 ms, at most every 100 ms; a jump over 0.5 s seeks at once. Rate changes under 0.002 are ignored. A seek leaves an active loop.
- A stopped record or lost signal pauses the deck, but only after the record has been read once, so enabling DVS with no turntable does not stop a playing deck.

The service adds: no seek past the track end (a record is usually longer than the track); a deck stopped behind a turning record (track end, then a needle drop) is started again; a new track on the deck starts a fresh controller; 250 ms without input counts as no signal.

## Pipeline

```
input device -> om-audio callback -> DvsInput ring -> om-dvs thread: decode, calibrate, control -> deck.<d>.* ids
                                 \-> DvsThru ring  -> output audio thread -> master
```

- `om_audio::open_input` opens the chosen input (or the default) in f32 stereo, preferring the output rate. Mono is doubled; only the first two channels of a wider interface are used.
- The callback only pushes into two lock-free rings.
- The worker sends ordinary `deck.<d>.seek | rate | play` ids through the router at about 60 Hz; it never writes engine state.
- The device opens only while DVS is enabled. A missing or lost device leaves DVS enabled with the reason shown, retried every 2 s. Mock and demo runs never open an input.

### Thru

Thru adds the input to the **master output** at master gain. It does not go through a deck's mixer channel, so there is no EQ, fader, filter, cue or FX on it, and deck channels are unchanged. It is added before the recorder, loudness meter and broadcast taps, so those include it. It is resampled linearly when the input and output rates differ; a backlog over about 4096 frames is skipped to bound latency.

## Controls and state

- `dvs.enable` (0.5 or more enables, below disables), `dvs.mode` (0 to 3, rounded and clamped). `dvs` is a reserved namespace. There is no per-deck id in v1: the deck is a preference.
- Read-only `dvs.enabled | locked | position | speed | remaining`; position and remaining are vinyl seconds. They are in `EngineSnapshot::dvs`.
- A change made by an id is not saved; the next launch uses the stored setting.

## Settings

Preferences section `dvs` (preferences version 7): `enabled` (default false), `mode` (default `absolute`), `deck` (0 to 3, default 0), `inputDevice` (empty = system default), `vinylLengthSeconds` (default 900, 30 to 3600). The record length must match the timecode being played.

Settings > Turntables (`--settings=dvs`) edits these and shows the live state, position, remaining time, speed, input device and calibration findings, read four times a second while the page is open.

## Tests

- `om-dvs`: codec, decoder, calibration, controller, input ring, WAV export (header, decode round trip, refusals).
- `om-audio`: channel adaptation and input configuration choice.
- `om-engine`: thru mixing and resampling; `assert_no_alloc` with thru on and off.
- `openmixer` `dvs_service`: synthetic timecode through a fake input drives a real engine (modes, needle drop, reverse, lost and missing devices, calibration, ids).
- `om-ui`, `om-ui-tauri`, `web`: preferences, page model, commands' types, page wording.

## Limits

- Not tried with a real turntable, record, phono stage or audio interface. Wow and flutter, crosstalk, dust, hum and latency on hardware are unmeasured.
- No latency compensation: the deck trails the needle by the input, decode and output buffering.
- One stereo input and one target deck.
- No phono (RIAA) equalisation or input gain control; use an interface or mixer that provides a line-level signal.
- Thru is added to the mixed master with no limiter, so decks plus thru can exceed full scale.
