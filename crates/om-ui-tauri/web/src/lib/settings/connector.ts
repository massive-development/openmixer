/** The Connector page's wording; values and limits come from Rust. */
import type { ConnectorStatus } from '../ipc';

export function stateText(status: ConnectorStatus): string {
  if (status.busy) return status.enabled ? 'Starting' : 'Stopping';
  if (status.running) return `Listening on ${status.addr}`;
  if (!status.enabled) return 'Off';
  return status.lastError === '' ? 'Starting' : 'Could not start';
}

export function clientsText(status: ConnectorStatus): string {
  if (status.clients === 0) return 'None connected';
  const open = status.clients === 1 ? '1 connection' : `${status.clients} connections`;
  return `${open} (${status.audioClients} audio, ${status.videoClients} video)`;
}

/** Audio lost in the mixer's own queue counts too: the listener hears it as a gap. */
export function dropsText(status: ConnectorStatus): string {
  const lost = [
    [status.audioDrops, 'audio pages'],
    [status.videoDrops, 'video frames'],
    [status.ringDrops, 'audio samples'],
  ] as const;
  const parts = lost.filter(([count]) => count > 0).map(([count, what]) => `${count} ${what}`);
  return parts.length === 0 ? 'None' : parts.join(', ');
}

/** A typed whole number; `null` for anything else, so Rust only judges its range. */
export function typedCount(text: string): number | null {
  return /^\s*\d{1,9}\s*$/.test(text) ? Number(text) : null;
}
