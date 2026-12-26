import type { DmxProtocol, Fixture, FixtureFollow, FixtureProfile, OutputStatus } from '../ipc';

export const PROTOCOLS: ReadonlyArray<{ id: DmxProtocol; label: string }> = [
  { id: 'artNet', label: 'Art-Net' },
  { id: 'sacn', label: 'sACN (E1.31)' },
];

export const PROFILES: ReadonlyArray<{ id: FixtureProfile; label: string; channels: number }> = [
  { id: 'dimmer', label: 'Dimmer (1)', channels: 1 },
  { id: 'rgb', label: 'RGB (3)', channels: 3 },
  { id: 'rgbw', label: 'RGBW (4)', channels: 4 },
  { id: 'dimmerRgb', label: 'Dimmer + RGB (4)', channels: 4 },
];

export const FOLLOWS: ReadonlyArray<{ id: FixtureFollow; label: string }> = [
  { id: 'level', label: 'Level' },
  { id: 'bass', label: 'Bass' },
  { id: 'mid', label: 'Mids' },
  { id: 'high', label: 'Highs' },
  { id: 'beat', label: 'Beat' },
  { id: 'spectrum', label: 'Spectrum' },
];

export function lastChannel(fixture: Fixture): number {
  const width = PROFILES.find((p) => p.id === fixture.profile)?.channels ?? 1;
  return fixture.address + fixture.count * width - 1;
}

/** A new RGB entry after the last one in the highest universe, or at the start of the next. */
export function nextFixture(patch: Fixture[], maxUniverse: number): Fixture {
  const universe = patch.reduce((highest, f) => Math.max(highest, f.universe), 1);
  const end = patch.filter((f) => f.universe === universe).reduce((last, f) => Math.max(last, lastChannel(f)), 0);
  const fits = end + 3 <= 512;
  return {
    universe: fits ? universe : Math.min(universe + 1, maxUniverse),
    address: fits ? end + 1 : 1,
    count: 1,
    profile: 'rgb',
    follow: 'level',
  };
}

export function outputText(status: OutputStatus, unit: string): string {
  if (!status.running) return 'Off';
  if (status.error !== null) return 'Failed';
  return `Sending: ${status.packets.toLocaleString()} ${unit}`;
}
