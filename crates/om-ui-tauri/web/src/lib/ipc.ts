import { Channel, invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import type { BenchStats } from './bench';
import type { KnobReadout } from './controls/readout';
import type { LayoutMap } from './drive';
import { tryDecode, type Snapshot } from './packet';
import { decodePeaks, type Peaks } from './peaks';

/** A front-end control key such as `deck0.play` or `mixer.crossfader`; `controls` lists them. */
export type ControlKey = string;

/** How a control is pressed or moved. */
export type ControlKind = 'toggle' | 'trigger' | 'momentary' | 'continuous' | 'choice';

/** One control as the shell lists it, from the GPUI widget models; values are engine units. */
export interface ControlSpec {
  id: string;
  min: number;
  max: number;
  /** What a double-click restores. */
  default: number;
  /** The value a knob's pointer points straight up for; null when the model has none. */
  detent: number | null;
  kind: ControlKind;
  /** The word GPUI prints on the control; empty where it prints none. */
  label: string;
  /** How travel maps to the value: the taper GPUI's fader uses, else linear. */
  law: ControlLaw;
  /** The dB marks GPUI draws beside the control, loudest first; empty where it draws none. */
  ticks: ControlTick[];
  /** The detent pull GPUI applies while the control is dragged; null where it has none. */
  snap: ControlSnap | null;
  /** How the knob's value prints under its label, by GPUI's readout; null for a control that is no knob. */
  readout: KnobReadout | null;
  /** What a choice offers, in the order it is drawn; empty for every other kind. */
  options: ControlOption[];
}

/** One option of a choice: the value it sends, the word on it and what it does. */
export interface ControlOption {
  value: number;
  label: string;
  hint: string;
}

/**
 * Travel `0..1` to value: linear (a detent strictly inside the range still takes the middle), or
 * piecewise linear through `[position, value]` knots, positions rising from 0 to 1.
 */
export type ControlLaw = { kind: 'linear' } | { kind: 'knots'; knots: [number, number][] };

/** One scale mark: travel position, the text GPUI prints there (empty for none), long mark, 0 dB mark. */
export interface ControlTick {
  pos: number;
  label: string;
  major: boolean;
  unity: boolean;
}

/** A dragged knob's pull: a value within `width` of `at`, inclusive, becomes `at`. */
export interface ControlSnap {
  at: number;
  width: number;
}

/** Every control the shell lists, by key. */
export type Controls = Record<ControlKey, ControlSpec>;

/** One level's place in the `deckPeaks` bytes. */
export interface PeakLevel {
  samplesPerPoint: number;
  len: number;
}

/** One hot cue's stored colour and label; `colour` is `#rrggbb`, or null when it has none. */
export interface HotcueMeta {
  colour: string | null;
  label: string;
}

/** One analysed structure section on the track, in source frames. */
export interface SectionHint {
  /** "intro", "build", "drop", "main", "breakdown" or "outro". */
  label: string;
  startFrame: number;
  endFrame: number;
}

/** One vocal-activity region on the track, in source frames. */
export interface VocalRegionHint {
  startFrame: number;
  endFrame: number;
  /** 0..1 confidence from the analyser. */
  confidence: number;
  /** True for a full-mix estimate rather than a separated-stem detection. */
  fallback: boolean;
}

/** One zoom step: its span and the words that name it. */
export interface ZoomLevel {
  seconds: number;
  label: string;
}

/** A track's zoom steps: its phrases or bars, else fixed seconds. */
export interface ZoomPlan {
  levels: ZoomLevel[];
  defaultStep: number;
  source: 'phrase' | 'bar' | 'seconds';
}

/** Where a deck's waveform display stands while analysis runs. */
export type WaveformState = 'none' | 'pending' | 'partial' | 'complete' | 'failed';

/** Live waveform progress from the shell: covered share and snapshot order. */
export interface WaveformProgress {
  state: WaveformState;
  /** Share of the track shown by the waveform, 0..1. */
  coverage: number;
  /** Snapshot contract version; 0 when no progress is known. */
  version: number;
  /** Analysis attempt that produced the shown waveform; higher is newer. */
  attempt: number;
  /** Snapshot revision within the attempt; higher is newer. */
  revision: number;
}

/** A deck's track as the shell reports it; `null` where the track has no value. */
export interface DeckInfo {
  title: string;
  /** The library track loaded in the deck, for its cover art; null when empty or not from a library. */
  trackId: number | null;
  artist: string;
  bpm: number | null;
  key: string | null;
  /** Source frame of the grid's beat 0, a downbeat. */
  firstBeatFrame: number | null;
  /** Beats per bar of the grid (default 4). */
  beatsPerBar: number;
  /** 0..1 confidence of the analysed grid, or null for a stored/manual grid. */
  gridConfidence: number | null;
  /** True when the analysed grid is below the low-confidence threshold. */
  gridLowConfidence: boolean;
  sampleRate: number;
  numSamples: number;
  /** False for a colourless silhouette (all height in the low byte). */
  spectral: boolean;
  levels: PeakLevel[];
  hotcues: (number | null)[];
  /** The deck's main cue point in source frames, or null when unset. */
  mainCue: number | null;
  /** Stored colour and label per hot cue slot, aligned with `hotcues`. */
  hotcueMeta: HotcueMeta[];
  /** Suggested cue positions in source frames, ascending. */
  cueSuggestions: number[];
  /** Structure sections on the track; empty until its structure is known. */
  sections: SectionHint[];
  /** Vocal-activity regions on the track; empty when none are cached. */
  vocalRegions: VocalRegionHint[];
  /** The zoom levels for the track, from the shell. */
  zoom: ZoomPlan;
  /** Counts every change to the deck: track, waveform, hot and main cues, stored cue label/colour, structure. */
  generation: number;
  /** Counts waveform changes only; the peaks are fetched again only when it moves. */
  peaksGeneration: number;
  /** Whether the waveform is complete, filling in, pending, failed or absent. */
  waveformProgress: WaveformProgress;
  /** Why the deck cannot go on with its track, in the shell's words, or null. */
  fault: string | null;
  /** The title as GPUI's deck header prints it: the track's, or its words for an empty deck. */
  titleText: string;
  /** The key as GPUI's deck header prints it, or `--`. */
  keyText: string;
}

/** Payload of the `deck-changed` event. */
export interface DeckChanged {
  deck: number;
  generation: number;
}

/** The waveform constants the GPUI strip uses. */
export interface WaveformStyle {
  fill: number;
  playedBrightness: number;
  /** A column with any height reaches at least this far from the centre line, in CSS px. */
  minHalfPx: number;
  /** Fixed-seconds zoom levels, used until a deck has a grid or phrase. */
  zoom: ZoomPlan;
}

/**
 * One deck's waveform lane ink (`om_ui::waveform::StripInk`, Low-Band style): colours as `#rrggbb`
 * with their alphas apart, marker sizes in CSS px.
 */
export interface StripInk {
  well: string;
  body: string;
  highs: string;
  /** Dim placeholder colour and opacity for missing waveform audio. */
  pending: string;
  pendingAlpha: number;
  /** Opacity of the high band over the body (`LOW_BAND_HIGH_ALPHA`). */
  highsAlpha: number;
  /**
   * The overview covers its played part with this (the zoomed lanes do not shade it); null when the
   * style dims it by `playedBrightness` instead.
   */
  playedShade: string | null;
  playedShadeAlpha: number | null;
  gridBar: string;
  gridBarAlpha: number;
  gridBeat: string;
  gridBeatAlpha: number;
  playhead: string;
  playheadHalo: string | null;
  playheadHaloWidth: number;
  playheadWidth: number;
  cueGuide: string;
  cueGuideAlpha: number;
  mainCue: string;
  /** Hot cue 1..8 colours. */
  cues: string[];
  /** Theme tokens a cue flag picks readable text from against a stored cue colour. */
  textPrimary: string;
  onAccent: string;
  /** Structure section wash and edge. */
  sectionFill: string;
  sectionFillAlpha: number;
  sectionEdge: string;
  sectionEdgeAlpha: number;
  /** A section label's text and the well chip behind it. */
  sectionLabel: string;
  sectionLabelBg: string;
  sectionLabelSize: number;
  sectionLabelGap: number;
  sectionLabelMinWidthPx: number;
  /** Vocal-activity overlay wash and edge, from the theme's vocal-region token. */
  vocalRegion: string;
  vocalRegionFillAlpha: number;
  vocalRegionEdgeAlpha: number;
  barNumberSize: number;
  barNumberInset: number;
  barNumberMinSpacingPx: number;
  cueFlagWidth: number;
  cueFlagHeight: number;
}

/** Deck `deck`'s waveform lane ink. */
export const stripInk = (deck: number): Promise<StripInk> => invoke<StripInk>('strip_ink', { deck });

/** The active theme as one `:root` block of `--om-*` variables. */
export const themeCss = (): Promise<string> => invoke<string>('theme_css');

/** Why the last settings change was not saved, or null. */
export const saveNotice = (): Promise<string | null> => invoke<string | null>('save_notice');

/** Tells the shell the window's size; the new theme CSS when that changed the density. */
export const windowResized = (width: number, height: number): Promise<string | null> =>
  invoke<string | null>('window_resized', { width, height });

/** Tells the shell the window has painted; a smoke run exits on it. */
export const ready = (): Promise<void> => invoke<void>('ready');

/** How the shell runs the window: smoke, frame bench, frame cap, the notice, the frame counter. */
export interface RunConfig {
  /** A smoke run must see a snapshot before it calls `ready`. */
  smoke: boolean;
  /** Seconds to record frames for (`--ui-bench`); null when not benching. */
  benchSeconds: number | null;
  /** The lanes' frame cap (`--ui-fps-cap`); 0 is uncapped. */
  fpsCap: number;
  /** The notice the top bar shows (the mock device); null for none. */
  banner: string | null;
  /** Whether the top bar shows the frame counter (`--ui-bench`, `--debug-panel`); hidden, it is not computed. */
  hud: boolean;
  /** A `--ui-drive-out` run: the front end sends its layout map through `uiLayout`. */
  drive: boolean;
  /** Start with the sampler drawer open (`--demo-scene=sampler`). */
  samplerOpen: boolean;
  /** Start with the FX strip open (`--demo-scene=fx`). */
  fxOpen: boolean;
  /** Start deck A on its stems tab (`--demo-scene=stems`). */
  stemsTab: boolean;
  /** Settings overlay page to open at start (`--settings[=TAB]`), or null to keep it closed. */
  settingsTab: string | null;
}


/** The About page's data: app version, source URL and generated third-party notices. */
export interface AboutInfo {
  version: string;
  sourceUrl: string;
  license: string;
  notices: string;
}

export const aboutInfo = (): Promise<AboutInfo> => invoke<AboutInfo>('about_info');

/** The shell's run options. */
export const runConfig = (): Promise<RunConfig> => invoke<RunConfig>('run_config');

/** Hands the controls' rectangles to the shell, which writes them for a driver (`--ui-drive-out` only). */
export const uiLayout = (map: LayoutMap): Promise<void> => invoke<void>('ui_layout', { map });

/** Hands the bench result to the shell, which writes it and exits. */
export const benchDone = (stats: BenchStats): Promise<void> => invoke<void>('bench_done', { stats });

/** The waveform constants of the GPUI strip. */
export const waveformStyle = (): Promise<WaveformStyle> => invoke<WaveformStyle>('waveform_style');

/** Starts the 30 Hz snapshot stream (replacing any earlier one); bytes that do not decode are dropped. */
export function startStream(onSnapshot: (s: Snapshot) => void): Promise<void> {
  const channel = new Channel<ArrayBuffer>();
  channel.onmessage = (bytes) => {
    const snap = tryDecode(bytes, performance.now());
    if (snap) onSnapshot(snap);
  };
  return invoke<void>('start_stream', { channel });
}

/** Whether the smoke run must start deck A through `control` before `ready` (a library loads it). */
export const isSmokePlay = (): Promise<boolean> => invoke<boolean>('smoke_play');

/** The spec for `key`; throws for a key the shell did not list. */
export function resolveControl(controls: Controls, key: string): ControlSpec {
  if (!Object.hasOwn(controls, key)) throw new Error(`unknown control key: ${key}`);
  return controls[key];
}

let controlSpecs: Promise<Controls> | null = null;

/** Loads the control list once; later calls share it, and a failed load is retried. */
export function loadControls(): Promise<Controls> {
  controlSpecs ??= invoke<Controls>('controls').catch((error: unknown) => {
    controlSpecs = null;
    throw error;
  });
  return controlSpecs;
}

/** Writes one control by key, in engine units; rejects for an unknown key without calling the shell. */
export async function control(key: ControlKey, value: number): Promise<void> {
  const { id } = resolveControl(await loadControls(), key);
  await invoke<void>('control', { id, value });
}

/** Deck `deck`'s track info and peak layout. */
export const deckInfo = (deck: number): Promise<DeckInfo> => invoke<DeckInfo>('deck_info', { deck });

/** Track `trackId`'s cover: generation, kind, size and bytes; generation 0 while it loads. */
export const artwork = (trackId: number): Promise<ArrayBuffer> => invoke<ArrayBuffer>('artwork', { trackId });

/** Payload of the `artwork-changed` event: a cover result was stored for `trackId`, or
 * `trackId` 0 means every active cover may be stale and should reload. */
export interface ArtworkChanged {
  trackId: number;
  generation: number;
}

/** Calls `cb` whenever a track's cover was loaded or found absent. */
export function onArtworkChanged(cb: (change: ArtworkChanged) => void): Promise<UnlistenFn> {
  return listen<ArtworkChanged>('artwork-changed', (event) => cb(event.payload));
}

/** Deck `deck`'s packed waveform peaks and their generation; no bytes while it has none. */
export async function deckPeaks(deck: number): Promise<Peaks> {
  const peaks = decodePeaks(await invoke<ArrayBuffer>('deck_peaks', { deck }));
  if (!peaks) throw new Error(`deck ${deck}: peaks answer too short`);
  return peaks;
}

/** Payload of the `load-failed` event: a load the shell could not do, and why. */
export interface LoadFailed {
  deck: number;
  file: string;
  reason: string;
}

/** Queues a load of the audio file at `path` into `deck`; the deck changes, or `load-failed` says why not. */
export const loadFile = (deck: number, path: string): Promise<void> => invoke<void>('load_file', { deck, path });

/** Calls `cb` whenever a load the front end asked for did not happen. */
export function onLoadFailed(cb: (failure: LoadFailed) => void): Promise<UnlistenFn> {
  return listen<LoadFailed>('load-failed', (event) => cb(event.payload));
}

/** Calls `cb` whenever a deck's track, waveform or cues change. */
export function onDeckChanged(cb: (change: DeckChanged) => void): Promise<UnlistenFn> {
  return listen<DeckChanged>('deck-changed', (event) => cb(event.payload));
}

/** The top bar's Automix strip, as `om_ui::automix_bar` decides it. */
export interface AutomixBarState {
  enabled: boolean;
  /** A pick is loading, armed or mixing: the state word, progress, Skip and Cancel show. */
  running: boolean;
  state: string;
  /** `Next: <title> · <bpm> BPM · <key>`, or `Next: Nothing queued`. */
  next: string;
  /** 0 to 1 through the running transition. */
  progress: number;
  /** `12 beats left`; empty when no deck leads. */
  remaining: string;
  /** The last error or the reason a plan was dropped; empty when none. */
  error: string;
  /** What the next transition is waiting for or changed; empty when nothing. */
  notice: string;
  /** Readiness gates and skipped tracks, one line each. */
  reasons: string[];
  lengthBeats: number;
  /** `16 beats`, or `Auto`. */
  lengthLabel: string;
  /** The length a press of the chip steps to. */
  nextLengthBeats: number;
  canStart: boolean;
  canSkip: boolean;
  canCancel: boolean;
}

/** The Record button. */
export interface RecordBarState {
  recording: boolean;
  failed: boolean;
  /** `Record`, the elapsed time while recording, or `Stopped` after a failure. */
  label: string;
  /** `12.3 MB` written so far. */
  size: string;
  /** `12 frames dropped`; empty when none were. */
  warning: string;
  /** `Low disk`, or empty. */
  lowDisk: string;
  droppedFrames: number;
  peakLeft: number;
  peakRight: number;
  error: string;
}

/** The On air button. */
export interface BroadcastBarState {
  live: boolean;
  connecting: boolean;
  /** The connection dropped and is being set up again; `connecting` is also true. */
  reconnecting: boolean;
  failed: boolean;
  /** `Go live`, `Connecting`, `Reconnecting`, `Live 01:15` or `Failed`. */
  label: string;
  elapsedMs: number;
  bytesSent: number;
  droppedFrames: number;
  bitrateKbps: number;
  /** Data sent, bitrate and dropped frames, for the tooltip. */
  detail: string;
  /** Why the last start or broadcast failed; empty when nothing did. */
  error: string;
}

/** The latency readout. */
export interface AudioBarState {
  /** `13 ms  0 dropouts`, or `No audio`. */
  label: string;
  /** The full figures, for the tooltip. */
  detail: string;
  /** Dropouts since the device was opened, or no device at all. */
  alert: boolean;
  /** A device is open and playing. */
  running: boolean;
  /** What is wrong with the output (lost, or a stand-in device); empty for nothing. */
  notice: string;
}

/** The master's loudness; levels come printed (an em dash for nothing measured yet). */
export interface LoudnessState {
  /** 0 to 1 along the bars. */
  momentaryFill: number;
  shortTermFill: number;
  momentary: string;
  shortTerm: string;
  integrated: string;
  range: string;
  truePeak: string;
  /** The true peak passed the EBU R128 limit since the last reset. */
  clipping: boolean;
  /** `12 frames dropped`; empty when none were. */
  warning: string;
}

export interface HeaderState {
  automix: AutomixBarState;
  record: RecordBarState;
  broadcast: BroadcastBarState;
  audio: AudioBarState;
  loudness: LoudnessState;
  /** Armed or connecting: the header shows the ARMED badge. */
  laserArmed: boolean;
}

export type AutomixAction = 'start' | 'skip' | 'cancel';

/** The header parts as the app has them now; rejects when the run has no automix or recorder. */
export const headerState = (): Promise<HeaderState> => invoke<HeaderState>('header_state');

/** The Off | On switch. */
export const automixEnable = (on: boolean): Promise<void> => invoke<void>('automix_enable', { on });

/** The length chip: a transition length in beats (0 is Auto). */
export const automixLength = (beats: number): Promise<void> => invoke<void>('automix_length', { beats });

/** Start, Skip or Cancel. */
export const automixPress = (action: AutomixAction): Promise<void> => invoke<void>('automix_press', { action });

/** Starts or stops the mix recording. */
export const recordToggle = (): Promise<void> => invoke<void>('record_toggle');

/** Stops the laser. Arming is only on the Laser page. */
export const laserDisarm = (): Promise<void> => invoke<void>('laser_disarm');

/** Goes on or off air. */
export const broadcastToggle = (): Promise<void> => invoke<void>('broadcast_toggle');

/** Starts the integrated loudness, the range and the true peak again. */
export const loudnessReset = (): Promise<void> => invoke<void>('loudness_reset');

/** One sampler pad as the strip draws it. */
export interface Pad {
  pad: number;
  /** The key that presses it (`1` to `8`). */
  key: string;
  name: string;
  loaded: boolean;
  missing: boolean;
  loading: boolean;
  playing: boolean;
  gain: number;
  /** Semitones. */
  pitch: number;
  mode: 'one-shot' | 'gate' | 'loop';
  selected: boolean;
}

/** The sampler: its pads, the selected pad's caption and the ranges its controls take. */
export interface SamplerState {
  /** False when the app has no sample bank. */
  available: boolean;
  pads: Pad[];
  selected: number;
  caption: string;
  modeHint: string;
  /** The last problem a sampler action had, until the next action. */
  status: string | null;
  maxGain: number;
  maxPitch: number;
  /** The velocity a click or key press hits a pad with. */
  pressVelocity: number;
}

/** One stem of a deck. */
export interface Stem {
  name: string;
  muted: boolean;
  soloed: boolean;
  volume: number;
  /** -1 low-pass to +1 high-pass, 0 off. */
  filter: number;
  /** How loud the stem sounds now, 0..1. */
  level: number;
  /** What waits for the deck's live stems to be ready; the values above already show it. */
  queued: QueuedStem;
}

/** A stem change made while live stems separate, applied once they are ready. */
export interface QueuedStem {
  /** The mute it will get; null when none waits. */
  mute: boolean | null;
  /** True when a solo press waits and this stem will play alone. */
  solo: boolean;
  volume: boolean;
  filter: boolean;
}

/** Why live stems cannot run, as the shell names it. */
export type LiveReason =
  | 'noOnnxBuild'
  | 'modelNotInstalled'
  | 'licenceNotAccepted'
  | 'belowMinimumMemory'
  | 'tooSlow'
  | 'failed';

/**
 * A deck's live stems: `off` (turned off), `starting` (measuring this computer), `idle` (ready,
 * this deck not separating), `separating` (playing the full mix until stems are ready), `ready`
 * (playing from live stems) or `unavailable`.
 */
export interface LiveDeck {
  state: 'off' | 'starting' | 'idle' | 'separating' | 'ready' | 'unavailable';
  reason: LiveReason | null;
  /** While separating: about how long until stems, in ms; null when there is no estimate. */
  readyInMs: number | null;
  /** While separating: the whole expected wait, in ms. */
  gapMs: number | null;
}

/** A deck's stems: whether it plays from them and what the track's separation is doing. */
export interface StemsState {
  deck: number;
  /** The deck plays from stems: prepared files, or live stems (also while they separate). */
  live: boolean;
  liveStems: LiveDeck;
  /** The loaded track has a complete cached set to load. */
  cached: boolean;
  /** The track can be separated (a stem host and a library track). */
  canPrepare: boolean;
  /** `None`, `Preparing 42%`, `Ready` or `Failed`. */
  label: string;
  preparing: number | null;
  /** Why the last stems action did not happen. */
  note: string | null;
  /** Why the track's stems did not load with it. */
  loaderNote: string | null;
  stems: Stem[];
  maxVolume: number;
  filterDetent: number;
}

/** One FX rack: the master's (`channel` null) or a channel's, with its units in chain order. */
export interface FxRack {
  channel: number | null;
  units: FxUnit[];
}

/** One FX unit; `enableKey` and each knob's `key` name entries of `Controls`. */
export interface FxUnit {
  /** The effect's name as printed. */
  name: string;
  enabled: boolean;
  enableKey: ControlKey;
  /** The tempo it runs at, as printed. */
  tempo: string;
  /** The wet/dry mix first, then the effect's own parameters. */
  knobs: { key: ControlKey; value: number }[];
}

const failed =
  (name: string) =>
  (error: unknown): void =>
    console.error(`openmixer: ${name}`, error);

/** Runs a shell command whose failure is only logged; the shell's state event carries the reason. */
function fire(name: string, args?: Record<string, unknown>): void {
  invoke<void>(name, args).catch(failed(name));
}

export const samplerState = (): Promise<SamplerState> => invoke<SamplerState>('sampler_state');
export const samplerPress = (pad: number, velocity: number): void => fire('sampler_press', { pad, velocity });
export const samplerRelease = (): void => fire('sampler_release');
export const samplerSelect = (pad: number): void => fire('sampler_select', { pad });
export const samplerCycleMode = (): void => fire('sampler_cycle_mode');
export const samplerSetGain = (gain: number): void => fire('sampler_set_gain', { gain });
export const samplerSetPitch = (semitones: number): void => fire('sampler_set_pitch', { semitones });
export const samplerLoad = (pad: number, path: string): void => fire('sampler_load', { pad, path });
export const samplerClear = (pad: number): void => fire('sampler_clear', { pad });
export const samplerStopAll = (): void => fire('sampler_stop_all');

export const stemsState = (deck: number): Promise<StemsState | null> => invoke<StemsState | null>('stems_state', { deck });
export const stemVolume = (deck: number, stem: number, gain: number): void => fire('stem_volume', { deck, stem, gain });
export const stemFilter = (deck: number, stem: number, position: number): void =>
  fire('stem_filter', { deck, stem, position });
export const stemMute = (deck: number, stem: number): void => fire('stem_mute', { deck, stem });
export const stemSolo = (deck: number, stem: number): void => fire('stem_solo', { deck, stem });
export const stemAllOn = (deck: number): void => fire('stem_all_on', { deck });
export const stemToggle = (deck: number): void => fire('stem_toggle', { deck });
export const stemPrepare = (deck: number): void => fire('stem_prepare', { deck });

/** Every FX rack as the engine has it now. */
export const fxState = (): Promise<FxRack[]> => invoke<FxRack[]>('fx_state');

/** An FX rack changed, from this window, a controller or automix. */
export function onFxState(cb: (rack: FxRack) => void): Promise<UnlistenFn> {
  return listen<FxRack>('fx-state', (event) => cb(event.payload));
}

/** The sampler changed. */
export function onSamplerState(cb: (state: SamplerState) => void): Promise<UnlistenFn> {
  return listen<SamplerState>('sampler-state', (event) => cb(event.payload));
}

/** A deck's stems changed. */
export function onStemsState(cb: (state: StemsState) => void): Promise<UnlistenFn> {
  return listen<StemsState>('stems-state', (event) => cb(event.payload));
}
/** One output to choose: `id` picks it, `label` names it. */
export interface AudioDeviceEntry {
  id: string;
  label: string;
}

/** The audio settings page: what the device offers and the current pick (`SettingsHost`). */
export interface AudioPage {
  deviceTypes: string[];
  deviceType: string;
  devices: AudioDeviceEntry[];
  /** The `id` of the open device; empty when none is open. */
  device: string;
  sampleRates: number[];
  sampleRate: number;
  bufferSizes: number[];
  bufferSize: number;
  /** Output pair labels of the open device ("Outputs 1-2"). */
  pairs: string[];
  masterPair: number;
  /** The headphone cue pair; null for none. */
  cuePair: number | null;
  /** The latency and load readout, or why no device runs. */
  stats: string;
  /** The silent mock runs: no change reaches a sound card. */
  mock: boolean;
}

/** One edit of the audio page, as the shell reads it. */
export type AudioChange =
  | { field: 'deviceType'; value: string }
  | { field: 'device'; value: string }
  | { field: 'sampleRate'; value: number }
  | { field: 'bufferSize'; value: number }
  | { field: 'masterPair'; value: number }
  | { field: 'cuePair'; value: number | null };

/** The audio settings page as it stands. */
export const audioSettings = (): Promise<AudioPage> => invoke<AudioPage>('audio_settings');

/** Applies one edit (saved and pushed into the engine); the page afterwards, or the reason it was refused. */
export const audioChange = (change: AudioChange): Promise<AudioPage> => invoke<AudioPage>('audio_change', { change });

/** One theme the picker offers. */
export interface ThemeChoice {
  id: string;
  name: string;
}

/** The appearance page: the themes and the density choice. */
export interface AppearancePage {
  themes: ThemeChoice[];
  theme: string;
  density: 'automatic' | 'roomy' | 'compact';
}

/** One edit of the appearance page, as the shell reads it. */
export type AppearanceChange = { field: 'theme'; value: string } | { field: 'density'; value: AppearancePage['density'] };

/** What an appearance edit leaves the window to apply. */
export interface AppearanceResult {
  page: AppearancePage;
  css: string;
  stripInks: StripInk[];
}

/** The appearance settings page as it stands. */
export const appearanceSettings = (): Promise<AppearancePage> => invoke<AppearancePage>('appearance_settings');

/** Applies one edit; the page and the theme CSS to show, or the reason it was refused. */
export const appearanceChange = (change: AppearanceChange): Promise<AppearanceResult> =>
  invoke<AppearanceResult>('appearance_change', { change });

/** Where the automix queue picks from. */
export interface QueueSource {
  kind: 'library' | 'playlist' | 'search';
  /** The playlist id, for `playlist`. */
  playlist?: number;
}

/** The Automix settings page: the stored settings and the words for their choices. */
export interface AutomixPage {
  /** Automix runs now; not stored, every launch starts with it off. */
  enabled: boolean;
  style: number;
  styles: string[];
  lengthBeats: number;
  lengths: { beats: number; label: string }[];
  queue: QueueSource;
  smart: boolean;
  minBpmGapPercent: number;
  maxBpmGapPercent: number;
  autostartAtEnd: boolean;
}

/** One edit of the Automix page. */
export type AutomixChange =
  | { field: 'enabled'; value: boolean }
  | { field: 'style'; value: number }
  | { field: 'lengthBeats'; value: number }
  | { field: 'queue'; value: QueueSource }
  | { field: 'smart'; value: boolean }
  | { field: 'minBpmGapPercent'; value: number }
  | { field: 'autostartAtEnd'; value: boolean };

/** A playlist the automix queue can play, labelled `Folder / Name`. */
export interface PlaylistChoice {
  id: number;
  label: string;
}

export const automixSettings = (): Promise<AutomixPage> => invoke<AutomixPage>('automix_settings');

/** Applies one edit (stored, pushed to the controller, saved); the page as it stands, or why it was refused. */
export const automixChange = (change: AutomixChange): Promise<AutomixPage> =>
  invoke<AutomixPage>('automix_change', { change });

/** One upcoming track; `detail` is artist, tempo and key as far as known. */
export interface AutomixCandidate {
  trackId: number;
  title: string;
  detail: string;
  chosen: boolean;
}

/** The queue as the Automix page shows it; every line is worded by Rust. */
export interface AutomixQueue {
  source: string;
  order: string;
  upcoming: AutomixCandidate[];
  skips: string[];
  notes: string[];
}

export const automixQueue = (): Promise<AutomixQueue> => invoke<AutomixQueue>('automix_queue');

/** The track to play next; `null` leaves the choice to the queue. */
export const automixChooseNext = (trackId: number | null): Promise<void> => invoke<void>('automix_choose_next', { trackId });

/** The library's playlists, for the queue source; rejects when no library is open. */
export const automixPlaylists = (): Promise<PlaylistChoice[]> => invoke<PlaylistChoice[]>('automix_playlists');

/** The Recording settings page. */
export interface RecordPage {
  /** The stored folder; empty means the default. */
  folder: string;
  /** Where an empty folder records to. */
  defaultFolder: string;
  format: string;
  formats: { id: string; label: string }[];
  stopOnLowDisk: boolean;
}

/** One edit of the Recording page. */
export type RecordChange =
  | { field: 'folder'; value: string }
  | { field: 'format'; value: string }
  | { field: 'stopOnLowDisk'; value: boolean };

export const recordSettings = (): Promise<RecordPage> => invoke<RecordPage>('record_settings');

/** Applies one edit (stored, pushed to the recorder, saved); the page as it stands, or why it was refused. */
export const recordChange = (change: RecordChange): Promise<RecordPage> => invoke<RecordPage>('record_change', { change });

/** The Broadcast settings page. The stored password is never sent to the front end. */
export interface BroadcastPage {
  server: string;
  mount: string;
  username: string;
  hasPassword: boolean;
  name: string;
  description: string;
  genre: string;
  certificateFile: string;
  bitrateKbps: number;
  bitrates: number[];
  /** Why a broadcast cannot start; empty when it can try. */
  problem: string;
}

/** One edit of the Broadcast page; an empty password clears the stored one. */
export type BroadcastChange =
  | { field: 'server' | 'mount' | 'username' | 'password' | 'name' | 'description' | 'genre' | 'certificateFile'; value: string }
  | { field: 'bitrateKbps'; value: number };

export const broadcastSettings = (): Promise<BroadcastPage> => invoke<BroadcastPage>('broadcast_settings');

/** Applies one edit (stored, pushed to the broadcaster, saved); the page, or why it was refused. */
export const broadcastChange = (change: BroadcastChange): Promise<BroadcastPage> => invoke<BroadcastPage>('broadcast_change', { change });

/** What the connector is doing; polled while its page is open. */
export interface ConnectorStatus {
  enabled: boolean;
  running: boolean;
  busy: boolean;
  addr: string;
  exposed: boolean;
  clients: number;
  audioClients: number;
  videoClients: number;
  audioDrops: number;
  videoDrops: number;
  clientDrops: number[];
  ringDrops: number;
  uptimeMs: number;
  lastError: string;
}

/** The Connector settings page. The token is sent so it can be copied into a bot. */
export interface ConnectorPage {
  enabled: boolean;
  host: string;
  port: number;
  maxClients: number;
  maxClientsLimit: number;
  token: string;
  status: ConnectorStatus;
}

export type ConnectorChange =
  | { field: 'enable'; value: boolean }
  | { field: 'host'; value: string }
  | { field: 'port' | 'maxClients'; value: number }
  | { field: 'rotateToken' };

export const connectorSettings = (): Promise<ConnectorPage> => invoke<ConnectorPage>('connector_settings');

export const connectorChange = (change: ConnectorChange): Promise<ConnectorPage> => invoke<ConnectorPage>('connector_change', { change });

export const connectorStatus = (): Promise<ConnectorStatus> => invoke<ConnectorStatus>('connector_status');

/** What the Discord bot is doing; polled while its page is open. */
export interface DiscordStatus {
  enabled: boolean;
  running: boolean;
  /** A start, stop or keychain call is in progress. */
  busy: boolean;
  phase: 'off' | 'starting' | 'connecting' | 'joining' | 'streaming' | 'paused' | 'waiting' | 'reconnecting' | 'error' | 'stopped';
  message: string;
  lastError: string;
}

/** The Discord bot settings page. The token itself is never sent back. */
export interface DiscordPage {
  enabled: boolean;
  consent: boolean;
  voiceChannelId: string;
  announceChannelId: string;
  tokenPresent: boolean;
  /** Adds the bot to a server; `null` until a token is saved. */
  inviteUrl: string | null;
  status: DiscordStatus;
}

export type DiscordChange =
  | { field: 'enable' | 'consent'; value: boolean }
  | { field: 'voiceChannel' | 'announceChannel' | 'saveToken'; value: string }
  | { field: 'clearToken' };

export const discordSettings = (): Promise<DiscordPage> => invoke<DiscordPage>('discord_settings');

/** Applies one edit (a running bot follows it); the page, or why it was refused. */
export const discordChange = (change: DiscordChange): Promise<DiscordPage> => invoke<DiscordPage>('discord_change', { change });

export const discordStatus = (): Promise<DiscordStatus> => invoke<DiscordStatus>('discord_status');

/** The DVS settings page. `enabled` and `mode` are the ones in force. */
export interface DvsPage {
  enabled: boolean;
  mode: string;
  /** Deck index, 0 to 3. */
  deck: number;
  decks: number;
  /** Empty is the system default input. */
  inputDevice: string;
  /** Which pair of its inputs: 0 is 1 and 2. */
  inputPair: number;
  /** Pairs the setting offers. */
  inputPairs: number;
  vinylLengthSeconds: number;
  vinylMinSeconds: number;
  vinylMaxSeconds: number;
  /** Sample rates the timecode export offers. */
  exportSampleRates: number[];
  /** Added to the latency DVS measures, in milliseconds, within the bounds. */
  latencyOffsetMs: number;
  latencyMinMs: number;
  latencyMaxMs: number;
}

/** One edit of the DVS page. */
export type DvsChange =
  | { field: 'enabled'; value: boolean }
  | { field: 'mode' | 'inputDevice'; value: string }
  | { field: 'deck' | 'inputPair' | 'vinylLengthSeconds' | 'latencyOffsetMs'; value: number };

export type DvsState = 'noSignal' | 'stopped' | 'unreadable' | 'acquiring' | 'locked';

/** What DVS is doing now. */
export interface DvsStatus {
  enabled: boolean;
  mode: string;
  /** The mode as the `dvs.mode` control's value. */
  modeValue: number;
  deck: number;
  state: DvsState;
  locked: boolean;
  speed: number;
  positionSeconds: number;
  remainingSeconds: number;
  /** The open input device; empty while none is open. */
  inputDevice: string;
  /** Why there is no input; empty when fine. */
  error: string;
  issues: { code: string; hint: string }[];
}

export const dvsSettings = (): Promise<DvsPage> => invoke<DvsPage>('dvs_settings');

/** Applies one edit (stored, applied to the running DVS, saved); the page, or why it was refused. */
export const dvsChange = (change: DvsChange): Promise<DvsPage> => invoke<DvsPage>('dvs_change', { change });

export const dvsStatus = (): Promise<DvsStatus> => invoke<DvsStatus>('dvs_status');

/** Writes `seconds` of timecode to a WAV at `path`; refused with a reason. */
export const dvsExport = (path: string, seconds: number, sampleRate: number): Promise<void> =>
  invoke<void>('dvs_export', { path, seconds, sampleRate });

export const dvsDevices = (): Promise<string[]> => invoke<string[]>('dvs_devices');

/** The Video settings page. `enabled` is the one in force; the bounds come from Rust. */
export interface VideoPage {
  enabled: boolean;
  /** Decks A to D. */
  decks: VideoDeckPage[];
  loopClips: boolean;
  width: number;
  height: number;
  fps: number;
  /** The output window's display id; empty is automatic. */
  outputDisplay: string;
  outputFullscreen: boolean;
  maxOffsetSeconds: number;
  minWidth: number;
  maxWidth: number;
  minHeight: number;
  maxHeight: number;
  minFps: number;
  maxFps: number;
}

/** One video deck's clip; an empty path is no clip. */
export interface VideoDeckPage {
  path: string;
  offsetSeconds: number;
}

/** One edit of the Video page; `deck` counts from 0 (deck A) and `reload` reopens the clips. */
export type VideoChange =
  | { field: 'enabled' | 'loopClips' | 'outputFullscreen'; value: boolean }
  | { field: 'outputDisplay'; value: string }
  | { field: 'deckPath'; value: { deck: number; path: string } }
  | { field: 'deckOffsetSeconds'; value: { deck: number; seconds: number } }
  | { field: 'width' | 'height' | 'fps'; value: number }
  | { field: 'reload' };

export type VideoDeckState = 'empty' | 'idle' | 'loading' | 'waiting' | 'showing' | 'ended' | 'failed';

export interface VideoDeckStatus {
  path: string;
  ready: boolean;
  state: VideoDeckState;
  /** Why the clip failed; empty when fine. */
  error: string;
}

/** What video is doing now. */
export interface VideoStatus {
  enabled: boolean;
  running: boolean;
  framesRendered: number;
  width: number;
  height: number;
  fps: number;
  /** Decks A to D. */
  decks: VideoDeckStatus[];
  /** Extra help, such as that ffmpeg is missing; empty when there is none. */
  hint: string;
}

/** The latest mixed frame: a base64 PNG without its `data:` prefix. */
export interface VideoFrame {
  width: number;
  height: number;
  /** The picture's number: it changes when the picture does. */
  frame: number;
  pngBase64: string;
}

export const videoSettings = (): Promise<VideoPage> => invoke<VideoPage>('video_settings');

/** Applies one edit (stored, applied to the running video, saved); the page, or why it was refused. */
export const videoChange = (change: VideoChange): Promise<VideoPage> => invoke<VideoPage>('video_change', { change });

export const videoStatus = (): Promise<VideoStatus> => invoke<VideoStatus>('video_status');

export const videoFrame = (): Promise<VideoFrame | null> => invoke<VideoFrame | null>('video_frame');

/** One display the output window can go to. */
export interface VideoDisplay {
  id: string;
  label: string;
}

/** Where the output window stands. */
export interface VideoOutputStatus {
  open: boolean;
  displays: VideoDisplay[];
  /** The label of the display the window was put on; empty while closed. */
  display: string;
  fullscreen: boolean;
  /** The chosen display is not connected, so the window waits on the primary one. */
  waiting: boolean;
  /** The desktop places windows itself (Wayland): only fullscreen can name a display. */
  fixedPosition: boolean;
}

export const videoOutputState = (): Promise<VideoOutputStatus> => invoke<VideoOutputStatus>('video_output_state');

/** Opens the output window on the chosen display, or moves the open one there. */
export const videoOutputOpen = (): Promise<void> => invoke<void>('video_output_open');

export const videoOutputClose = (): Promise<void> => invoke<void>('video_output_close');

/** The newest frame packet: empty when `after` is still the newest; see `decodeVideoPacket`. */
export const videoOutputFrame = (after: number, planar: boolean): Promise<ArrayBuffer> => invoke<ArrayBuffer>('video_output_frame', { after, planar });

/** The Sync settings page; every label comes from Rust. */
export interface SyncPage {
  mode: string;
  modes: { id: string; label: string; note: string }[];
  /** The events sync can stay on across, and whether it does. */
  keep: { id: string; label: string; on: boolean }[];
}

/** One edit of the Sync page. */
export type SyncChange = { field: 'mode'; value: string } | { field: 'keep'; value: { id: string; on: boolean } };

export const syncSettings = (): Promise<SyncPage> => invoke<SyncPage>('sync_settings');

/** Applies one edit (stored, pushed to the engine, saved); the page as it stands, or why it was refused. */
export const syncChange = (change: SyncChange): Promise<SyncPage> => invoke<SyncPage>('sync_change', { change });

/** The stems preferences. */
export interface StemsPrefs {
  maxCacheGb: number;
  maxCacheLimit: number;
  autoPrepare: boolean;
  autoLoad: boolean;
  /** Split stems while playing. */
  live: boolean;
  /** The processor id, one of `host.live.devices`. */
  device: string;
  /** The quality id, one of `host.live.tiers`. */
  liveTier: string;
}

/** One edit of the stems preferences. */
export type StemsPrefsChange =
  | { field: 'maxCacheGb'; value: number }
  | { field: 'autoPrepare'; value: boolean }
  | { field: 'autoLoad'; value: boolean }
  | { field: 'live'; value: boolean }
  | { field: 'device'; value: string }
  | { field: 'liveTier'; value: string };

/** One processor or quality choice; `note` says why it cannot be picked. */
export interface LiveChoice {
  id: string;
  label: string;
  available: boolean;
  note: string | null;
}

/** Live stems running, for the settings line. */
export interface LiveReady {
  /** `full quality`. */
  quality: string;
  /** `CPU`. */
  processor: string;
  segmentMs: number;
  gapMs: number;
  /** Things the host has to say, in its words. */
  notes: string[];
}

/** Live stems for the settings page. */
export interface LiveFacts {
  state: 'off' | 'starting' | 'ready' | 'unavailable';
  reason: LiveReason | null;
  /** The host's own words for the reason. */
  detail: string | null;
  ready: LiveReady | null;
  /** The whole app's memory (`3.8 GB`); null when the host cannot tell. */
  memory: string | null;
  devices: LiveChoice[];
  tiers: LiveChoice[];
}

/** What the stem host reports: the model, its licence and the cache. */
export interface StemsHostFacts {
  available: boolean;
  state: 'unavailable' | 'notInstalled' | 'licenceNotAccepted' | 'downloading' | 'preparing' | 'installed' | 'failed';
  /** The state in words. */
  line: string;
  /** Download progress, 0..1. */
  progress: number | null;
  ready: boolean;
  licence: { name: string; text: string } | null;
  cacheBytes: number;
  /** Separations queued or running. */
  inFlight: number;
  live: LiveFacts;
}

/** The stems settings page. */
export interface StemsPage {
  prefs: StemsPrefs;
  host: StemsHostFacts;
  /** `1.5 GB of 20.0 GB used`. */
  usage: string;
}

export const stemsSettings = (): Promise<StemsPage> => invoke<StemsPage>('stems_settings');
export const stemsSettingsChange = (change: StemsPrefsChange): Promise<StemsPage> =>
  invoke<StemsPage>('stems_settings_change', { change });
/** The user accepted the licence: the model download starts. */
export const stemsAcceptDownload = (): Promise<void> => invoke<void>('stems_accept_download');
export const stemsCancelDownload = (): Promise<void> => invoke<void>('stems_cancel_download');
/** Measures how fast live stems run here again, past the stored result; the page afterwards. */
export const stemsLiveRetest = (): Promise<StemsPage> => invoke<StemsPage>('stems_live_retest');
/** Removes every stem set; how many went. */
export const stemsClearCache = (): Promise<number> => invoke<number>('stems_clear_cache');

/** How WLED is driven: its own audio effects, or pixels OpenMixer draws. */
export type LightingMode = 'auto' | 'wledEffects' | 'pixels';

export type LightingPattern = 'spectrum' | 'vuMeter' | 'pulse';

export interface LightingLimits {
  maxLeds: number;
  minFps: number;
  maxFps: number;
  minGamma: number;
  maxGamma: number;
  minSensitivity: number;
  maxSensitivity: number;
  minFlashes: number;
  maxFlashes: number;
  bandCount: number;
}

/** How far the last audio sync setup got. */
export type LightingSetup = 'idle' | 'running' | 'succeeded' | 'failed';

/** A device that answered the search; `host` is what the address setting takes. */
export interface LightingFound {
  name: string;
  host: string;
}

/** The last search for devices. */
export interface LightingDiscovery {
  state: 'idle' | 'searching' | 'done' | 'failed';
  devices: LightingFound[];
  error: string | null;
}

/** What lighting is doing; polled while its page is open. */
export interface LightingStatus {
  phase: 'stopped' | 'starting' | 'streaming' | 'failed';
  effectiveMode: 'off' | 'wledEffects' | 'pixels';
  deviceName: string;
  firmware: string;
  /** 0 while unknown. */
  deviceLeds: number;
  reachable: boolean;
  audioSyncReady: boolean;
  /** WLED is showing a realtime source. */
  live: boolean;
  liveMode: string;
  liveSource: string;
  framesSent: number;
  lastError: string | null;
  setup: LightingSetup;
  /** 16 levels, 0 to 255. */
  bandLevels: number[];
  level: number;
  discovery: LightingDiscovery;
}

/** The Lighting settings page. */
export interface LightingPage {
  enabled: boolean;
  host: string;
  ddpPort: number;
  syncPort: number;
  mode: LightingMode;
  pattern: LightingPattern;
  /** 0 takes the count from the device. */
  ledCount: number;
  brightness: number;
  fps: number;
  gamma: number;
  /** Percent. */
  sensitivity: number;
  autoGain: boolean;
  /** Flashes OpenMixer may start in any one second. */
  maxFlashes: number;
  syncMulticast: boolean;
  mirror: boolean;
  reverse: boolean;
  manualSpectrum: boolean;
  bandLevels: number[];
  /** 16 `#rrggbb` colours. */
  bandColors: string[];
  bandLabels: string[];
  limits: LightingLimits;
  status: LightingStatus;
}

export type LightingChange =
  | { field: 'enable'; value: boolean }
  | { field: 'host'; value: string }
  | { field: 'ddpPort' | 'syncPort' | 'ledCount' | 'brightness' | 'fps' | 'gamma' | 'sensitivity' | 'maxFlashes'; value: number }
  | { field: 'mode'; value: LightingMode }
  | { field: 'pattern'; value: LightingPattern }
  | { field: 'autoGain' | 'syncMulticast' | 'mirror' | 'reverse' | 'manualSpectrum'; value: boolean }
  | { field: 'bandLevel'; index: number; value: number }
  | { field: 'bandColor'; index: number; value: string };

export const lightingSettings = (): Promise<LightingPage> => invoke<LightingPage>('lighting_settings');

/** Applies one edit (running lighting follows it); the page, or why it was refused. */
export const lightingChange = (change: LightingChange): Promise<LightingPage> => invoke<LightingPage>('lighting_change', { change });

export const lightingStatus = (): Promise<LightingStatus> => invoke<LightingStatus>('lighting_status');

/** Searches the local network for WLED devices (explicit user action only); the status reports them. */
export const lightingDiscover = (): Promise<LightingStatus> => invoke<LightingStatus>('lighting_discover');

/** Starts writing WLED's AudioReactive config (explicit user action only); `status.setup` tells how it ended. */
export const lightingSetupAudioSync = (): Promise<LightingStatus> => invoke<LightingStatus>('lighting_setup_audio_sync');

export type TimecodeRate = '24' | '25' | '29.97df' | '30';

export interface TimecodeStatus {
  lead: number | null;
  time: string;
  running: boolean;
  mtcError: string | null;
  ltcProblem: string | null;
}

/** The Timecode settings page; mirrors `TimecodePage` in Rust. */
export interface TimecodePage {
  mtcEnabled: boolean;
  midiPort: string;
  ports: { id: string; name: string }[];
  ltcEnabled: boolean;
  ltcChannel: number;
  maxLtcChannel: number;
  ltcLevel: number;
  rate: TimecodeRate;
  rates: TimecodeRate[];
  lead: number;
  decks: { deck: number; title: string; offsetSeconds: number }[];
  maxOffsetSeconds: number;
  status: TimecodeStatus;
}

export type TimecodeChange =
  | { field: 'mtcEnable' | 'ltcEnable'; value: boolean }
  | { field: 'midiPort'; value: string }
  | { field: 'ltcChannel' | 'ltcLevel' | 'lead'; value: number }
  | { field: 'rate'; value: TimecodeRate }
  | { field: 'offset'; deck: number; value: number };

export const timecodeSettings = (): Promise<TimecodePage> => invoke<TimecodePage>('timecode_settings');

export const timecodeChange = (change: TimecodeChange): Promise<TimecodePage> => invoke<TimecodePage>('timecode_change', { change });

export const timecodeStatus = (): Promise<TimecodeStatus> => invoke<TimecodeStatus>('timecode_status');

export type LaserProtocol = 'idn' | 'etherDream';
export type LaserPattern = 'wave' | 'circle' | 'fan';

export interface LaserStatus {
  phase: 'disarmed' | 'connecting' | 'armed' | 'fault';
  error: string | null;
}

/** The Laser settings page; mirrors `LaserPage` in Rust. */
export interface LaserPage {
  protocol: LaserProtocol;
  host: string;
  pattern: LaserPattern;
  patterns: LaserPattern[];
  color: string;
  brightness: number;
  size: number;
  /** Below this Size some figures are too small to be drawn. */
  minVisibleSize: number;
  minHeight: number;
  status: LaserStatus;
}

export type LaserChange =
  | { field: 'protocol'; value: LaserProtocol }
  | { field: 'host' | 'color'; value: string }
  | { field: 'pattern'; value: LaserPattern }
  | { field: 'brightness' | 'size' | 'minHeight'; value: number }
  | { field: 'arm'; confirmed: boolean }
  | { field: 'disarm' };

export const laserSettings = (): Promise<LaserPage> => invoke<LaserPage>('laser_settings');

export const laserChange = (change: LaserChange): Promise<LaserPage> => invoke<LaserPage>('laser_change', { change });

export const laserStatus = (): Promise<LaserStatus> => invoke<LaserStatus>('laser_status');

/** What a network output (DMX or OSC) is doing; polled while its page is open. */
export interface OutputStatus {
  running: boolean;
  packets: number;
  error: string | null;
}

export type DmxProtocol = 'artNet' | 'sacn';
export type FixtureProfile = 'dimmer' | 'rgb' | 'rgbw' | 'dimmerRgb';
export type FixtureFollow = 'level' | 'bass' | 'mid' | 'high' | 'beat' | 'spectrum';

/** `count` identical fixtures, back to back from `address`. */
export interface Fixture {
  universe: number;
  address: number;
  count: number;
  profile: FixtureProfile;
  follow: FixtureFollow;
}

export interface DmxLimits {
  maxFixtures: number;
  maxUniverse: number;
  maxCount: number;
  minFps: number;
  maxFps: number;
  maxPriority: number;
  minSensitivity: number;
  maxSensitivity: number;
  minFlashes: number;
  maxFlashes: number;
}

/** The DMX settings page. */
export interface DmxPage {
  enabled: boolean;
  protocol: DmxProtocol;
  host: string;
  multicast: boolean;
  priority: number;
  fps: number;
  brightness: number;
  /** Percent. */
  sensitivity: number;
  autoGain: boolean;
  /** Flashes the fixtures may start in any one second. */
  maxFlashes: number;
  /** `#rrggbb`, decks A to D. */
  deckColors: string[];
  fixtures: Fixture[];
  limits: DmxLimits;
  status: OutputStatus;
}

export type DmxChange =
  | { field: 'enable' | 'multicast' | 'autoGain'; value: boolean }
  | { field: 'protocol'; value: DmxProtocol }
  | { field: 'host'; value: string }
  | { field: 'priority' | 'fps' | 'brightness' | 'sensitivity' | 'maxFlashes'; value: number }
  | { field: 'deckColor'; index: number; value: string }
  | { field: 'fixtures'; value: Fixture[] };

export const dmxSettings = (): Promise<DmxPage> => invoke<DmxPage>('dmx_settings');
/** Applies one edit (a running output follows it); the page, or why it was refused. */
export const dmxChange = (change: DmxChange): Promise<DmxPage> => invoke<DmxPage>('dmx_change', { change });
export const dmxStatus = (): Promise<OutputStatus> => invoke<OutputStatus>('dmx_status');

export interface OscLimits {
  minRate: number;
  maxRate: number;
}

/** The OSC settings page. */
export interface OscPage {
  enabled: boolean;
  host: string;
  port: number;
  rate: number;
  limits: OscLimits;
  status: OutputStatus;
}

export type OscChange =
  | { field: 'enable'; value: boolean }
  | { field: 'host'; value: string }
  | { field: 'port' | 'rate'; value: number };

export const oscSettings = (): Promise<OscPage> => invoke<OscPage>('osc_settings');
export const oscChange = (change: OscChange): Promise<OscPage> => invoke<OscPage>('osc_change', { change });
export const oscStatus = (): Promise<OutputStatus> => invoke<OutputStatus>('osc_status');

/** What the Ableton Link output is doing; mirrors `LinkStatusDto`. */
export interface LinkStatus {
  running: boolean;
  /** Other apps in the session. */
  peers: number;
  bpm: number;
  /** 1-based deck leading the session. */
  deck: number | null;
  error: string | null;
}

export interface LinkPage {
  enabled: boolean;
  /** Milliseconds the beat is moved later (negative = earlier). */
  offsetMs: number;
  maxOffsetMs: number;
  status: LinkStatus;
}

export type LinkChange = { field: 'enable'; value: boolean } | { field: 'offset'; value: number };

export const linkSettings = (): Promise<LinkPage> => invoke<LinkPage>('link_settings');
export const linkChange = (change: LinkChange): Promise<LinkPage> => invoke<LinkPage>('link_change', { change });
export const linkStatus = (): Promise<LinkStatus> => invoke<LinkStatus>('link_status');

export function acceptCueSuggestion(deck: number, trackId: number, frame: number): Promise<void> {
  return invoke('cue_suggestion_accept', { deck, trackId, frame });
}

export function dismissCueSuggestion(deck: number, trackId: number, frame: number): Promise<void> {
  return invoke('cue_suggestion_dismiss', { deck, trackId, frame });
}
