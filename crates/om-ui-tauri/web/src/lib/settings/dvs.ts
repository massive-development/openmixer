/** The DVS page's wording and formatting; values and limits come from Rust. */
import type { DvsState } from '../ipc';

export const DVS_MODES: readonly { id: string; label: string; note: string }[] = [
  { id: 'absolute', label: 'Absolute', note: 'The record sets the position and speed: a needle drop jumps the track.' },
  { id: 'relative', label: 'Relative', note: 'The record sets the speed and movement only, so cue points and jumps stay where you put them.' },
  { id: 'internal', label: 'Internal', note: 'The deck plays by itself. The record is read but does not move it.' },
  { id: 'thru', label: 'Thru', note: 'The input is mixed into the master output, for ordinary records. Decks are not changed.' },
];

export function modeNote(id: string): string {
  return DVS_MODES.find((m) => m.id === id)?.note ?? '';
}

const STATES: Record<DvsState, string> = {
  noSignal: 'No signal',
  stopped: 'Record stopped',
  unreadable: 'Signal not readable',
  acquiring: 'Finding position',
  locked: 'Locked',
};

/** The status headline: DVS off and a missing input come before what the decoder says. */
export function stateText(status: { enabled: boolean; inputDevice: string; state: DvsState }): string {
  if (!status.enabled) return 'Off';
  if (status.inputDevice === '') return 'No input';
  return STATES[status.state];
}

/** `Inputs 3 and 4` for pair 1. */
export function pairLabel(pair: number): string {
  return `Inputs ${pair * 2 + 1} and ${pair * 2 + 2}`;
}

/** The chip has room for a word or two. */
const CHIP_STATES: Record<DvsState, string> = {
  noSignal: 'No signal',
  stopped: 'Stopped',
  unreadable: 'Bad signal',
  acquiring: 'Finding',
  locked: 'Locked',
};

/** The deck chip's few words, and whether the DJ has something to fix. */
export function chipState(status: { enabled: boolean; mode: string; inputDevice: string; state: DvsState; error: string }): { text: string; warn: boolean; good: boolean } {
  // The record is not followed in internal mode, so nothing about it is a fault there.
  if (status.mode === 'internal') return { text: 'Deck plays itself', warn: false, good: false };
  if (status.mode === 'thru') {
    return status.error === '' ? { text: 'Thru', warn: false, good: true } : { text: 'Thru off', warn: true, good: false };
  }
  return {
    text: status.inputDevice === '' ? 'No input' : CHIP_STATES[status.state],
    warn: status.inputDevice === '' || status.state === 'noSignal' || status.state === 'unreadable',
    good: status.inputDevice !== '' && status.state === 'locked',
  };
}

/** `14:05.3`; a negative or non-finite time reads as zero. */
export function vinylTime(seconds: number): string {
  const tenths = Number.isFinite(seconds) ? Math.max(0, Math.round(seconds * 10)) : 0;
  const minutes = Math.floor(tenths / 600);
  const rest = ((tenths % 600) / 10).toFixed(1).padStart(4, '0');
  return `${minutes}:${rest}`;
}

/** Signed percent of normal speed: `+100.0 %`, `−50.0 %`. */
export function speedText(speed: number): string {
  if (!Number.isFinite(speed)) return '0.0 %';
  const percent = (Math.abs(speed) * 100).toFixed(1);
  if (percent === '0.0') return '0.0 %';
  return `${speed < 0 ? '−' : '+'}${percent} %`;
}

/** The input choices: the system default, the devices found and a stored one that is absent. */
export function deviceChoices(devices: readonly string[], stored: string): { value: string; label: string }[] {
  // Inputs are stored by name, so a repeated one is one choice (and the list is keyed by it).
  const names = [...new Set(devices)];
  const choices = [{ value: '', label: 'System default' }, ...names.map((name) => ({ value: name, label: name }))];
  if (stored !== '' && !devices.includes(stored)) choices.push({ value: stored, label: `${stored} (not connected)` });
  return choices;
}

/** Minutes typed for an export, as whole seconds; null when it is not a length the app accepts. */
export function exportSeconds(minutes: string, min: number, max: number): number | null {
  const seconds = Math.round(Number(minutes) * 60);
  return minutes.trim() !== '' && seconds >= min && seconds <= max ? seconds : null;
}

/** The suggested file name, saying which record length plays it back. */
export function exportName(seconds: number, sampleRate: number): string {
  return `openmixer-timecode-${Number((seconds / 60).toFixed(2))}min-${sampleRate / 1000}k.wav`;
}
