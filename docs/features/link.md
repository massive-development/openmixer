# Ableton Link output

An **optional** output, off by default, that shares OpenMixer's tempo and beat over
[Ableton Link](https://github.com/Ableton/link), so lighting, video and music software on the same
network can follow the DJ. Modules: `om-link` (`LinkOutput`, `Steer`), `openmixer::link_service`,
`om-ui` `LinkSettingsPage`, Settings → Link (`--settings=link`, commands `link_settings`,
`link_change`, `link_status`).

Link carries timing only. It is not a safety system and must not arm or fire anything hazardous.

## OpenMixer leads

The output is one way: it sets the session's tempo and beat, and nothing in the session can change
a deck. Link has no leader of its own, so turning this on moves every other app in the session to
the DJ's beat, and another app can still change the session's tempo until OpenMixer corrects it.

- **Deck:** the deck being heard, by the same rule as [timecode](timecode.md), but without
  timecode's offsets or fixed deck. It needs a beat grid.
- **Tempo:** the grid's tempo at the playhead times the speed the deck plays at.
- **Bar:** the grid's downbeat is beat 1 of the Link bar, with the grid's beats per bar.
- **Changing speed:** the session is only touched once the tempo has stayed within 1 % for
  200 ms. A deck that brakes to a stop, spins up or is scratched leaves the session at the last
  tempo it held.
- **Nothing usable plays** (paused, no grid, reverse, or outside 20 to 999 BPM): the session keeps
  its last tempo and runs on.
- **Loops that are not whole bars:** only the tempo follows, because each repeat would restart the
  bar.

## Timing

The beat is timed to when it is heard: the audio block, the device's reported latency and the
plugin delay are all allowed for. **Timing offset** (-500 to 500 ms) moves it later or earlier by
hand, for lights or screens with a delay of their own.

Every change goes to every peer, so small errors are averaged and corrected only above 4 ms. A
seek, or a hand-over between decks at the same tempo (an error above 50 ms), is followed at once;
a new tempo after 200 ms. There are at most 20 changes a second.

## Threads

All Link calls run on the output's own thread. The audio thread only publishes the lead deck's
clock (`DjEngine::beat_clock`, lock-free, idle while the output is off).

## Settings

`link` in the preferences (version 14): enabled (off) and `offsetMs` (0). There is no control id.
Unattended, smoke, drive and demo runs do not auto-start it.

## Security

Link finds peers by UDP multicast and has no authentication: any app on the network can join the
session. Turn it on only on a network you trust.

## Limitations

- Not tried with real lighting or video software yet. Two Link members on one machine agree on
  tempo and bar (`cargo test -p om-link --test peer -- --ignored`; it needs multicast).
- It does not follow another app's tempo and does not use Link's start/stop sync.
- Multicast usually does not cross between WSL and Windows, so run OpenMixer on the same side as
  the software that follows it.
