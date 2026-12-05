import type { LiveFacts, LiveReason, Stem, StemsState } from './ipc';

/** A run of status text; `mono` runs are numbers, set in Ubuntu Mono. */
export interface Part {
  text: string;
  mono: boolean;
}

/** A deck's stems status: the words, and the progress strip (none, a share 0..1, or running). */
export interface DeckStatus {
  parts: Part[];
  /** Null: no strip; 'running': no estimate; else the share done, 0..1. */
  progress: number | 'running' | null;
}

const words = (text: string): Part => ({ text, mono: false });
const mono = (text: string): Part => ({ text, mono: true });

/** `1.2 s`. */
export const seconds = (ms: number): string => `${(ms / 1000).toFixed(1)} s`;

/** `83 ms`. */
export const millis = (ms: number): string => `${Math.round(ms)} ms`;

export const STARTING_TEXT = 'Checking how fast stems run on this computer…';

const REASONS: Record<LiveReason, string> = {
  noOnnxBuild: "This build can't split stems while playing.",
  modelNotInstalled: 'Install the stem model in Settings to split stems while playing.',
  licenceNotAccepted: 'Accept the stem model licence in Settings to split stems while playing.',
  belowMinimumMemory:
    'Live stems need more memory than this computer has free. Prepare stems in advance instead.',
  tooSlow: "This computer can't split stems fast enough to play live. Prepare stems in advance instead.",
  failed: 'Live stems stopped. Prepare stems in advance instead.',
};

/** Why live stems cannot run, in words; an unknown reason reads as a stop. */
export function reasonText(reason: LiveReason | null): string {
  return (reason && REASONS[reason]) ?? REASONS.failed;
}

/** The status of deck stems as the panel prints it, by the deck's stems and live stems state. */
export function deckStatus(stems: StemsState | null, loaded: boolean): DeckStatus {
  const plain = (text: string): DeckStatus => ({ parts: [words(text)], progress: null });
  if (!stems) return plain('Stems are not available.');
  const live = stems.liveStems;
  if (stems.live && live.state === 'ready') return plain('Playing from live stems');
  if (stems.live && live.state === 'separating') return separating(live.readyInMs, live.gapMs);
  if (stems.live) return plain('Playing from stems');
  if (stems.note) return plain(stems.note);
  if (!loaded) return plain('Load a track first.');
  if (stems.preparing !== null) return plain(`Preparing stems ${stems.preparing}%`);
  if (stems.cached) return plain('Stems are ready. Load them to play from stems.');
  if (live.state === 'starting') return { parts: [words(STARTING_TEXT)], progress: 'running' };
  if (live.state === 'unavailable') return plain(reasonText(live.reason));
  if (stems.loaderNote) return plain(stems.loaderNote);
  if (stems.label === 'Failed') return plain('Preparing the stems failed.');
  return plain(stems.canPrepare ? 'No stems for this track yet. Prepare them to split it.' : 'No stems for this track.');
}

function separating(readyInMs: number | null, gapMs: number | null): DeckStatus {
  if (readyInMs === null) return { parts: [words('Splitting stems')], progress: 'running' };
  const done = gapMs && gapMs > 0 ? Math.min(1, Math.max(0, 1 - readyInMs / gapMs)) : 'running';
  return { parts: [words('Splitting stems · ready in '), mono(seconds(readyInMs))], progress: done };
}

/** The header chip: `Live` (tinted while the deck plays live stems) or `Off`, and its spoken form. */
export interface LiveChip {
  word: 'Live' | 'Off';
  /** The deck plays from live stems: the on state. */
  on: boolean;
  /** Unavailable: a dashed edge. */
  dashed: boolean;
  spoken: string;
}

export function liveChip(stems: StemsState | null): LiveChip {
  const state = stems?.liveStems.state ?? 'off';
  switch (state) {
    case 'ready':
      return { word: 'Live', on: true, dashed: false, spoken: 'Live stems in use' };
    case 'separating':
      return { word: 'Live', on: false, dashed: false, spoken: 'Live stems splitting' };
    case 'starting':
      return { word: 'Live', on: false, dashed: false, spoken: 'Live stems starting' };
    case 'idle':
      return { word: 'Live', on: false, dashed: false, spoken: 'Live stems available' };
    case 'unavailable':
      return { word: 'Off', on: false, dashed: true, spoken: 'Live stems unavailable' };
    default:
      return { word: 'Off', on: false, dashed: false, spoken: 'Live stems off' };
  }
}

/** What waits for a stem, in words (`queued mute`); null when nothing does. */
export function queuedText(stem: Stem): string | null {
  const q = stem.queued;
  if (q.solo === true) return 'queued solo';
  if (q.solo === false) return 'queued solo off';
  if (q.mute === true) return 'queued mute';
  if (q.mute === false) return 'queued unmute';
  if (q.allOn) return 'queued all on';
  if (q.volume || q.filter) return 'queued change';
  return null;
}

/** The stem's name button: `Drums`, or `Drums · queued mute`. */
export function stemLabel(stem: Stem): string {
  const queued = queuedText(stem);
  return queued ? `${stem.name} · ${queued}` : stem.name;
}

/** The name button's spoken name: `Drums, muted, queued mute`. */
export function stemSpoken(stem: Stem): string {
  const queued = queuedText(stem);
  return `${stem.name}, ${stem.muted ? 'muted' : 'playing'}${queued ? `, ${queued}` : ''}`;
}

/** 'Load stems' works for a cached set, or for live stems that are ready for this deck. */
export function canLoadStems(stems: StemsState | null, loaded: boolean): boolean {
  if (!stems || !loaded) return false;
  return stems.live || stems.cached || stems.liveStems.state === 'idle';
}

const sentence = (note: string): string => {
  const text = note.trim();
  if (!text) return '';
  const head = text[0].toUpperCase() + text.slice(1);
  return /[.!?…]$/.test(head) ? head : `${head}.`;
};

/** The settings page's live stems line. */
export function liveLine(live: LiveFacts): Part[] {
  switch (live.state) {
    case 'off':
      return [words('Off')];
    case 'starting':
      return [words(STARTING_TEXT)];
    case 'unavailable':
      return [words(reasonText(live.reason))];
    case 'ready': {
      const r = live.ready;
      if (!r) return [words('Ready.')];
      const parts = [
        words(`Ready: ${r.quality} on ${r.processor}, `),
        mono(millis(r.segmentMs)),
        words(' a segment, stems '),
        mono(seconds(r.gapMs)),
        words(' after a seek.'),
      ];
      const notes = r.notes.map(sentence).filter(Boolean);
      return notes.length ? [...parts, words(` ${notes.join(' ')}`)] : parts;
    }
  }
}
