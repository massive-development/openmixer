# Timecode (MTC and LTC)

OpenMixer can tell a lighting or video desk where the playing track is. Both outputs are off until turned on in Settings → Timecode.

**Timecode is not a safety system.** It can stop, jump or run backwards to an earlier point at any moment (a seek, a loop, a crash, a pulled cable). Anything that can hurt someone, such as pyro, flame, moving rigging or lasers, needs its own trained operator, interlocks and emergency stop.

## Outputs

- **MTC**: quarter-frame messages on a chosen MIDI output, with a full-frame message to locate after a jump or while stopped.
- **LTC**: SMPTE audio on one chosen device channel. It needs a channel that carries neither the master nor the headphone mix, so usually an interface with three or more outputs; the page says why when nothing is sent. Level is 25 % of full scale by default.
- **Frame rates**: 24, 25, 29.97 drop frame and 30.

## Which deck leads

By default the deck being heard: playing, with fader times crossfader above 5 %. The lead **keeps** the timecode while it stays heard, so a mix does not flip the desk back and forth; it hands over when the lead stops or is faded out, to the loudest heard deck. A paused lead holds its position until another deck is heard. The page can fix timecode to one deck instead.

## Behaviour

| Event | Timecode |
| --- | --- |
| Pause, or the deck stops | Stops; MTC locates to the resting position, LTC goes silent |
| Seek, cue, hot cue | Jumps at once (MTC full frame) |
| Loop | Follows the loop, so the same span repeats |
| Tempo or pitch change | Follows the track position, so it runs faster or slower than the wall clock |
| Reverse or scratch backwards | Stops; timecode never runs backwards |
| Hand-over | Jumps to the new lead's position |

The value is the track position plus the track's **offset**, stored per library track (up to 24 hours either way, edited for the track loaded on a deck). While the result is below zero (a negative offset near the start of a track), the clock is published as zero and stopped: no LTC is sent and MTC rests at zero until the value passes zero. Files without a library id have no offset.

## Timing

LTC is generated on the audio thread and is sample-aligned with the music. While a deck plays, LTC and MTC are held back by the plugin delay compensation (ADR 0007), so a plugin with latency does not put them ahead of the speakers. MTC is sent from its own thread, which samples the deck clock every millisecond; it is ahead of what is audible by the output latency and has ordinary operating-system scheduling jitter. Compensate with a small negative offset if a desk needs it.

## Code

`om-timecode` is pure (frame maths, MTC, LTC, decoders used by the round-trip tests, lead selection). `om-engine/src/timecode.rs` is the audio-thread tap. `openmixer/src/timecode_service.rs` sends MTC. Written from the public MIDI Time Code and SMPTE 12M frame layouts (ADR 0001).

Not yet checked against a real desk or LTC reader; see the timecode hardware check (#480).
