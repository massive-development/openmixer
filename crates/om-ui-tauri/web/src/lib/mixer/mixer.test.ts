import { readFileSync } from 'node:fs';
import { render } from 'svelte/server';
import { describe, expect, it } from 'vitest';
import type { ControlSpec, Controls } from '../ipc';
import type { ChannelFrame } from '../packet';
import ChannelStrip from './ChannelStrip.svelte';
import Mixer from './Mixer.svelte';

const spec = (id: string, label: string, kind: ControlSpec['kind'] = 'continuous'): ControlSpec => ({
  id,
  min: 0,
  max: 1,
  default: 0,
  detent: null,
  kind,
  label,
  law: { kind: 'linear' },
  ticks: [],
  snap: null,
  readout: kind === 'continuous' ? 'percent' : null,
});

const controls: Controls = {
  'ch1.pfl': spec('mixer.ch1.pfl', 'Cue', 'toggle'),
  'mixer.cue.mix': spec('mixer.cue.mix', 'MIX'),
  'mixer.cue.level': spec('mixer.cue.level', 'VOL'),
};

const frame = (pfl: boolean): ChannelFrame => ({
  left: 0,
  right: 0,
  fader: 1,
  trim: 1,
  filter: 0,
  eq: [0, 0, 0],
  pfl,
});

const scale = { floorDb: -48, midDb: -12, highDb: -3 };

function strip(pfl: boolean): string {
  return render(ChannelStrip, { props: { channel: 1, controls, frame: frame(pfl), stamp: 0, scale } }).body;
}

describe('headphone cue controls', () => {
  it('draws a cue button named for its channel that reports its state', () => {
    for (const on of [false, true]) {
      const body = strip(on);
      expect(body).toContain('aria-label="Channel B headphone cue"');
      expect(body).toContain('data-control="ch1.pfl"');
      expect(body).toContain(`aria-pressed="${on}"`);
    }
  });

  it('draws the phones knobs under the master with names a screen reader can tell apart', () => {
    const body = render(Mixer, { props: { controls, snapshot: null } }).body;
    expect(body).toContain('aria-label="Headphones"');
    expect(body).toContain('aria-label="Headphone mix, cue to master"');
    expect(body).toContain('aria-label="Headphone level"');
  });

  it('draws none of it for a shell that lists no cue ids', () => {
    const body = render(Mixer, { props: { controls: {}, snapshot: null } }).body;
    expect(body).not.toContain('headphone cue');
    expect(body).not.toContain('Headphones');
  });
});

// The placement is CSS, which the server render does not lay out, so the grid itself is pinned (#154).
describe('channel strip layout', () => {
  const source = new TextDecoder().decode(readFileSync(new URL('./ChannelStrip.svelte', import.meta.url)));

  it('stands the meter directly beside the knob column, mirrored on channel B', () => {
    expect(source).toContain("'knobs meter fader'");
    expect(source).toContain("'fader meter knobs'");
  });
});
