# DMX output (Art-Net and sACN)

An **optional** output, off by default, that drives lighting fixtures over the network
from the mix. Modules: `om_lighting::dmx` (fixtures, rendering, packets),
`openmixer::dmx_service` (lifecycle and worker), `om-ui` `DmxSettingsPage`, Settings → DMX
(`--settings=dmx`, commands `dmx_settings`, `dmx_change`, `dmx_status`) and the engine's
second lighting tap (`DjEngine::dmx_audio`). The WLED output is separate: see
[lighting](lighting.md).

It has not been tried on a real node or fixture yet; see the DMX hardware check (#479).

## Design

### Universes and patch

Universes are numbered from 1 (sACN universe *n* is Art-Net port-address *n − 1*), up to
32768. The patch is a list of up to 64 entries, each `count` identical fixtures back to back
from `address` in one universe:

| Field | Values |
|---|---|
| Fixture | Dimmer (1 channel), RGB (3), RGBW (4: the colour's common part goes to white), Dimmer + RGB (4) |
| Follows | Level, Bass (bands 1–4), Mids (5–10), Highs (11–16), Beat, Spectrum (the 16 bands spread across the entry's fixtures) |

Entries must fit in channels 1–512 and must not overlap. A universe is sent in full, with
unpatched channels at 0. The default patch is one RGB fixture at universe 1, address 1.

### What follows the mix

- **Levels and spectrum:** the master output through its own tap and `om-lighting`'s
  16-band analyzer, with **Sensitivity** and **Automatic gain**. **Brightness** scales all.
- **Beat:** a flash that decays over each beat of the loudest deck that has a beat grid.
  Without a grid it flashes on the analyzer's peaks. Silence is dark.
- **Deck colours:** the configured colour of each deck (by default the theme's deck
  colours), mixed by how much each deck is on air: playing × channel fader × crossfader
  side (constant-power curve). No deck on air gives white.

### Flashing

**Flashing light can trigger seizures in people with photosensitive epilepsy.**
**Maximum flashes per second** (1 to 10, default 3, the guideline of WCAG 2.3.1) limits how
many flashes may start in any one second, counted over all patched fixtures: fixtures that
brighten together are one flash, and one that is too many stays dim. A beat faster than the
limit therefore flashes on only some beats. Brightening by less than a tenth of full is not
counted, and neither is a change of colour at the same brightness. It limits what OpenMixer
sends, not a fixture's own strobe or built-in programs, and it is not a guarantee that a show
is safe. [WLED lighting](lighting.md) has its own setting.

### Protocols

Both are written from the public descriptions (Art-Net 4; ANSI E1.31-2018); no third-party
code is used.

- **Art-Net:** ArtDmx on UDP 6454, 512 slots, sequence 1–255. It is sent to the address you
  give. Art-Net asks senders to unicast to the nodes that subscribe; there is no ArtPoll
  discovery here, so type the node's address. A broadcast address is accepted if you want it.
- **sACN:** E1.31 data packets on UDP 5568, multicast to `239.255.<high>.<low>` (the default,
  no address needed) or unicast to the address. Priority 0–200 (default 100), source name
  `OpenMixer`, and a component id made when DMX is first enabled and kept in the preferences.

The address may carry `:port`, which replaces the protocol's port for unicast.
Frames are sent at 1–44 a second (default 30). On stop, on a change of destination and when a
universe leaves the patch, three dark frames are sent; sACN then sends three
`Stream_Terminated` packets so receivers let go at once.

## Settings

Stored under `dmx` in the preferences (schema 12). Nothing is bound or sent until enabled.
Unattended, smoke, drive and demo runs do not auto-start it. Edits that would leave an enabled
output unable to run (for example sACN unicast with no address) are refused. There is no
control id or MIDI mapping.

## Security

Neither protocol authenticates anything. Use a trusted, preferably separate, lighting
network and never expose these ports to the internet.

## Limitations

- **Not tried on real nodes or fixtures.**
- No ArtPoll discovery, ArtSync, sACN universe discovery or synchronisation.
- Multicast follows the default route, so a VPN or second adapter may carry it away.
- Fixtures with more channels (moving heads, strobes) are not modelled.

## Tests

Packet layouts are checked byte by byte against the specifications' tables; the service tests
send to a loopback socket. None needs hardware.
