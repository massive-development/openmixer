/** The Discord page's wording; values and refusals come from Rust. */
import type { DiscordChange, DiscordPage, DiscordStatus } from '../ipc';

const PHASES: Record<DiscordStatus['phase'], string> = {
  off: 'Off',
  starting: 'Starting…',
  connecting: 'Connecting to Discord…',
  joining: 'Joining the voice channel…',
  streaming: 'Streaming',
  paused: 'Paused',
  waiting: 'Waiting for /join',
  reconnecting: 'Reconnecting…',
  error: 'Error',
  stopped: 'Stopped',
};

export function stateText(status: DiscordStatus): string {
  if (status.busy && !status.enabled && status.running) return 'Stopping…';
  // A keychain call also counts as busy, before the bot is switched on.
  if (status.busy && status.phase === 'off') return 'Working…';
  return PHASES[status.phase];
}

/** The bot's own words, only where they add to the state. */
export function detailText(status: DiscordStatus): string {
  const telling = status.phase === 'reconnecting' || status.phase === 'waiting' || status.phase === 'stopped';
  return telling && status.message !== 'stopped' && status.message !== status.lastError ? status.message : '';
}

/** What the page can say about the token without ever having it. */
export function tokenText(page: DiscordPage): string {
  if (!page.tokenPresent) return '';
  // Rust reports a keychain that refused the token in the last error.
  return page.status.lastError.includes('keychain') ? 'Kept for this session only' : 'Saved in system keychain';
}

/** Rust refuses a malformed channel ID as "out of range", which says little to a DJ. */
export function refusalText(field: DiscordChange['field'], error: string): string {
  const channel = field === 'voiceChannel' || field === 'announceChannel';
  return channel && error.includes('out of range') ? 'That is not a channel ID: it is the long number Copy Channel ID gives.' : error;
}
