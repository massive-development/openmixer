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

- Sample rates 44.1 to 96 kHz; speeds 0.1x to 3.4x in either direction. Slower reads as stopped.
- A span it cannot read keeps the last speed for up to 40 ms, so one bad patch does not pause the deck. A braking record, or one below 0.5x, stops at once. A record at 1.8x or faster whose input is still audible is carried for up to 0.3 s, for backspins past the readable limit.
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
| `inverted` | the position moves against the direction marker: one channel's polarity is flipped | turn off any phase invert, check for a lead with its two wires crossed |
| `lowFrequency` | rumble or hum | connect the ground wire, move cables from power supplies |
| `noise` | noisy signal | clean record and stylus, check connections |
| `invalid` | no timecode recognised | play an OpenMixer timecode record at normal speed |

## Modes

| Value | Mode | Behaviour |
|---|---|---|
| 0 | absolute (default) | the deck follows the needle's position and speed; a needle drop jumps |
| 1 | relative | the deck follows speed and movement only, as soon as the speed is readable (no position needed); hot cues and loops move it freely |
| 2 | internal | the record is read and shown, the deck is left alone |
| 3 | thru | the input is mixed into master (ordinary records); decks are left alone |

Controller behaviour (`DvsController`):

- **Backwards is heard.** The deck's rate is a magnitude (0 to 8) with a reverse switch (`deck.<d>.reverse`), so backspins and scratches play. See [Reverse playback](#reverse-playback).
- Only a needle drop (a position error over 0.5 s) seeks. Smaller errors over 20 ms are closed by nudging the rate, by at most 0.25, so there is no interruption and an active loop survives. A seek leaves an active loop.
- In relative mode the rate is not nudged while a loop or loop roll is active, so short loops play at the platter's pitch.
- A stopped record or lost signal pauses the deck (and switches reverse off), but only after the record has been read once, so enabling DVS with no turntable does not stop a playing deck.
- Turning DVS off, losing the input or choosing another deck also switches reverse off.

The service adds: no seek past the track end (a record is usually longer than the track); a deck stopped behind a turning record (track end, then a needle drop) is started again; a new track on the deck starts a fresh controller; 250 ms without input counts as no signal.

## Sync and the turntable

While DVS drives a deck (absolute or relative mode, once the record has been read) sync never changes that deck's tempo. The deck can still **lead**, and moving the platter does not count as the DJ handling it.

When DVS lets go (turned off, internal or thru mode, input lost, another deck) the deck gets the platter's last steady rate: between 0.5x and 2x, unchanged within 1 % for half a second. Without one it gets back the rate it had before, so it does not keep the rate of a braking or scratched record.

## Reverse playback

The track decoder only reads forwards, so each deck keeps the audio it has played or decoded in a ring of about 22 s (at 48 kHz; 16 MB per deck, allocated when the engine is prepared). A stem track keeps every stem rather than the mix, so reverse follows the stem controls as they are now, and its ring holds about 11 s. Reverse reads the ring backwards. When the playhead comes within an eighth of the ring of the oldest kept audio, for example after a needle drop, the decoder is pointed a quarter of the ring further back and that block is added below. Turning forward again reads the ring until it catches up with the decoder. The audio thread does not allocate, lock or wait; if a re-read is late, the output holds at the oldest frame until it arrives.

While reversed: key lock is bypassed (pitch follows the record), beat-synced effects free-run, sync leaves the deck alone and, with slip on, the slip position keeps moving forwards. Loops wrap backwards when the loop's end is still in the ring.

## Latency compensation

Absolute mode aims the deck ahead of the needle by `speed × latency`, where latency is one input callback block plus one output block, plus **Latency correction** from the settings page (-100 to 200 ms) for device buffering that nothing reports. The decoder already extrapolates to the newest sample it has read. Relative mode follows movement only, so there is no position to lead. The block figures are estimates, not a measured round trip: set the correction on real hardware ([#166](https://github.com/massive-development/openmixer/issues/166)).

## Pipeline

```
input device -> om-audio callback -> DvsInput ring -> om-dvs thread: decode, calibrate, control -> deck.<d>.* ids
                                 \-> DvsThru ring  -> output audio thread -> master
```

- `om_audio::open_input` opens the chosen input (or the default) in f32 stereo, preferring the output rate. A wider interface gives one pair of its inputs (the **Input channels** setting); a device too narrow for the pair is refused. Mono is doubled.
- A stream the system invalidates or loses is closed and reopened.
- The callback only pushes into two lock-free rings.
- The worker sends ordinary `deck.<d>.seek | rate | play | reverse` ids through the router at about 60 Hz; it never writes engine state.
- The device opens only while DVS is enabled. A missing or lost device leaves DVS enabled with the reason shown, retried every 2 s. Mock and demo runs never open an input.

### Thru

Thru adds the input to the **master output** at master gain. It does not go through a deck's mixer channel, so there is no EQ, fader, filter, cue or FX on it, and deck channels are unchanged. It is added before the recorder, loudness meter and broadcast taps, so those include it. While thru is on, a stereo-linked limiter holds the sum of decks and thru below -1 dBFS (instant attack, 100 ms release, no added latency); the cue bus is not affected. With thru off the master is untouched. It is resampled linearly. Thru starts once it has one input block plus 5 ms queued, then bends the ratio by at most 0.5 % to hold that fill, which follows the difference between the input and output clocks. A backlog over about 4096 frames is skipped to bound latency.

Thru needs an input device chosen by name: with **System default** it stays silent and says so, because the default input is often a microphone.

## Controls and state

- `dvs.enable` (0.5 or more enables, below disables), `dvs.mode` (0 to 3, rounded and clamped). `dvs` is a reserved namespace. There is no per-deck id in v1: the deck is a preference.
- Read-only `dvs.enabled | locked | position | speed | remaining`; position and remaining are vinyl seconds. They are in `EngineSnapshot::dvs`.
- A change made by an id is not saved; the next launch uses the stored setting.
- The deck DVS drives shows a chip with what the record reads and an ABS / REL / INT switch (the `dvs.mode` control). In a short window it shares the row of the Cues and Stems tabs.

## Settings

Preferences section `dvs` (preferences version 7): `enabled` (default false), `mode` (default `absolute`), `deck` (0 to 3, default 0), `inputDevice` (empty = system default), `inputPair` (default 0 = inputs 1 and 2, up to 15 = 31 and 32), `vinylLengthSeconds` (default 900, 30 to 3600), `latencyOffsetMs` (default 0, -100 to 200). The record length must match the timecode being played.

Settings > Turntables (`--settings=dvs`) edits these and shows the live state, position, remaining time, speed, input device and calibration findings, read four times a second while the page is open.

## Tests

- `om-dvs`: codec, decoder, calibration, controller, input ring, WAV export (header, decode round trip, refusals).
- `om-audio`: channel adaptation and input configuration choice.
- `om-engine`: thru mixing, resampling and the limiter ceiling; `assert_no_alloc` with thru on and off. Reverse on a ramp file (direction, rate, turning forwards, re-reading past the kept audio, no allocation).
- `openmixer` `dvs_service`: synthetic timecode through a fake input drives a real engine (modes, needle drop, audible reverse, latency lead, lost and missing devices, calibration, ids).
- `om-ui`, `om-ui-tauri`, `web`: preferences, page model, commands' types, page wording.

## Limits

- Not tried with a real turntable, record, phono stage or audio interface. Wow and flutter, crosstalk, dust, hum and latency on hardware are unmeasured.
- Latency compensation is estimated from block sizes; device buffering beyond them needs the manual correction.
- Reverse needs the audio it plays to be in memory or re-read in time: a very long, fast backspin on a slow disk can pause briefly.
- One stereo input pair and one target deck.
- A backspin faster than 3.4x for longer than 0.3 s still pauses the deck and loses the distance.
- No phono (RIAA) equalisation or input gain control; use an interface or mixer that provides a line-level signal.
- Thru bypasses the mixer channels, so it has no EQ, fader, filter, FX or cue.
