# Laser output (IDN and Ether Dream)

OpenMixer can drive a laser DAC with a few figures that move with the music, set up in Settings → Laser. The feature is off by default; turn it on there, then arm it for the session.

**A laser can blind. OpenMixer is not a safety system and meets no laser regulation.** The software limits below reduce accidents; they are not protection. Use a qualified operator, a projector with its own scan-fail safety, key switch and hardware emergency stop, a beam path a person has checked, and whatever permits your jurisdiction requires (audience scanning in particular). No real projector or DAC has been tested with this code; see the laser hardware check (#481).

## Spike decision: draw, don't forward

OpenMixer generates its own figures (Wave, Circle, Sweeping line) and streams them. It does not forward frames from another application or play ILDA files. It can only guarantee "no static beam" and the zone for points it produces and checks itself; a relay would pass on whatever arrived. A show needing authored content should run dedicated laser software, cued by [timecode](timecode.md).

Protocols: both are implemented from their public descriptions (ADR 0001), the ILDA IDN-Hello and IDN-Stream specifications and the [Ether Dream protocol page](https://ether-dream.com/protocol.html). IDN is the open ILDA standard; Ether Dream is the common low-cost DAC.

## Safety design

| Risk | Measure |
| --- | --- |
| Unintended output | Off by default: the Laser page's Enable switch is false until the user turns it on, and enabling only shows the setup, it does not connect or arm. Arming needs a per-arm operator confirmation each session; the armed state is never stored. Turning the feature off disarms at once. No control id or MIDI mapping can enable or arm; the only `laser.*` id disarms. Nothing is connected while disabled or disarmed. Mock and demo runs refuse to connect. |
| Wrong destination | Changing the protocol or address disarms. |
| Limits loosened after the check | While armed, raising Power limit or Size, or lowering "Lowest beam", disarms; tightening applies on the next frame. |
| Static or near-static beam | Every frame passes `om_laser::Gate`: a lit point resting for more than 8 samples (0.4 ms), also across frames, is blanked; a lit figure spanning under 5 % of the field, or visiting only a few spots, is blanked whole; no square 4.7 % of the field wide holds more than a quarter of a frame's points lit, so a jittering beam does not pass as a figure. |
| Beam into the crowd | Points outside the size limit or below "Lowest beam" are blanked (not clamped onto the border). Default: upper half, half size. What that means in the room depends on mounting. |
| Too bright | Every colour channel is capped at "Power limit", default 10 %. A damaged preference reads as the default. |
| Silence | Below 2 % master level the frame is dark. The level is the master output after its gain, sampler included, so pulling the master down darkens the laser. |
| Stop | Disarm, turning the feature off, closing the main window and app exit send a blank and stop: Ether Dream `stop`; IDN an empty frame, a channel close and a link close. Closing the main window disarms for good before anything else stops, and closes plugin windows so the app cannot stay open without a Disarm button. |
| Audio stopped | Peak meters hold their last value when no audio is rendered. After 250 ms without a new audio block the frame is dark; after 2 s the laser disarms. |
| Underrun | Ether Dream stops output itself; OpenMixer sees the underflow flag and disarms. IDN frames are sent with `once`, so nothing repeats when the stream stalls. |
| Lost connection | Ether Dream: a missing reply within 500 ms disarms (the DAC also e-stops on link loss). IDN: the unit is pinged five times a second and 800 ms of silence disarms. |
| Emergency stop on the DAC | Reported; never cleared by OpenMixer. |
| Re-arming | Never automatic. |

If the computer or app hangs or is killed, only the device's own behaviour protects: underflow on Ether Dream, and on IDN the `once` flag and the unit's session timeout. A software process cannot replace a hardware interlock.

## Small figures

A small figure is traced several times in each frame, so the scanners keep moving fast enough
for the gate, and a quiet figure is not drawn narrower than the gate accepts. Passes beyond
the share above are blanked, so a small figure is dimmer, not broken. Below **15 % Size** some
figures are still too small and stay dark; the page says so.

## Stopping

While the laser is armed or connecting, the Laser settings page shows the state and a **Disarm** button. The control id `laser.disarm` (0.5 or more) does the same from a mapped MIDI button, OSC or anything else that sends control ids, and turning the feature off on the page disarms too. There is no control id that enables or arms, and the main screen shows no laser control. While the device is still being connected, disarming takes
effect at once and the window does not wait: that connection is closed unlit when it returns,
and a new arm waits for it. Both depend on the app still running and responding: the stop to rely on is the hardware one.

## Code

`om-laser` holds the protocols, figures and gate (20,000 points per second, 180-point frames). `openmixer/src/laser_service.rs` arms and streams on its own thread. The audio thread only counts its rendered blocks (one relaxed atomic), which `laser_level.rs` watches. Packet layouts, the gate, underrun, lost connection and close are tested against loopback stand-ins.
