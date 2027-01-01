import { beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { discordChange, discordSettings, discordStatus, type DiscordPage, type DiscordStatus } from '../ipc';
import { detailText, refusalText, stateText, tokenText } from './discord';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

const off: DiscordStatus = { enabled: false, running: false, busy: false, phase: 'off', message: '', lastError: '' };
const page: DiscordPage = {
  enabled: false,
  consent: false,
  voiceChannelId: '',
  announceChannelId: '',
  tokenPresent: false,
  inviteUrl: null,
  status: off,
};

describe('discord page wording', () => {
  it('names each state', () => {
    expect(stateText(off)).toBe('Off');
    expect(stateText({ ...off, busy: true })).toBe('Working…');
    expect(stateText({ ...off, enabled: true, busy: true, phase: 'starting' })).toBe('Starting…');
    expect(stateText({ ...off, enabled: true, running: true, phase: 'streaming' })).toBe('Streaming');
    expect(stateText({ ...off, enabled: true, running: true, phase: 'paused' })).toBe('Paused');
    expect(stateText({ ...off, enabled: true, running: true, phase: 'waiting' })).toBe('Waiting for /join');
    expect(stateText({ ...off, running: true, busy: true, phase: 'streaming' })).toBe('Stopping…');
    expect(stateText({ ...off, enabled: true, phase: 'error' })).toBe('Error');
  });

  it('adds the bot’s words only where they say more', () => {
    expect(detailText({ ...off, phase: 'streaming', message: 'streaming to the voice channel' })).toBe('');
    expect(detailText({ ...off, phase: 'reconnecting', message: 'connection lost' })).toBe('connection lost');
    expect(detailText({ ...off, phase: 'waiting', message: 'left the voice channel' })).toBe('left the voice channel');
    expect(detailText({ ...off, phase: 'stopped', message: 'stopped' })).toBe('');
  });

  it('says where the token is, without the token', () => {
    expect(tokenText(page)).toBe('');
    expect(tokenText({ ...page, tokenPresent: true })).toBe('Saved in system keychain');
    const lastError = 'the token is kept for this session only, the keychain refused it: locked';
    expect(tokenText({ ...page, tokenPresent: true, status: { ...off, lastError } })).toBe('Kept for this session only');
  });

  it('keeps refusals as sent, except a malformed channel ID', () => {
    expect(refusalText('enable', 'add the bot token first')).toBe('add the bot token first');
    expect(refusalText('voiceChannel', 'voice channel ID is out of range')).toContain('not a channel ID');
  });
});

describe('discord commands', () => {
  beforeEach(() => vi.mocked(invoke).mockReset().mockResolvedValue(page));

  it('calls the shell by the names and shapes Rust reads', async () => {
    await discordSettings();
    await discordChange({ field: 'saveToken', value: 'abc' });
    await discordChange({ field: 'clearToken' });
    await discordStatus();
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ['discord_settings'],
      ['discord_change', { change: { field: 'saveToken', value: 'abc' } }],
      ['discord_change', { change: { field: 'clearToken' } }],
      ['discord_status'],
    ]);
  });
});
