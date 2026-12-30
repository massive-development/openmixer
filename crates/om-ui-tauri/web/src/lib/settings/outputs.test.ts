import { readFileSync } from 'node:fs';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import {
  dmxChange,
  dmxSettings,
  dmxStatus,
  oscChange,
  oscSettings,
  oscStatus,
  type DmxLimits,
  type DmxPage,
  type Fixture,
  type OscLimits,
  type OscPage,
  type OutputStatus,
} from '../ipc';
import { lastChannel, nextFixture, outputText, PROFILES, PROTOCOLS } from './outputs';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

const rgb: Fixture = { universe: 1, address: 1, count: 2, profile: 'rgb', follow: 'level' };

describe('dmx and osc ipc', () => {
  beforeEach(() => vi.mocked(invoke).mockReset().mockResolvedValue({}));

  // The same literals are read by `om-ui-tauri/src/settings/outputs.rs`.
  it('calls the commands with the change the host reads', async () => {
    await dmxSettings();
    await dmxChange({ field: 'fixtures', value: [rgb] });
    await dmxStatus();
    await oscSettings();
    await oscChange({ field: 'port', value: 9000 });
    await oscStatus();
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ['dmx_settings'],
      ['dmx_change', { change: { field: 'fixtures', value: [rgb] } }],
      ['dmx_status'],
      ['osc_settings'],
      ['osc_change', { change: { field: 'port', value: 9000 } }],
      ['osc_status'],
    ]);
  });

  it('mirrors the protocol and profile names', () => {
    expect(PROTOCOLS.map((p) => p.id)).toEqual(['artNet', 'sacn']);
    expect(PROFILES.map((p) => p.channels)).toEqual([1, 3, 4, 4]);
  });
});

describe('patch editing', () => {
  it('adds a fixture after the last channel, or in the next universe', () => {
    expect(lastChannel(rgb)).toBe(6);
    expect(nextFixture([rgb], 32768)).toMatchObject({ universe: 1, address: 7 });
    expect(nextFixture([], 32768)).toMatchObject({ universe: 1, address: 1 });
    expect(nextFixture([{ ...rgb, address: 505 }], 32768)).toMatchObject({ universe: 2, address: 1 });
  });

  it('says what an output is doing', () => {
    expect(outputText({ running: false, packets: 0, error: null }, 'packets')).toBe('Off');
    expect(outputText({ running: true, packets: 0, error: 'x' }, 'packets')).toBe('Failed');
    expect(outputText({ running: true, packets: 3, error: null }, 'packets')).toBe('Sending: 3 packets');
  });
});

// The type check holds each list to its interface; `gui_tauri_settings.rs` holds Rust to the files.
describe('page fields match what Rust sends', () => {
  const sent = (name: string) =>
    JSON.parse(new TextDecoder().decode(readFileSync(new URL(`../../../../../../fixtures/ui-bridge/${name}.json`, import.meta.url))));
  const names = (value: object) => Object.keys(value).sort();
  const status: Record<keyof OutputStatus, true> = { running: true, packets: true, error: true };

  it('for DMX', () => {
    const page: Record<keyof DmxPage, true> = {
      enabled: true, protocol: true, host: true, multicast: true, priority: true, fps: true, brightness: true,
      sensitivity: true, maxFlashes: true, autoGain: true, deckColors: true, fixtures: true, limits: true, status: true,
    };
    const limits: Record<keyof DmxLimits, true> = {
      maxFixtures: true, maxUniverse: true, maxCount: true, minFps: true, maxFps: true, maxPriority: true,
      minSensitivity: true, maxSensitivity: true, minFlashes: true, maxFlashes: true,
    };
    const fixture: Record<keyof Fixture, true> = { universe: true, address: true, count: true, profile: true, follow: true };
    const json = sent('dmx-page');
    expect(names(json)).toEqual(names(page));
    expect(names(json.limits)).toEqual(names(limits));
    expect(names(json.fixtures[0])).toEqual(names(fixture));
    expect(names(json.status)).toEqual(names(status));
  });

  it('for OSC', () => {
    const page: Record<keyof OscPage, true> = { enabled: true, host: true, port: true, rate: true, limits: true, status: true };
    const limits: Record<keyof OscLimits, true> = { minRate: true, maxRate: true };
    const json = sent('osc-page');
    expect(names(json)).toEqual(names(page));
    expect(names(json.limits)).toEqual(names(limits));
    expect(names(json.status)).toEqual(names(status));
  });
});
