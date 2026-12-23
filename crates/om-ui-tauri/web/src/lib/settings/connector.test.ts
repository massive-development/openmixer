import { describe, expect, it } from 'vitest';
import type { ConnectorStatus } from '../ipc';
import { clientsText, dropsText, stateText, typedCount } from './connector';

const off: ConnectorStatus = {
  enabled: false,
  running: false,
  busy: false,
  addr: '',
  exposed: false,
  clients: 0,
  audioClients: 0,
  videoClients: 0,
  audioDrops: 0,
  videoDrops: 0,
  clientDrops: [],
  ringDrops: 0,
  uptimeMs: 0,
  lastError: '',
};

describe('connector page wording', () => {
  it('names each state', () => {
    expect(stateText(off)).toBe('Off');
    expect(stateText({ ...off, enabled: true, busy: true })).toBe('Starting');
    expect(stateText({ ...off, busy: true })).toBe('Stopping');
    expect(stateText({ ...off, enabled: true, running: true, addr: '127.0.0.1:8788' })).toBe('Listening on 127.0.0.1:8788');
    expect(stateText({ ...off, enabled: true, lastError: 'cannot listen' })).toBe('Could not start');
  });

  it('counts clients and losses', () => {
    expect(clientsText(off)).toBe('None connected');
    expect(clientsText({ ...off, clients: 1 })).toBe('1 connection (0 audio, 0 video)');
    expect(clientsText({ ...off, clients: 3, audioClients: 1, videoClients: 1 })).toBe('3 connections (1 audio, 1 video)');
    expect(dropsText(off)).toBe('None');
    expect(dropsText({ ...off, audioDrops: 2, videoDrops: 5 })).toBe('2 audio pages, 5 video frames');
  });

  it('takes only whole numbers', () => {
    expect(typedCount(' 8788 ')).toBe(8788);
    for (const bad of ['', '-1', '1.5', '8k', '1e3', '12345678901']) expect(typedCount(bad)).toBeNull();
  });
});
