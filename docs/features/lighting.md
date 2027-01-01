# WLED lighting

Professional rigs are driven by a separate output; see [DMX fixtures](#dmx-fixtures-art-net-and-sacn).

An **optional** output, off by default, that drives a [WLED](https://kno.wled.ge)
light strip from the master mix over the local network. OpenMixer either sends
spectrum data for WLED's own audio-reactive effects, or renders the pixels itself
and streams them to the strip.

Modules: `om-lighting` (protocol, spectrum, render, tap, WLED HTTP client),
`openmixer::lighting_service` (lifecycle and worker), `om-ui`
`LightingSettingsPage`, Settings → Lighting (`--settings=lighting`, commands
`lighting_settings`, `lighting_change`, `lighting_status`,
`lighting_setup_audio_sync`), and the engine's master tap.

It has not been tried on real WLED hardware yet; see [Limitations](#limitations).

See also [timecode output](timecode.md) (MTC and LTC) and [laser output](laser.md).

## Scope and design

Lighting is opt-in. OpenMixer sends no lighting traffic until it is enabled, and
writes to the device's configuration only when **Set up WLED audio sync** is
pressed. Unattended, bench, smoke, drive and demo runs do not auto-start lighting;
switching it on from the Settings page still sends to the configured device. A
few things can also be changed from a controller; see
[Control ids and MIDI](#control-ids-and-midi).

### Control ids and MIDI

| Id | Value | MIDI learn |
|---|---|---|
| `lighting.enable` | 0.5 or more starts the output, below stops it | toggle button |
| `lighting.brightness` | 0..1 of full strip brightness (pixel mode) | knob or fader |
| `lighting.pattern` | 0 Spectrum, 1 VU meter, 2 Pulse (rounded and clamped) | knob or fader |

All three are in MIDI learn and work for plugins. They last for the session and
are never stored: the Settings page keeps showing the stored values, and the
next change of the same setting there wins. There are no read-only `lighting.*`
ids, so no controller LED feedback.

### Modes

| Mode | What OpenMixer sends | Who draws the pattern |
|---|---|---|
| **WLED effects** | 16 spectrum bands and level as WLED AudioReactive sound-sync V2 packets (44 bytes, UDP 11988) | WLED, with its own effects and palettes |
| **OpenMixer pixels** | RGB values for every LED over DDP (UDP 4048) | OpenMixer |
| **Auto** (default) | One of the two above, chosen by probing the device | As chosen |

- **WLED effects.** WLED behaves as if it had a networked microphone. It needs
  the AudioReactive usermod, enabled and in receive mode. Packets go out at most
  50 times a second, and silent frames are sent when output stops.
- **OpenMixer pixels.** At most 480 LEDs per datagram, with the PUSH flag on the
  last one. On stop OpenMixer sends an exit packet so WLED leaves realtime mode;
  if packets just stop, WLED's realtime timeout (2.5 s by default) does the same.
- **Auto** reads `/json/info`, `/json/state` and `/json/cfg`. It uses WLED
  effects when AudioReactive receive mode is ready, and OpenMixer pixels
  otherwise.

### Pixel patterns

| Pattern | Picture |
|---|---|
| **Spectrum** | The strip is split into 16 segments, one per band, each in its band colour and lit by that band's level |
| **VU meter** | The strip fills with the overall level, shaded through the band colours |
| **Pulse** | The whole strip takes the colour of the strongest band; brightness follows the level, with a boost on peaks |

Brightness (default 160 of 255), gamma (default 2.2, 0.5 to 4.0), **Mirror**,
**Reverse**, the pixel frame rate (1 to 60 a second, default 40; WLED effects
send at most 50 a second) and the 16 band colours apply to OpenMixer pixels
only. In WLED effects mode, set the look in WLED.

### Manual spectrum

With **Source** set to **Manual**, the 16-channel spectrum desk becomes faders
(0 to 255) and replaces the live audio in either mode, so the page is a direct
control surface for the lights. On **Live mix** the channels are meters with
marks at the stored manual levels. In pixel mode each band also has its own
colour and the strip preview above the desk shows how the pattern will look. The
centre frequency of the strongest band is sent as the dominant frequency, so
WLED's frequency-driven effects follow the sliders.

### Live audio

The analyzer reads the master mix. **Sensitivity** (25% to 200%, default 100%)
scales it, and **Auto gain** (on by default) evens out quiet and loud material.
Both apply in either mode.

### Flashing

**Flashing light can trigger seizures in people with photosensitive epilepsy.**
**Maximum flashes per second** (1 to 10, default 3, the guideline of WCAG 2.3.1) limits how
many flashes may start in any one second, counted over the whole output: a pixel that would
brighten once too often stays dim. Brightening by less than a tenth of full is not counted,
and neither is a change of colour at the same brightness. In pixel mode it applies to what
OpenMixer draws. In WLED effects mode it only limits the peak flag OpenMixer sends; the
device draws its effects itself, and their flashing is not limited. It is not a guarantee
that a show is safe: warn your audience and watch the lights. [DMX](dmx.md) has its own
setting; the two outputs are limited separately.

### Device and status

- **Find devices** searches the local network with mDNS (`_wled._tcp`) for three
  seconds and lists what answered; picking one fills in the address. It runs only
  when pressed, also while lighting is off. Typing an address still works, and is
  the way where multicast is blocked. IPv4 only.
- The port that ends realtime mode is the one the device reports (`udpport` in
  `/json/info`), or 21324 until it has been read.
- The host is an IP address or host name, with an optional `:port` for WLED's web
  server. Schemes, slashes and spaces are refused.
- The LED count comes from the setting; `0` means automatic: the count the device
  reports, or 60 when it reports none. The most is 2048.
- The device is probed every 5 seconds with a 2 second timeout. The page shows
  the phase (stopped, starting, streaming or failed), the mode in use, the
  device's name, firmware and LED count, whether it answers, whether audio sync
  is ready, whether WLED reports live data and from where, the frames sent, the
  last error and live band meters.
- Settings are stored under `lighting` in the preferences file. They contain no
  secret.

## Demo

`--demo-lighting` (with `--settings=lighting` for screenshots) streams to a
stand-in "Demo strip" on loopback, with staged manual levels, and lists it under
**Find devices**. It is a demo run: mock audio device, scratch preferences, and
no traffic leaves the computer unless you enter another address.

## Setup

1. Put WLED on the same trusted network as the computer and note its address.
2. Open Settings → Lighting, enter the address and switch lighting on.

That is enough for OpenMixer pixels. For WLED's own audio-reactive effects:

1. Use a WLED build that includes the AudioReactive usermod.
2. Either press **Set up WLED audio sync**, or in WLED open Config → Usermods →
   AudioReactive, enable it, set the sync port to `11988` and the sync mode to
   **Receive**, and save.
3. Reboot WLED if sync does not show as ready.
4. In WLED, pick an audio-reactive effect and a palette.
5. In OpenMixer, leave the mode on **Auto** or choose **WLED effects**.

The button is the only thing that writes the device's configuration. It sends
this to `/json/cfg`, with the sync port from the settings:

```json
{"um":{"AudioReactive":{"enabled":true,"sync":{"port":11988,"mode":2}}}}
```

Sound-sync packets go to the multicast group `239.0.0.1` by default. Turn
multicast off to send them straight to the device's address instead.

## Security

WLED's UDP protocols have no authentication: anyone on the network can drive the
strip. Use it on a trusted LAN only, and never port-forward WLED or these ports
to the internet. OpenMixer sends to the device only while lighting is enabled,
apart from the setup button and **Find devices**
(one mDNS query, answered by whatever is on the network).

If a settings PIN protects WLED, the setup request can be refused (HTTP 401).
Change the AudioReactive settings in WLED's own page instead.

## Troubleshooting

| Problem | Check |
|---|---|
| Find devices lists nothing | mDNS needs multicast on the same network (guest Wi-Fi, client isolation, a VPN or a firewall block UDP 5353); type the address |
| Device not reachable | The address and `:port`; that WLED's web page opens from this computer; that both are on the same network (guest Wi-Fi and client isolation block it) |
| WLED effects mode, but nothing reacts | The usermod is enabled and in Receive mode, the ports match, WLED was rebooted and an audio-reactive effect is selected |
| Sync stutters or never arrives over Wi-Fi | Multicast is often lossy or filtered on Wi-Fi: turn multicast off. Multicast also follows the default route, so a VPN or second network adapter can send it to the wrong interface |
| Auto picks OpenMixer pixels | The device did not report AudioReactive receive mode as ready; do the setup above |
| Effects stay frozen or lights stay dim | Sensitivity, Auto gain, brightness, and that **Source** is **Live mix** |
| Only part of the strip lights | The LED count setting; `0` takes the device's own count |

## Limitations

- **Not tried on real WLED hardware.** Unicast sound sync, the setup request
  (including whether a reboot is needed) and the DDP exit and timeout behaviour
  in particular need a check on a device, as do mDNS discovery and reading the
  notifier port.
- UDP is lossy and unacknowledged; multicast on Wi-Fi especially so.
- Multicast is sent out the default route; with a VPN or multiple network
  adapters, turn multicast off so packets go straight to the device address.
- No controller LED feedback: there are no read-only `lighting.*` ids.

## DMX fixtures (Art-Net and sACN)

A second, independent output, also off by default, drives DMX fixtures over Art-Net or
sACN (E1.31, multicast or unicast). It has its own settings page (Settings → DMX), its own
master tap and the same 16-band analyzer, and follows the level, spectrum, beat and deck
colours. It shares no settings with WLED, and both can run at once. Universes, fixture
patching, protocols and limitations are in [DMX output](dmx.md). It has not been tried on a
real node or fixture.

## Developer notes

The implementation is written from facts about WLED's protocols. No WLED source
is copied.

### Spectrum

A 2048-point FFT with a Hann window runs at the host sample rate (8 to 384 kHz),
averaging faster streams down to about 44.1 kHz so the bass bands stay narrow.
Its bins are grouped into WLED's 16 bands, from 43 Hz to 9259 Hz, with edges at
43, 86, 129, 216, 301, 430, 560, 818, 1120, 1421, 1895, 2412, 3015, 3704, 4479,
7106 and 9259 Hz. Pink-noise tilt compensation, fast-rise and slow-fall
smoothing, sensitivity and optional gain control follow. Bands are 0 to 254 and
the level 0 to 255.

The audio thread only pushes stereo frames into a preallocated `rtrb` ring
(`LightingTap`); analysis and network I/O run on the service's `om-lighting`
threads.

### Sound-sync V2 packet (44 bytes, little-endian floats)

| Bytes | Content |
|---|---|
| 0–5 | `00002` and a NUL |
| 6–7 | Reserved, zero |
| 8–11 | Level (`f32`) |
| 12–15 | Smoothed level (`f32`) |
| 16 | Peak flag |
| 17 | Frame counter, wrapping |
| 18–33 | 16 bands |
| 34–35 | Reserved, zero |
| 36–39 | FFT magnitude (`f32`) |
| 40–43 | Dominant frequency in Hz (`f32`) |

### DDP packet

| Bytes | Content |
|---|---|
| 0 | Flags: `0x40`, or `0x41` (PUSH) on the last packet of a frame |
| 1 | Sequence, 1 to 15, wrapping |
| 2 | Data type `0x0B` (RGB, 8 bits) |
| 3 | Destination `0x01` |
| 4–7 | Byte offset (big-endian) |
| 8–9 | Data length in bytes (big-endian), at most 1440 |
| 10– | RGB bytes |

The exit packet is the two bytes `02 00`, sent to WLED's UDP notifier port
(the reported `udpport`, else 21324; not DDP's 4048). Multicast sound sync uses a TTL of 1
with loopback off.

### Tests

The crate's unit tests cover the spectrum, renderer, golden packets, tap and
WLED client; the service tests use loopback UDP and a fake HTTP server; settings
tests cover validation and the preferences. None needs a device.

```bash
nice -n 19 env CARGO_BUILD_JOBS=3 cargo test -p om-lighting
nice -n 19 env CARGO_BUILD_JOBS=3 cargo test -p om-ui -p om-engine -p om-ui-tauri -p openmixer
cd crates/om-ui-tauri/web && npm test -- --run && npm run check && npm run build
```
