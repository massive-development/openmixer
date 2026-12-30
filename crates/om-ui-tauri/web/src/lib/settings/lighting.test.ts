import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { lightingChange, lightingDiscover, lightingSettings, lightingSetupAudioSync, lightingStatus, type LightingPage, type LightingStatus } from '../ipc';
import {
  advancedChips,
  bandCaption,
  checkedText,
  controlKey,
  deskText,
  deviceText,
  draftsOf,
  guidance,
  hostProblem,
  keptDrafts,
  levelPercent,
  liveSender,
  liveText,
  modeTag,
  placeOf,
  SAMPLE,
  searchText,
  serialQueue,
  setupView,
  stateText,
  stripLeds,
  stripText,
  syncText,
  typedWhole,
} from './lighting';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

const off: LightingStatus = {
  phase: 'stopped',
  effectiveMode: 'off',
  deviceName: '',
  firmware: '',
  deviceLeds: 0,
  reachable: false,
  audioSyncReady: false,
  live: false,
  liveMode: '',
  liveSource: '',
  framesSent: 0,
  lastError: null,
  setup: 'idle',
  bandLevels: Array<number>(16).fill(0),
  level: 0,
  discovery: { state: 'idle', devices: [], error: null },
};
const page: LightingPage = {
  enabled: false,
  host: '',
  ddpPort: 4048,
  syncPort: 11988,
  mode: 'auto',
  pattern: 'spectrum',
  ledCount: 0,
  brightness: 160,
  fps: 40,
  gamma: 2.2,
  sensitivity: 100,
  autoGain: true,
  maxFlashes: 3,
  syncMulticast: true,
  mirror: false,
  reverse: false,
  manualSpectrum: false,
  bandLevels: Array<number>(16).fill(0),
  bandColors: Array<string>(16).fill('red'),
  bandLabels: Array<string>(16).fill('43-86 Hz'),
  limits: { maxLeds: 2048, minFps: 1, maxFps: 60, minGamma: 0.5, maxGamma: 4, minSensitivity: 25, maxSensitivity: 200, minFlashes: 1, maxFlashes: 10, bandCount: 16 },
  status: off,
};

describe('lighting page wording', () => {
  it('names the phase, and the mode only while streaming', () => {
    expect(stateText(off)).toBe('Off');
    expect(stateText({ ...off, phase: 'starting', effectiveMode: 'pixels' })).toBe('Starting…');
    expect(stateText({ ...off, phase: 'streaming', effectiveMode: 'pixels' })).toBe('Streaming: OpenMixer pixels');
    expect(stateText({ ...off, phase: 'streaming', effectiveMode: 'wledEffects' })).toBe('Streaming: WLED effects');
    expect(stateText({ ...off, phase: 'failed' })).toBe('Failed');
  });

  it('describes the device and its live source from what is known', () => {
    expect(deviceText(off)).toBe('Not found yet');
    expect(deviceText({ ...off, deviceName: 'Booth', firmware: '0.15.0', deviceLeds: 120 })).toBe('Booth · WLED 0.15.0 · 120 LEDs');
    expect(liveText(off)).toBe('No');
    expect(liveText({ ...off, live: true })).toBe('Yes');
    expect(liveText({ ...off, live: true, liveMode: 'DDP', liveSource: '10.0.0.2' })).toBe('DDP from 10.0.0.2');
  });

  it('turns a level into a bar height', () => {
    expect([levelPercent(0), levelPercent(128), levelPercent(255), levelPercent(999), levelPercent(undefined)]).toEqual([0, 50, 100, 100, 0]);
  });
});

describe('lighting guidance', () => {
  const at = (status: Partial<LightingStatus>, host = 'wled.local'): LightingPage => ({ ...page, host, status: { ...off, ...status } });
  const streaming = { phase: 'streaming', reachable: true } as const;

  it('says the next step for every state', () => {
    expect(guidance(at({}, ''))).toContain('Enter the address');
    expect(guidance(at({}))).toBe('Switch the lights on to start sending to wled.local.');
    expect(guidance(at({ phase: 'starting' }))).toBe('Looking for WLED at wled.local…');
    expect(guidance(at({ phase: 'failed' }))).toContain('Nothing is being sent');
    expect(guidance(at({ phase: 'streaming', effectiveMode: 'pixels' }))).toContain('does not answer');
    expect(guidance(at({ ...streaming, effectiveMode: 'pixels', deviceName: 'Booth' }))).toBe('Drawing every LED on Booth.');
    expect(guidance(at({ ...streaming, effectiveMode: 'wledEffects' }))).toContain('Set up audio sync');
    expect(guidance(at({ ...streaming, effectiveMode: 'wledEffects', audioSyncReady: true }))).toContain('WLED is listening');
  });

  it('does not say no before the device was asked', () => {
    expect(checkedText(off, false, 'Yes', 'No')).toBe('Not checked');
    expect(checkedText({ ...off, phase: 'starting' }, false, 'Yes', 'No')).toBe('Checking…');
    expect(checkedText({ ...off, phase: 'failed' }, false, 'Yes', 'No')).toBe('No');
    // Setup asks the device while the lights are off.
    expect(checkedText(off, true, 'Yes', 'No')).toBe('Yes');
  });

  it('marks the mode in use, and who picked it', () => {
    const status: LightingStatus = { ...off, ...streaming, effectiveMode: 'pixels' };
    expect(modeTag('pixels', 'auto', status)).toBe('Picked by Auto');
    expect(modeTag('pixels', 'pixels', status)).toBe('In use');
    expect([modeTag('auto', 'auto', status), modeTag('wledEffects', 'auto', status), modeTag('pixels', 'auto', off)]).toEqual(['', '', '']);
  });

  it('follows audio sync from missing address to ready', () => {
    const text = (p: LightingPage, requesting = false): string => syncText(p, setupView(requesting, p.status));
    expect(text(at({}, ''))).toBe('Enter the WLED address first');
    expect(text(at({}))).toBe('Not checked');
    expect(text(at({ reachable: true }))).toBe('Not set up');
    expect(text(at({ reachable: true }), true)).toBe('Setting up…');
    expect(text(at({ setup: 'failed', audioSyncReady: true }))).toBe('Setup failed');
    expect(text(at({ setup: 'succeeded', reachable: true }))).toContain('Restart WLED');
    expect(text(at({ setup: 'succeeded', audioSyncReady: true }))).toBe('Ready');
  });

  it('explains the channels and the strip above them', () => {
    expect(deskText(false, off)).toContain('choose Manual');
    expect(deskText(true, off)).toContain('once the lights are on');
    expect(deskText(true, { ...off, phase: 'streaming' })).toContain('The mix is ignored');
    expect(stripText(off, 'pulse')).toContain('dark');
    expect(stripText({ ...off, phase: 'streaming', effectiveMode: 'pixels' }, 'vuMeter')).toBe('Strip preview: VU meter');
    expect(stripText({ ...off, phase: 'streaming', effectiveMode: 'wledEffects' }, 'vuMeter')).toContain('WLED');
  });

  it('shortens a band to its centre, and leaves an unknown label alone', () => {
    expect(['43-86 Hz', '818-1120 Hz', '1120-1421 Hz', '7106-9259 Hz', 'Bass'].map(bandCaption)).toEqual(['61', '957', '1.3k', '8.1k', 'Bass']);
  });

  it('sums up the advanced settings', () => {
    expect(advancedChips(page)).toEqual(['Sensitivity 100%', 'Auto gain', 'Brightness 160', 'Gamma 2.2', '40 fps', 'LEDs auto']);
    expect(advancedChips({ ...page, autoGain: false, ledCount: 60, mirror: true, reverse: true })).toEqual(['Sensitivity 100%', 'Brightness 160', 'Gamma 2.2', '40 fps', '60 LEDs', 'Mirrored', 'Reversed']);
  });
});

describe('lighting strip preview', () => {
  const frame = { bands: [254, 127, 0, 0], level: 128 };
  const look = { pattern: 'spectrum', brightness: 255, mirror: false, reverse: false } as const;
  const lit = (leds: { light: number }[]): number[] => leds.map((l) => Number(l.light.toFixed(2)));

  it('gives every band its share of the strip, low to high', () => {
    const leds = stripLeds(frame, look, 8);
    expect(leds.map((l) => l.band)).toEqual([0, 0, 1, 1, 2, 2, 3, 3]);
    expect(lit(leds)).toEqual([1, 1, 0.5, 0.5, 0, 0, 0, 0]);
  });

  it('mirrors, reverses and dims as the output does', () => {
    const bands = (over: object): number[] => stripLeds(frame, { ...look, ...over }, 8).map((l) => l.band);
    expect(bands({ mirror: true })).toEqual([0, 1, 2, 3, 3, 2, 1, 0]);
    expect(bands({ reverse: true })).toEqual([3, 3, 2, 2, 1, 1, 0, 0]);
    expect(lit(stripLeds(frame, { ...look, brightness: 51 }, 4))).toEqual([0.2, 0.1, 0, 0]);
  });

  it('fills the meter from the start, or from the middle when mirrored', () => {
    expect(lit(stripLeds(frame, { ...look, pattern: 'vuMeter' }, 8))).toEqual([1, 1, 1, 1, 1, 0, 0, 0]);
    expect(lit(stripLeds({ ...frame, level: 60 }, { ...look, pattern: 'vuMeter', mirror: true }, 8))).toEqual([0, 0, 0, 1, 1, 0, 0, 0]);
  });

  it('pulses the whole strip in the colour of the strongest band', () => {
    expect(stripLeds({ bands: [0, 9, 200, 9], level: 255 }, { ...look, pattern: 'pulse' }, 3)).toEqual(Array(3).fill({ band: 2, light: 1 }));
  });

  it('is dark in silence, and has a sample for each band', () => {
    const silent = { bands: [0, 0], level: 0 };
    for (const pattern of ['spectrum', 'vuMeter', 'pulse'] as const) expect(lit(stripLeds(silent, { ...look, pattern }, 4))).toEqual([0, 0, 0, 0]);
    expect(SAMPLE.bands).toHaveLength(page.limits.bandCount);
  });
});

describe('lighting typed values', () => {
  it('accepts an address with an optional port, and nothing with a scheme, path or space', () => {
    for (const host of ['10.0.0.5', 'wled.local', ' wled.local:8080 ', '[fe80::1]']) expect(hostProblem(host)).toBe('');
    for (const host of ['', '  ', 'http://wled.local', 'wled.local/json', 'a b', 'a\u0007']) expect(hostProblem(host)).not.toBe('');
  });

  it('reads whole numbers inside the range only', () => {
    expect(typedWhole(' 4048 ', 1, 65535)).toBe(4048);
    expect(typedWhole('0', 0, 2048)).toBe(0);
    for (const text of ['', '0', '65536', '1.5', '-2', '1e3', 'x']) expect(typedWhole(text, 1, 65535)).toBeNull();
  });

  it('keeps unapplied typing through a reply', () => {
    const typed = { ...draftsOf(page), host: 'wled.local', syncPort: '12' };
    const next = { ...page, host: 'wled.local', ddpPort: 5000 };
    expect(keptDrafts(typed, page, next, { field: 'host', text: 'wled.local' })).toEqual({ ...typed, ddpPort: '5000' });
  });

  it('shows the stored form of the field that was sent', () => {
    const typed = { ...draftsOf(page), ddpPort: ' 050 ' };
    expect(keptDrafts(typed, page, { ...page, ddpPort: 50 }, { field: 'ddpPort', text: ' 050 ' }).ddpPort).toBe('50');
  });
});

describe('lighting edits', () => {
  it('tells controls apart, and places refusals', () => {
    expect(controlKey({ field: 'bandLevel', index: 3, value: 1 })).toBe('bandLevel:3');
    expect(controlKey({ field: 'fps', value: 30 })).toBe('fps');
    expect(placeOf({ field: 'enable', value: true })).toBe('switch');
    expect(placeOf({ field: 'bandColor', index: 0, value: 'red' })).toBe('spectrum');
    expect(placeOf({ field: 'pattern', value: 'pulse' })).toBe('pattern');
    expect(placeOf({ field: 'sensitivity', value: 1 })).toBe('audio');
    expect(placeOf({ field: 'maxFlashes', value: 3 })).toBe('flashing');
    expect(placeOf({ field: 'gamma', value: 1 })).toBe('pixels');
    expect(placeOf({ field: 'ddpPort', value: 1 })).toBe('network');
  });

  it('runs one at a time in order, past a failure', async () => {
    const queue = serialQueue();
    const seen: string[] = [];
    let release = (): void => {};
    const first = queue(() => new Promise<void>((_, reject) => (release = () => reject(new Error('refused')))));
    const second = queue(async () => void seen.push('second'));
    await Promise.resolve();
    expect(seen).toEqual([]);
    release();
    await expect(first).rejects.toThrow('refused');
    await second;
    expect(seen).toEqual(['second']);
  });
});

describe('lighting audio sync setup', () => {
  it('is busy while the command or the backend write is under way', () => {
    expect(setupView(false, off)).toEqual({ busy: false, succeeded: false, failure: '' });
    expect(setupView(true, off).busy).toBe(true);
    expect(setupView(false, { ...off, setup: 'running' })).toEqual({ busy: true, succeeded: false, failure: '' });
  });

  it('says how it ended, from the status alone', () => {
    expect(setupView(false, { ...off, setup: 'succeeded' })).toEqual({ busy: false, succeeded: true, failure: '' });
    expect(setupView(false, { ...off, setup: 'failed', lastError: 'PIN locked' })).toEqual({ busy: false, succeeded: false, failure: 'PIN locked' });
    expect(setupView(false, { ...off, setup: 'failed' }).failure).toBe('Audio sync setup failed.');
    // An error of the running output is not a setup failure.
    expect(setupView(false, { ...off, lastError: 'unreachable' }).failure).toBe('');
  });

  it('drops the last outcome while a new request is on its way', () => {
    expect(setupView(true, { ...off, setup: 'succeeded' }).succeeded).toBe(false);
    expect(setupView(true, { ...off, setup: 'failed', lastError: 'old' }).failure).toBe('');
  });
});

describe('lighting live levels', () => {
  beforeEach(() => void vi.useFakeTimers());
  afterEach(() => void vi.useRealTimers());

  it('sends the first at once, then the newest once per interval', async () => {
    const sent: number[] = [];
    const sender = liveSender(80, async (v: number) => void sent.push(v));
    for (const v of [1, 2, 3]) sender.push(v);
    expect(sent).toEqual([1]);
    await vi.advanceTimersByTimeAsync(79);
    expect(sent).toEqual([1]);
    await vi.advanceTimersByTimeAsync(1);
    expect(sent).toEqual([1, 3]);
    // The release repeats what was already sent.
    sender.push(3);
    await vi.advanceTimersByTimeAsync(200);
    expect(sent).toEqual([1, 3]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('waits for the answer before the next, and reports when done', async () => {
    const sent: number[] = [];
    let answer = (): void => {};
    const sender = liveSender(80, (v: number) => new Promise<void>((done) => ((answer = done), sent.push(v))));
    let idle = false;
    sender.push(1);
    sender.push(2);
    void sender.idle().then(() => (idle = true));
    await vi.advanceTimersByTimeAsync(500);
    expect(sent).toEqual([1]);
    answer();
    await vi.advanceTimersByTimeAsync(0);
    expect(sent).toEqual([1, 2]);
    expect(idle).toBe(false);
    answer();
    await vi.advanceTimersByTimeAsync(0);
    expect(idle).toBe(true);
  });

  it('flushes the waiting value and leaves no timer', async () => {
    const sent: number[] = [];
    const sender = liveSender(80, async (v: number) => void sent.push(v));
    sender.push(1);
    sender.push(2);
    sender.flush();
    expect(sent).toEqual([1, 2]);
    expect(vi.getTimerCount()).toBe(0);
    await vi.advanceTimersByTimeAsync(200);
    expect(sent).toEqual([1, 2]);
  });
});

describe('device search', () => {
  const found = { name: 'Booth', host: '192.168.1.20' };

  it('says nothing before the first search and then what came of it', () => {
    expect(searchText({ state: 'idle', devices: [], error: null })).toBe('');
    expect(searchText({ state: 'searching', devices: [], error: null })).toBe('Searching the network…');
    expect(searchText({ state: 'done', devices: [], error: null })).toContain('Type the address');
    expect(searchText({ state: 'done', devices: [found], error: null })).toBe('1 device found');
    expect(searchText({ state: 'done', devices: [found, found], error: null })).toBe('2 devices found');
    expect(searchText({ state: 'failed', devices: [], error: 'no network' })).toBe('Search failed: no network');
  });
});

describe('lighting commands', () => {
  beforeEach(() => vi.mocked(invoke).mockReset().mockResolvedValue(page));

  it('calls the shell by the names and shapes Rust reads', async () => {
    await lightingSettings();
    await lightingChange({ field: 'enable', value: true });
    await lightingChange({ field: 'bandLevel', index: 2, value: 200 });
    await lightingChange({ field: 'bandColor', index: 15, value: 'red' });
    await lightingStatus();
    await lightingSetupAudioSync();
    await lightingDiscover();
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ['lighting_settings'],
      ['lighting_change', { change: { field: 'enable', value: true } }],
      ['lighting_change', { change: { field: 'bandLevel', index: 2, value: 200 } }],
      ['lighting_change', { change: { field: 'bandColor', index: 15, value: 'red' } }],
      ['lighting_status'],
      ['lighting_setup_audio_sync'],
      ['lighting_discover'],
    ]);
  });
});
