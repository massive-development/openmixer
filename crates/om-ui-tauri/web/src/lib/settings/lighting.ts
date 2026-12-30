import type { LightingChange, LightingMode, LightingPage, LightingPattern, LightingStatus } from '../ipc';

export const MODES: ReadonlyArray<{ id: LightingMode; label: string; hint: string }> = [
  { id: 'auto', label: 'Auto', hint: 'WLED effects when audio sync is ready, otherwise OpenMixer pixels.' },
  { id: 'wledEffects', label: 'WLED effects', hint: 'WLED draws its own audio effects from the spectrum. Needs audio sync.' },
  { id: 'pixels', label: 'OpenMixer pixels', hint: 'OpenMixer draws every LED, in your pattern and band colours.' },
];

export const PATTERNS: ReadonlyArray<{ id: LightingPattern; label: string }> = [
  { id: 'spectrum', label: 'Spectrum' },
  { id: 'vuMeter', label: 'VU meter' },
  { id: 'pulse', label: 'Pulse' },
];

const PHASES: Record<LightingStatus['phase'], string> = { stopped: 'Off', starting: 'Starting…', streaming: 'Streaming', failed: 'Failed' };

export function stateText(status: LightingStatus): string {
  const mode = status.phase === 'streaming' ? MODES.find((m) => m.id === status.effectiveMode) : undefined;
  return mode ? `${PHASES[status.phase]}: ${mode.label}` : PHASES[status.phase];
}

/** What the last search has to say; empty before the first. */
export function searchText({ state, devices, error }: LightingStatus['discovery']): string {
  if (state === 'searching') return 'Searching the network…';
  if (state === 'failed') return `Search failed: ${error ?? 'unknown reason'}`;
  if (state !== 'done') return '';
  if (devices.length === 0) return 'No WLED devices answered. Type the address instead.';
  return devices.length === 1 ? '1 device found' : `${devices.length} devices found`;
}

export function deviceText(status: LightingStatus): string {
  const parts = [status.deviceName, status.firmware && `WLED ${status.firmware}`, status.deviceLeds > 0 && `${status.deviceLeds} LEDs`];
  return parts.filter(Boolean).join(' · ') || 'Not found yet';
}

/** Whether WLED says something is driving it in real time, and what. */
export function liveText(status: LightingStatus): string {
  if (!status.live) return 'No';
  const mode = status.liveMode || 'Yes';
  return status.liveSource ? `${mode} from ${status.liveSource}` : mode;
}

/** A yes or no the device gave; until it has answered, that nobody knows. */
export function checkedText(status: LightingStatus, known: boolean, yes: string, no: string): string {
  if (known) return yes;
  if (status.phase === 'stopped') return 'Not checked';
  return status.phase === 'starting' ? 'Checking…' : no;
}

/** The line under the headline: what is happening, or the one thing to do next. */
export function guidance(page: LightingPage): string {
  const { status, host } = page;
  if (host === '') return 'Enter the address of your WLED device to begin.';
  if (status.phase === 'stopped') return `Switch the lights on to start sending to ${host}.`;
  if (status.phase === 'starting') return `Looking for WLED at ${host}…`;
  if (status.phase === 'failed') return 'Nothing is being sent. Check the address, and that WLED is powered and on this network.';
  if (!status.reachable) return 'Sending, but WLED does not answer. Check that it is powered and on this network.';
  if (status.effectiveMode === 'pixels') return `Drawing every LED on ${status.deviceName || host}.`;
  return status.audioSyncReady ? 'WLED is listening. Pick an audio-reactive effect in WLED.' : 'WLED is not listening yet. Set up audio sync below.';
}

/** Marks the mode card that is in use, and says when Auto was the one to pick it. */
export function modeTag(id: LightingMode, selected: LightingMode, status: LightingStatus): string {
  if (status.effectiveMode !== id) return '';
  return selected === 'auto' ? 'Picked by Auto' : 'In use';
}

/** Where audio sync stands, in a word or a next step. */
export function syncText(page: LightingPage, setup: SetupView): string {
  if (setup.busy) return 'Setting up…';
  if (setup.failure !== '') return 'Setup failed';
  if (page.status.audioSyncReady) return 'Ready';
  if (setup.succeeded) return 'Saved. Restart WLED if this does not turn to ready.';
  if (page.host === '') return 'Enter the WLED address first';
  return page.status.reachable ? 'Not set up' : 'Not checked';
}

/** What moves the channels, and why they can or cannot be dragged. */
export function deskText(manual: boolean, status: LightingStatus): string {
  if (!manual) return 'The channels follow the mix. The marks show your manual levels; choose Manual to drag them.';
  return status.phase === 'stopped' ? 'Drag a channel to set its level. The levels are sent once the lights are on.' : 'Drag a channel to set its level. The mix is ignored until you go back to Live mix.';
}

/** What the strip above the channels is a picture of. */
export function stripText(status: LightingStatus, pattern: LightingPattern): string {
  if (status.phase !== 'streaming') return 'Strip preview, dark while nothing is sent';
  if (status.effectiveMode === 'wledEffects') return 'Spectrum sent to WLED, which draws its own effect from it';
  return `Strip preview: ${PATTERNS.find((p) => p.id === pattern)?.label}`;
}

/** A band's centre frequency, short enough for its channel: "1120-1421 Hz" is "1.3k". */
export function bandCaption(label: string): string {
  const edges = /^(\d+)-(\d+) Hz$/.exec(label);
  if (!edges) return label;
  const centre = Math.sqrt(Number(edges[1]) * Number(edges[2]));
  return centre < 1000 ? centre.toFixed(0) : `${(centre / 1000).toFixed(1)}k`;
}

/** The advanced settings at a glance, for the closed section. */
export function advancedChips(page: LightingPage): string[] {
  const chips = [
    `Sensitivity ${page.sensitivity}%`,
    page.autoGain && 'Auto gain',
    `Brightness ${page.brightness}`,
    `Gamma ${page.gamma.toFixed(1)}`,
    `${page.fps} fps`,
    page.ledCount > 0 ? `${page.ledCount} LEDs` : 'LEDs auto',
    page.mirror && 'Mirrored',
    page.reverse && 'Reversed',
  ];
  return chips.filter((chip) => chip !== false);
}

/** One LED of the preview: the band it takes its colour from, and how brightly it is lit, 0 to 1. */
export interface Led {
  band: number;
  light: number;
}
export type StripFrame = { bands: readonly number[]; level: number };
export type StripLook = Pick<LightingPage, 'pattern' | 'brightness' | 'mirror' | 'reverse'>;

/** A made-up moment of music, so each pattern choice can be drawn as it would look. */
export const SAMPLE: StripFrame = { bands: [254, 230, 170, 120, 90, 140, 190, 150, 100, 70, 120, 160, 110, 70, 50, 30], level: 160 };

/** Where an LED sits along the pattern, and the pattern's length. */
function place(led: number, count: number, look: StripLook, fromCentre: boolean): { position: number; length: number } {
  const length = look.mirror ? Math.ceil(count / 2) : count;
  let position = look.mirror ? Math.min(led, count - 1 - led) : led;
  if (look.mirror && fromCentre) position = length - 1 - position;
  if (look.reverse) position = length - 1 - position;
  return { position, length };
}

/**
 * The strip as OpenMixer draws it. Follows `render_pixels` in `om-lighting`, without its gamma,
 * which corrects for LEDs and not for a screen, and its boost on peaks, which the status leaves out.
 */
export function stripLeds(frame: StripFrame, look: StripLook, count: number): Led[] {
  const { bands, level } = frame;
  const full = look.brightness / 255;
  const loudest = bands.indexOf(Math.max(...bands));
  return Array.from({ length: count }, (_, led) => {
    if (look.pattern === 'pulse') return { band: loudest, light: (level / 255) * full };
    const { position, length } = place(led, count, look, look.pattern === 'vuMeter');
    const band = Math.floor((position * bands.length) / length);
    if (look.pattern === 'vuMeter') return { band, light: position < Math.ceil((level * length) / 255) ? full : 0 };
    return { band, light: Math.min(1, (bands[band] ?? 0) / 254) * full };
  });
}

/** A 0..255 level as a bar height. */
export function levelPercent(level: number | undefined): number {
  return Math.round((Math.min(255, Math.max(0, level ?? 0)) / 255) * 100);
}

/** Why a typed address cannot be sent; empty when Rust can judge it. */
export function hostProblem(text: string): string {
  const host = text.trim();
  if (host === '') return 'Enter the address of the WLED device.';
  return /[\s/\p{Cc}]/u.test(host) ? 'Enter an IP address or host name, without http:// or a path.' : '';
}

/** A typed whole number within `min..max`, or null. */
export function typedWhole(text: string, min: number, max: number): number | null {
  const value = Number(text);
  return /^\s*\d+\s*$/.test(text) && value >= min && value <= max ? value : null;
}

/** The text fields, as typed. */
export type Drafts = Record<'host' | 'ddpPort' | 'syncPort' | 'ledCount', string>;
export type DraftField = keyof Drafts;

export function draftsOf(page: LightingPage): Drafts {
  return { host: page.host, ddpPort: String(page.ddpPort), syncPort: String(page.syncPort), ledCount: String(page.ledCount) };
}

/**
 * The text fields after a reply: an untouched field, or the one just `sent`, follows the new
 * page; anything typed and not yet applied stays.
 */
export function keptDrafts(drafts: Drafts, previous: LightingPage, next: LightingPage, sent?: { field: DraftField; text: string }): Drafts {
  const before = draftsOf(previous);
  const after = draftsOf(next);
  const kept = { ...drafts };
  for (const field of Object.keys(kept) as DraftField[]) {
    if (kept[field] === before[field] || (sent?.field === field && kept[field] === sent.text)) kept[field] = after[field];
  }
  return kept;
}

/** Names the one control an edit belongs to. */
export function controlKey(change: LightingChange): string {
  return 'index' in change ? `${change.field}:${change.index}` : change.field;
}

/** Where a refusal is shown: next to the control that caused it. */
export type Place = 'switch' | 'host' | 'mode' | 'pattern' | 'setup' | 'spectrum' | 'flashing' | 'audio' | 'pixels' | 'network';

export const PLACES: Readonly<Record<LightingChange['field'], Place>> = {
  enable: 'switch',
  host: 'host',
  mode: 'mode',
  pattern: 'pattern',
  manualSpectrum: 'spectrum',
  bandLevel: 'spectrum',
  bandColor: 'spectrum',
  ddpPort: 'network',
  syncPort: 'network',
  ledCount: 'pixels',
  brightness: 'pixels',
  fps: 'pixels',
  gamma: 'pixels',
  sensitivity: 'audio',
  autoGain: 'audio',
  maxFlashes: 'flashing',
  syncMulticast: 'network',
  mirror: 'pixels',
  reverse: 'pixels',
};

export const placeOf = (change: LightingChange): Place => PLACES[change.field];

/** Runs tasks one at a time in the order given, so edits reach the shell as they were made. */
export function serialQueue(): (task: () => Promise<void>) => Promise<void> {
  let last: Promise<void> = Promise.resolve();
  return (task) => {
    const run = last.then(task);
    last = run.catch(() => undefined);
    return run;
  };
}

export interface SetupView {
  busy: boolean;
  succeeded: boolean;
  failure: string;
}

/** What the setup button and the lines by it show; `requesting` is the command still on its way. */
export function setupView(requesting: boolean, status: LightingStatus): SetupView {
  const busy = requesting || status.setup === 'running';
  return {
    busy,
    succeeded: !busy && status.setup === 'succeeded',
    failure: !busy && status.setup === 'failed' ? status.lastError || 'Audio sync setup failed.' : '',
  };
}

export interface LiveSender<V> {
  /** A newer value: sent now, or as the next one due. */
  push(value: V): void;
  /** Sends a waiting value at once and leaves no timer running. */
  flush(): void;
  /** Resolves once nothing is waiting or on its way. */
  idle(): Promise<void>;
}

/**
 * Sends a value that changes while a control is held: the first at once, then at most one per
 * `intervalMs` and never before the last was answered, always ending on the newest.
 */
export function liveSender<V>(intervalMs: number, send: (value: V) => Promise<void>): LiveSender<V> {
  let next: { value: V } | undefined;
  let last: { value: V } | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let sending = 0;
  let waiting: Array<() => void> = [];

  function fire(): void {
    const item = next;
    if (!item) return;
    next = undefined;
    last = item;
    sending += 1;
    timer = setTimeout(cooled, intervalMs);
    const answered = (): void => {
      sending -= 1;
      if (timer === undefined) fire();
      if (sending > 0 || next) return;
      waiting.forEach((done) => done());
      waiting = [];
    };
    void send(item.value).then(answered, answered);
  }

  function cooled(): void {
    timer = undefined;
    if (sending === 0) fire();
  }

  return {
    push(value) {
      // A release repeats the last value dragged to.
      if (!next && last?.value === value) return;
      next = { value };
      if (timer === undefined && sending === 0) fire();
    },
    flush() {
      // The running cooldown goes first: sending starts another, which is then dropped too.
      clearTimeout(timer);
      fire();
      clearTimeout(timer);
      timer = undefined;
    },
    idle() {
      return sending === 0 && !next ? Promise.resolve() : new Promise((done) => waiting.push(done));
    },
  };
}
