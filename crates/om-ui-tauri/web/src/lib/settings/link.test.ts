import { readFileSync } from 'node:fs';
import { invoke } from '@tauri-apps/api/core';
import { describe, expect, it, vi } from 'vitest';
import { linkChange, linkSettings, linkStatus, type LinkPage, type LinkStatus } from '../ipc';
import { leadText, linkText } from './link';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn().mockResolvedValue({}) }));

const status: LinkStatus = { running: true, peers: 0, bpm: 128, deck: 1, error: null };

describe('link page', () => {
  // The same literals are read by `om-ui-tauri/src/settings/link.rs`.
  it('calls the commands with the change the host reads', async () => {
    await linkSettings();
    await linkChange({ field: 'offset', value: -20 });
    await linkStatus();
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ['link_settings'],
      ['link_change', { change: { field: 'offset', value: -20 } }],
      ['link_status'],
    ]);
  });

  it('says who is connected and who leads', () => {
    expect(linkText({ ...status, running: false })).toBe('Off');
    expect(linkText({ ...status, running: false, error: 'x' })).toBe('Failed');
    expect(linkText(status)).toBe('On: no other apps yet');
    expect(linkText({ ...status, peers: 1 })).toBe('On: 1 other app');
    expect(linkText({ ...status, peers: 2 })).toBe('On: 2 other apps');
    expect(leadText(status)).toBe('Deck A leads at 128.0 BPM.');
    expect(leadText({ ...status, deck: null })).toContain('keeps running at 128.0 BPM');
    expect(leadText({ ...status, running: false })).toBe('');
  });

  it('has the fields Rust sends', () => {
    const url = new URL('../../../../../../fixtures/ui-bridge/link-page.json', import.meta.url);
    const sent = JSON.parse(new TextDecoder().decode(readFileSync(url)));
    const page: Record<keyof LinkPage, true> = { enabled: true, offsetMs: true, maxOffsetMs: true, status: true };
    expect(Object.keys(sent).sort()).toEqual(Object.keys(page).sort());
    expect(Object.keys(sent.status).sort()).toEqual(Object.keys(status).sort());
  });
});
