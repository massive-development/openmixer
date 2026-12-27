import type { LinkStatus } from '../ipc';

export function linkText(status: LinkStatus): string {
  if (status.error !== null) return 'Failed';
  if (!status.running) return 'Off';
  if (status.peers === 0) return 'On: no other apps yet';
  return `On: ${status.peers} other ${status.peers === 1 ? 'app' : 'apps'}`;
}

/** Who leads the session; empty while it is off. */
export function leadText(status: LinkStatus): string {
  if (!status.running) return '';
  const tempo = `${status.bpm.toFixed(1)} BPM`;
  if (status.deck === null) return `No playing deck with a beat grid. The session keeps running at ${tempo}.`;
  return `Deck ${String.fromCharCode(64 + status.deck)} leads at ${tempo}.`;
}
