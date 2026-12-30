<script lang="ts">
  import { watchContext } from './context';
  import { onMount, untrack } from 'svelte';
  import { deckName, Paced } from '../a11y';
  import { interpolate } from '../clock';
  import { themeEpoch } from '../themeEpoch.svelte';
  import DeckTag from '../deck/DeckTag.svelte';
  import {
    control,
    deckInfo,
    deckPeaks,
    onDeckChanged,
    stripInk,
    waveformStyle,
    type DeckInfo,
    type PeakLevel,
    type SectionHint,
    type StripInk,
    type VocalRegionHint,
    type ZoomPlan,
  } from '../ipc';
  import { hotcueTint } from '../deck/pads';
  import { readableInk } from '../contrast';
  import { PeakSync } from '../peaks';
  import type { DeckFrame, Snapshot } from '../packet';
  import { WaveGl, laneInk, type LaneInk, type LanePaint, type PeakTexture } from './gl';
  import { ticker } from '../ticker';
  import { laneKey } from './lanekeys';
  import {
    coveredFraction,
    effectiveProgress,
    keepsPeaksWhileFetching,
    showsPendingRemainder,
    uploadedCoverage,
  } from './progress';
  import { Scrub } from './scrub';
  import { SectionLayer } from './sectionLayer';
  import { LaneSliders } from './sliders.svelte';
  import type { SectionLayout } from './sections';
  import { VocalLayer, type VocalLayout } from './vocalRegions';
  import {
    BEATS_PER_BAR,
    EMERGENCY_ZOOM_PLAN,
    MIN_BEAT_SPACING_PX,
    barStep,
    chooseZoomPlan,
    clampZoomStep,
    firstLabelledBar,
    frameToX,
    laneRect,
    markerInLane,
    nearestZoomStep,
    pickLevel,
    sameZoomPlan,
    seekValue,
    shouldDraw,
    viewScale,
    zoomLabel,
    zoomPlanFromStyle,
    zoomSeconds,
    zoomStepAfterWheel,
    type LaneRect,
  } from './view';

  interface Props {
    snapshot: Snapshot | null;
    fpsCap?: number;
    /** The lanes' keyboard sliders, which live elsewhere in the tab order. */
    sliders?: LaneSliders;
  }

  /** One deck's lane: its track, peaks and ink, the drag, and the pooled overlay elements. */
  interface Lane {
    info: DeckInfo | null;
    peaks: PeakTexture | null;
    /** The level layout of the uploaded peaks, which may be older than `info` for a moment. */
    levels: PeakLevel[];
    /** Metadata of each requested peaks generation, so a late answer unpacks with its own layout. */
    peakMeta: Map<number, { levels: PeakLevel[]; numSamples: number }>;
    sync: PeakSync;
    /** Identity of the track and analysis attempt the lane's peaks belong to. */
    sourceKey: string;
    sourceAttempt: number;
    ink: LaneInk | null;
    dto: StripInk | null;
    request: number;
    scrub: Scrub;
    /** The position reaches assistive technology once a second, never per frame. */
    spoken: Paced;
    paint: LanePaint | null;
    seekKey: string;
    shown: number;
    spp: number;
    beatLen: number;
    beatsPerBar: number;
    bars: HTMLElement[];
    barN: Int32Array;
    barX: Float64Array;
    barOn: Uint8Array;
    flags: HTMLElement[];
    flagX: Float64Array;
    flagOn: Uint8Array;
    mainCue: HTMLElement | undefined;
    mainCueX: number;
    mainCueOn: boolean;
    /** Visible cue-flag rows, reserved above section labels (Tauri draws one row today). */
    flagRows: number;
    /** Vocal-activity bands and edges, drawn behind sections and markers. */
    vocalLayer: VocalLayer;
    /** Reused input for VocalLayer.place, so a moving frame does not allocate a layout. */
    vocalLayout: VocalLayout;
    /** Structure bands, start edges and labels with their element bindings and layout cache. */
    sectionLayer: SectionLayer;
    /** Reused input for SectionLayer.place, so a moving frame does not allocate a layout. */
    sectionLayout: SectionLayout;
  }

  // Enough bar numbers for a 3000 px lane at the 48 px minimum spacing.
  const BAR_SLOTS = Array.from({ length: 64 }, (_, j) => j);
  // Hot cues 1..8, as `deck_info` lists them.
  const CUE_SLOTS = Array.from({ length: 8 }, (_, j) => j);
  // Width of the main cue's top tab, read from the theme's density scale (CSS px).
  let mainCueReach = 0;

  function measureMainCueReach(): void {
    const px = parseFloat(getComputedStyle(document.documentElement).getPropertyValue('--om-density-space-4'));
    if (Number.isFinite(px) && px > 0) mainCueReach = px;
  }

  let { snapshot, fpsCap = 60, sliders = new LaneSliders() }: Props = $props();

  let root: HTMLDivElement;
  let canvas: HTMLCanvasElement;
  // Mutated in place (never reassigned) so the template binds into the same objects.
  const lanes: Lane[] = [];
  let boxes: LaneRect[] = $state.raw([]);
  // Each lane's sections, replaced when the lane's info changes so the template renders them;
  // the bound elements live on each lane's SectionLayer and are never cleared by a refresh.
  let sectionLists: SectionHint[][] = $state.raw([]);
  let vocalLists: VocalRegionHint[][] = $state.raw([]);
  let fallbackZoom: ZoomPlan = $state.raw(EMERGENCY_ZOOM_PLAN);
  let zoomPlan: ZoomPlan = $state.raw(EMERGENCY_ZOOM_PLAN);
  let zoomStep = $state(EMERGENCY_ZOOM_PLAN.defaultStep);
  // The picture's words: the lanes are drawn pixels, and each deck's position slider reads the time.
  const summary = $derived(
    boxes.length === 0
      ? 'Waveforms'
      : `Scrolling waveforms of ${boxes.map((_, i) => deckName(i)).join(' and ')}, top to bottom, zoom ${zoomLabel(zoomPlan, zoomStep)}`,
  );
  let inks: (StripInk | null)[] = $state.raw([]);
  let infos: (DeckInfo | null)[] = $state.raw([]);

  let wgl: WaveGl | null = null;
  let latest: Snapshot | null = null;
  let zoomTouched = false;
  let fill = 1;
  let minHalfPx = 0;
  let cssWidth = 0;
  let cssHeight = 0;
  let devWidth = 0;
  let devHeight = 0;
  let scale = 1;
  let lastDrawn = -Infinity;
  let dirty = true;
  let dragging = -1;
  let positions = new Float64Array(0);

  $effect(() => {
    const snap = snapshot;
    if (snap) untrack(() => receive(snap));
  });

  // Section and vocal elements bind after the template renders changed lists; the next frame styles them.
  $effect(() => {
    sectionLists;
    vocalLists;
    dirty = true;
  });

  function receive(snap: Snapshot): void {
    latest = snap;
    if (snap.decks.length !== lanes.length) setLaneCount(snap.decks.length);
    for (const lane of lanes) lane.scrub.onSnapshot();
  }

  function newLane(deck: number): Lane {
    return {
      info: null,
      peaks: null,
      levels: [],
      peakMeta: new Map(),
      sync: new PeakSync(),
      sourceKey: '',
      sourceAttempt: -1,
      ink: null,
      dto: null,
      request: 0,
      scrub: new Scrub(),
      spoken: new Paced(1000),
      paint: null,
      seekKey: `deck${deck}.seek`,
      shown: NaN,
      spp: NaN,
      beatLen: 0,
      beatsPerBar: 4,
      bars: [],
      barN: new Int32Array(BAR_SLOTS.length).fill(-1),
      barX: new Float64Array(BAR_SLOTS.length).fill(NaN),
      barOn: new Uint8Array(BAR_SLOTS.length),
      flags: [],
      flagX: new Float64Array(CUE_SLOTS.length).fill(NaN),
      flagOn: new Uint8Array(CUE_SLOTS.length),
      mainCue: undefined,
      mainCueX: NaN,
      mainCueOn: false,
      flagRows: 0,
      vocalLayer: new VocalLayer(),
      vocalLayout: {
        widthPx: 0,
        centreFrame: 0,
        samplesPerPixel: 0,
        fillAlpha: 0,
      },
      sectionLayer: new SectionLayer(),
      sectionLayout: {
        widthPx: 0,
        heightPx: 0,
        centreFrame: 0,
        samplesPerPixel: 0,
        flagRows: 0,
        cueFlagHeightPx: 0,
        labelSizePx: 0,
        gapPx: 0,
        barNumberSizePx: 0,
        barNumberInsetPx: 0,
        minLabelWidthPx: 0,
      },
    };
  }

  function setLaneCount(count: number): void {
    for (const lane of lanes.slice(count)) wgl?.release(lane.peaks);
    const first = Math.min(lanes.length, count);
    lanes.length = count;
    for (let i = first; i < count; i++) lanes[i] = newLane(i);
    positions = new Float64Array(count);
    inks = lanes.map((lane) => lane.dto);
    infos = lanes.map((lane) => lane.info);
    sectionLists = lanes.map(() => []);
    vocalLists = lanes.map(() => []);
    sliders.values = lanes.map((_, i) => sliders.values[i] ?? { seconds: 0, total: 0 });
    for (let i = first; i < count; i++) {
      void loadInfo(i);
      void loadInk(i);
    }
    resizeLanes();
  }

  // Every deck-changed refreshes the info (cues, grid, phrase, structure, title); peaks follow only
  // a new waveform.
  async function loadInfo(deck: number): Promise<void> {
    const lane = lanes[deck];
    const request = ++lane.request;
    try {
      const info = await deckInfo(deck);
      if (request !== lane.request || lanes[deck] !== lane) return;
      const previous = lane.info;
      lane.info = info;
      infos = lanes.map((lane) => lane.info);
      // Never clear the section element arrays: Svelte reuses index-keyed DOM nodes on a count-
      // preserving refresh and bind:this does not run again, which would leave the arrays empty.
      lane.sectionLayer.setSections(info.sections);
      sectionLists = lanes.map((l) => l.info?.sections ?? []);
      lane.vocalLayer.setRegions(info.vocalRegions ?? []);
      vocalLists = lanes.map((l) => l.info?.vocalRegions ?? []);
      refreshZoomPlan();
      dirty = true;
      const progress = effectiveProgress(info.waveformProgress);
      const previousProgress = effectiveProgress(previous?.waveformProgress);
      const key = info.trackId !== null ? `id:${info.trackId}` : `title:${info.title}`;
      const sameTrack = lane.sourceKey === key;
      const sameSource = sameTrack && lane.sourceAttempt === (progress?.attempt ?? 0);
      lane.sourceKey = key;
      lane.sourceAttempt = progress?.attempt ?? 0;
      const hasLevels = info.levels.length > 0;
      // Keep the previous prefix on screen while the next prefix (or the full completion) is
      // fetched, so a filling waveform does not blink to an empty placeholder every update.
      const growing =
        lane.peaks !== null &&
        hasLevels &&
        keepsPeaksWhileFetching(
          sameTrack,
          sameSource,
          previousProgress?.state,
          progress?.state,
          true,
        );
      lane.peakMeta.set(info.peaksGeneration, {
        levels: info.levels,
        numSamples: info.numSamples,
      });
      if (lane.peakMeta.size > 32) {
        const oldest = lane.peakMeta.keys().next().value;
        if (oldest !== undefined) lane.peakMeta.delete(oldest);
      }
      const fetch = lane.sync.onInfo(info.peaksGeneration, hasLevels);
      // A different track or waveform (or none) now: the old track's peaks are not shown under it.
      if ((lane.sync.showsOlder() && !growing) || !hasLevels) setPeaks(lane, null, []);
      if (fetch) void loadPeaks(deck, lane, info.peaksGeneration);
    } catch (error) {
      console.error(`openmixer: deck ${deck} info`, error);
    }
  }

  async function loadPeaks(deck: number, lane: Lane, requested: number): Promise<void> {
    let next: number | null = null;
    try {
      const peaks = await deckPeaks(deck);
      if (lanes[deck] !== lane) return;
      if (lane.sync.onPeaks(requested, peaks.generation)) {
        const meta = lane.peakMeta.get(peaks.generation) ??
          lane.peakMeta.get(requested) ?? {
            levels: lane.info?.levels ?? [],
            numSamples: lane.info?.numSamples ?? 0,
          };
        setPeaks(lane, wgl && meta.levels.length > 0 ? wgl.upload(meta.levels, peaks.bytes) : null, meta.levels);
      }
    } catch (error) {
      lane.sync.onFailed(requested);
      console.error(`openmixer: deck ${deck} peaks`, error);
    } finally {
      if (lanes[deck] === lane) next = lane.sync.takeNext();
    }
    if (next !== null) void loadPeaks(deck, lane, next);
  }

  function setPeaks(lane: Lane, peaks: PeakTexture | null, levels: PeakLevel[]): void {
    if (lane.peaks === peaks) return;
    wgl?.release(lane.peaks);
    lane.peaks = peaks;
    lane.levels = levels;
    dirty = true;
  }

  const NO_GL = 'Waveforms need WebGL2, which is not available here. Playback is unaffected.';
  // Why the lanes are not drawing, shown in their place.
  let glProblem: string | null = $state(null);

  function contextLost(): void {
    wgl = null;
    glProblem = 'The graphics context was lost. Waveforms return when it is restored.';
  }

  // The new context holds nothing: rebuild the program and fetch every deck's peaks again.
  function contextRestored(): void {
    wgl = WaveGl.create(canvas);
    glProblem = wgl ? null : NO_GL;
    for (let i = 0; i < lanes.length; i++) {
      lanes[i].peaks = null;
      lanes[i].sync = new PeakSync();
      void loadInfo(i);
    }
    dirty = true;
  }

  // A theme switch: every lane takes the new ink (not at the first run, which loads its own).
  let seenEpoch = themeEpoch.n;
  $effect(() => {
    const epoch = themeEpoch.n;
    if (epoch === seenEpoch) return;
    seenEpoch = epoch;
    lanes.forEach((_, deck) => void loadInk(deck));
  });

  // One shared zoom plan for both lanes (see chooseZoomPlan): phrase over bars over fixed seconds,
  // first lane on ties, so the visible span and its label always describe the same plan.
  function refreshZoomPlan(): void {
    const plans = lanes.map((lane) => lane.info?.zoom ?? null);
    applyZoomPlan(chooseZoomPlan(plans, fallbackZoom));
  }

  function applyZoomPlan(plan: ZoomPlan): void {
    const previous = zoomPlan;
    if (sameZoomPlan(previous, plan)) return;
    zoomPlan = plan;
    zoomStep = zoomTouched ? nearestZoomStep(plan, zoomSeconds(previous, zoomStep)) : clampZoomStep(plan.defaultStep, plan);
    dirty = true;
  }

  function setZoomStep(step: number): void {
    const next = clampZoomStep(step, zoomPlan);
    zoomTouched = next !== zoomPlan.defaultStep;
    zoomStep = next;
    dirty = true;
  }

  function visibleSeconds(): number {
    return zoomSeconds(zoomPlan, zoomStep);
  }

  async function loadInk(deck: number): Promise<void> {
    measureMainCueReach();
    try {
      const dto = await stripInk(deck);
      const lane = lanes[deck];
      if (!lane) return;
      lane.dto = dto;
      lane.ink = laneInk(dto);
      inks = lanes.map((l) => l.dto);
      dirty = true;
    } catch (error) {
      console.error(`openmixer: deck ${deck} ink`, error);
    }
  }

  // The device-pixel backing store and the lanes' boxes follow the element's size and scale.
  function measure(): boolean {
    const dpr = window.devicePixelRatio || 1;
    const w = Math.round(cssWidth * dpr);
    const h = Math.round(cssHeight * dpr);
    if (w !== devWidth || h !== devHeight || dpr !== scale) {
      scale = dpr;
      devWidth = w;
      devHeight = h;
      canvas.width = w;
      canvas.height = h;
      resizeLanes();
    }
    return devWidth > 0 && devHeight > 0 && lanes.length > 0;
  }

  function separatorPx(): number {
    return Math.max(1, Math.round(scale));
  }

  function resizeLanes(): void {
    const sep = separatorPx();
    boxes = lanes.map((_, i) => {
      const r = laneRect(i, lanes.length, devHeight, sep);
      return { top: r.top / scale, height: r.height / scale };
    });
    sliders.boxes = boxes;
    dirty = true;
  }

  function sampleRateOf(lane: Lane, deck: DeckFrame): number {
    return lane.info && lane.info.sampleRate > 0 ? lane.info.sampleRate : deck.fileRate;
  }

  // Reads every lane's position and zoom; true when any differs from the last drawn frame.
  function moved(snap: Snapshot, now: number): boolean {
    let changed = dirty;
    for (let i = 0; i < lanes.length; i++) {
      const lane = lanes[i];
      const deck = snap.decks[i];
      const pos = lane.scrub.held ?? interpolate(deck, snap, now);
      const spp = viewScale(visibleSeconds(), sampleRateOf(lane, deck), devWidth);
      positions[i] = pos;
      if (pos !== lane.shown || spp !== lane.spp) changed = true;
      lane.spp = spp;
    }
    return changed;
  }

  // Runs on the window's shared frame loop; it draws only when a lane moved.
  function frame(now: number): boolean {
    const snap = latest;
    if (!snap || !wgl || !shouldDraw(now, lastDrawn, fpsCap) || !measure()) return true;
    if (snap.decks.length !== lanes.length || !moved(snap, performance.now())) return true;
    dirty = false;
    lastDrawn = now;
    for (let i = 0; i < lanes.length; i++) drawLane(i, snap.decks[i]);
    ticker.drew();
    return true;
  }

  function drawLane(i: number, deck: DeckFrame): void {
    const lane = lanes[i];
    lane.shown = positions[i];
    sendSeek(lane, deck);
    speak(i, lane.shown, deck, false);
    if (!wgl || !lane.ink) return;
    const paint = fillPaint(lane, lane.ink, i, deck);
    wgl.draw(paint);
    placeBars(lane, deck);
    placeFlags(lane);
    placeMainCue(lane);
    placeVocalRegions(lane);
    placeSections(lane, i);
  }

  function sendSeek(lane: Lane, deck: DeckFrame): void {
    const frame = lane.scrub.takeSend();
    if (frame !== null) control(lane.seekKey, seekValue(frame, deck.length)).catch(seekFailed);
  }

  // Whole seconds, as the overview reports them; written when they change, at most once a second.
  function speak(i: number, frame: number, deck: DeckFrame, now: boolean): void {
    const value = sliders.values[i];
    if (!value) return;
    const rate = deck.fileRate;
    const seconds = rate > 0 ? Math.floor(Math.max(frame, 0) / rate) : 0;
    const total = deck.loaded && rate > 0 ? deck.length / rate : 0;
    if (seconds === value.seconds && total === value.total) return;
    if (!now && !lanes[i].spoken.due(performance.now())) return;
    value.seconds = seconds;
    value.total = total;
  }

  // A key on lane `i`'s slider: a seek goes out as the scrub's does, a zoom changes the shared view.
  function onLaneKey(i: number, key: string, shift: boolean): boolean {
    const lane = lanes[i];
    const deck = latest?.decks[i];
    if (!lane || !deck) return false;
    const frame = lane.scrub.held ?? (Number.isNaN(lane.shown) ? 0 : lane.shown);
    const action = laneKey(key, shift, {
      frame,
      length: deck.loaded ? deck.length : 0,
      sampleRate: sampleRateOf(lane, deck),
      bpm: lane.info?.bpm ?? null,
      firstBeatFrame: lane.info?.firstBeatFrame ?? null,
      zoom: zoomPlan,
      zoomStep,
    });
    if (action === null) return false;
    if (action.kind === 'zoom') setZoomStep(action.step);
    else {
      lane.scrub.jump(action.frame);
      speak(i, action.frame, deck, true);
    }
    return true;
  }

  function seekFailed(error: unknown): void {
    console.error('openmixer: seek', error);
  }

  function fillPaint(lane: Lane, ink: LaneInk, i: number, deck: DeckFrame): LanePaint {
    const rect = laneRect(i, lanes.length, devHeight, separatorPx());
    const p = (lane.paint ??= blankPaint(ink));
    p.ink = ink;
    p.originY = devHeight - rect.top - rect.height;
    p.width = devWidth;
    p.height = rect.height;
    p.centre = lane.shown;
    p.spp = lane.spp;
    p.length = deck.loaded ? deck.length : 0;
    p.scale = Math.max(1, Math.round(scale));
    p.fill = fill;
    p.minHalfPx = minHalfPx;
    const progress = effectiveProgress(lane.info?.waveformProgress);
    p.coverage = coveredFraction(progress);
    fillLevel(p, lane);
    p.coverage = uploadedCoverage(p.coverage, lane.levels, lane.peaks !== null, lane.info?.numSamples ?? 0);
    p.placeholder = showsPendingRemainder(progress, p.coverage, lane.peaks !== null);
    fillGrid(p, lane, deck);
    return p;
  }

  function fillLevel(p: LanePaint, lane: Lane): void {
    const levels = lane.levels;
    const level = lane.peaks ? pickLevel(levels, lane.spp) : -1;
    p.peaks = lane.peaks;
    p.level = level;
    p.count = level >= 0 ? levels[level].len : 0;
    p.spPoint = level >= 0 ? levels[level].samplesPerPoint : 0;
  }

  // The grid needs a tempo and beat 0; without either it is left out.
  function fillGrid(p: LanePaint, lane: Lane, deck: DeckFrame): void {
    const bpm = lane.info?.bpm ?? null;
    const first = lane.info?.firstBeatFrame ?? null;
    const rate = sampleRateOf(lane, deck);
    lane.beatLen = bpm !== null && bpm > 0 && first !== null && rate > 0 ? (60 / bpm) * rate : 0;
    const perBar = lane.info?.beatsPerBar ?? BEATS_PER_BAR;
    lane.beatsPerBar = perBar > 0 ? perBar : BEATS_PER_BAR;
    p.beatLen = lane.beatLen;
    p.firstBeat = first ?? 0;
    p.beatsPerBar = lane.beatsPerBar;
    p.beatLines = lane.spp > 0 && lane.beatLen / lane.spp >= MIN_BEAT_SPACING_PX;
  }

  function blankPaint(ink: LaneInk): LanePaint {
    return {
      originY: 0, width: 0, height: 0, centre: 0, spp: 0, length: 0, peaks: null, level: -1,
      count: 0, spPoint: 0, coverage: 1, placeholder: false, beatLen: 0, firstBeat: 0,
      beatsPerBar: 4, beatLines: false, scale: 1, ink, fill: 1, minHalfPx: 0,
    };
  }

  // Bar numbers ride the bar lines (om-ui-gpui `zoom`: 1 px right of the line, at the bottom).
  function placeBars(lane: Lane, deck: DeckFrame): void {
    const first = lane.info?.firstBeatFrame ?? null;
    const dto = lane.dto;
    if (!dto || first === null || lane.beatLen <= 0 || lane.spp <= 0) return hideAll(lane.bars, lane.barOn);
    const perBar = lane.beatLen * lane.beatsPerBar;
    const step = barStep(perBar / lane.spp / scale, dto.barNumberMinSpacingPx);
    const left = lane.shown - (devWidth / 2 + dto.barNumberMinSpacingPx * scale) * lane.spp;
    const n0 = firstLabelledBar(left, first, perBar, step);
    for (let j = 0; j < lane.bars.length; j++) {
      const n = n0 + j * step;
      const at = first + n * perBar;
      const x = frameToX(at, lane.shown, lane.spp, devWidth) / scale + 1;
      const on = at >= 0 && at < deck.length && x < cssWidth;
      show(lane.bars[j], lane.barOn, j, on);
      if (on) place(lane.bars[j], lane.barX, j, x, lane.barN, n + 1);
    }
  }

  // A flag shows while its line or tab touches the lane (`om_ui::waveform::cue_flags`).
  function placeFlags(lane: Lane): void {
    const cues = lane.info?.hotcues ?? [];
    const width = lane.dto?.cueFlagWidth ?? 0;
    let rows = 0;
    for (let j = 0; j < lane.flags.length; j++) {
      const cue = cues[j] ?? null;
      const x = cue === null || lane.spp <= 0 ? NaN : frameToX(cue, lane.shown, lane.spp, devWidth) / scale;
      const on = markerInLane(x, width, cssWidth);
      show(lane.flags[j], lane.flagOn, j, on);
      if (on) {
        place(lane.flags[j], lane.flagX, j, x, null, 0);
        // Tauri flags draw in one row; if stacking lands, reserve max(row + 1) here.
        rows = 1;
      }
    }
    lane.flagRows = rows;
  }

  // Vocal-activity bands and start edges: painted behind sections and markers. Geometry is cached
  // on the lane's VocalLayer and only recomputed when it changes.
  function placeVocalRegions(lane: Lane): void {
    const dto = lane.dto;
    const regions = lane.info?.vocalRegions ?? [];
    if (!dto || regions.length === 0 || lane.spp <= 0 || cssWidth <= 0) {
      lane.vocalLayer.hide();
      return;
    }
    const layout = lane.vocalLayout;
    layout.widthPx = cssWidth;
    layout.centreFrame = lane.shown;
    layout.samplesPerPixel = lane.spp * scale;
    layout.fillAlpha = dto.vocalRegionFillAlpha;
    lane.vocalLayer.place(layout);
  }

  // Structure bands and labels: painted behind the markers; labels stay in a clear band and
  // inside their own region, so they never cover cue flags, bar numbers or each other. Geometry
  // is cached on the lane's SectionLayer and only recomputed when it actually changes.
  function placeSections(lane: Lane, index: number): void {
    const dto = lane.dto;
    const sections = lane.info?.sections ?? [];
    if (!dto || sections.length === 0 || lane.spp <= 0 || cssWidth <= 0) {
      lane.sectionLayer.hide();
      return;
    }
    const height = boxes[index]?.height ?? 0;
    const layout = lane.sectionLayout;
    layout.widthPx = cssWidth;
    layout.heightPx = height;
    layout.centreFrame = lane.shown;
    layout.samplesPerPixel = lane.spp * scale;
    layout.flagRows = lane.flagRows;
    layout.cueFlagHeightPx = dto.cueFlagHeight;
    layout.labelSizePx = dto.sectionLabelSize;
    layout.gapPx = dto.sectionLabelGap;
    layout.barNumberSizePx = dto.barNumberSize;
    layout.barNumberInsetPx = dto.barNumberInset;
    layout.minLabelWidthPx = dto.sectionLabelMinWidthPx;
    lane.sectionLayer.place(layout);
  }

  // The main cue shows as a full-height line with a top tab, or not at all when unset or offscreen.
  function placeMainCue(lane: Lane): void {
    const el = lane.mainCue;
    if (!el) return;
    const cue = lane.info?.mainCue ?? null;
    const x = cue === null || lane.spp <= 0 ? NaN : frameToX(cue, lane.shown, lane.spp, devWidth) / scale;
    const width = mainCueReach || lane.dto?.cueFlagWidth || 0;
    const on = markerInLane(x, width, cssWidth);
    if (lane.mainCueOn !== on) {
      lane.mainCueOn = on;
      el.style.display = on ? 'block' : '';
    }
    if (on && lane.mainCueX !== x) {
      lane.mainCueX = x;
      el.style.transform = `translate3d(${x}px,0,0)`;
    }
  }

  function show(el: HTMLElement | undefined, shown: Uint8Array, j: number, on: boolean): void {
    if (!el || shown[j] === (on ? 1 : 0)) return;
    shown[j] = on ? 1 : 0;
    el.style.display = on ? 'block' : '';
  }

  function place(el: HTMLElement | undefined, xs: Float64Array, j: number, x: number, ns: Int32Array | null, n: number): void {
    if (!el) return;
    if (xs[j] !== x) {
      xs[j] = x;
      el.style.transform = `translate3d(${x}px,0,0)`;
    }
    if (ns && ns[j] !== n) {
      ns[j] = n;
      el.textContent = String(n);
    }
  }

  function hideAll(els: HTMLElement[], shown: Uint8Array): void {
    for (let j = 0; j < els.length; j++) show(els[j], shown, j, false);
  }

  function onWheel(event: WheelEvent): void {
    event.preventDefault();
    // DOM deltaY is positive scrolling down (wider) and negative scrolling up (narrower).
    setZoomStep(zoomStepAfterWheel(zoomStep, zoomPlan, event.deltaY));
  }

  function laneAt(y: number): number {
    return boxes.findIndex((box) => y >= box.top && y < box.top + box.height);
  }

  function onPointerDown(event: PointerEvent): void {
    if (event.button !== 0) return;
    const i = laneAt(event.clientY - root.getBoundingClientRect().top);
    const lane = lanes[i];
    if (!lane || Number.isNaN(lane.shown)) return;
    root.setPointerCapture(event.pointerId);
    dragging = i;
    lane.scrub.begin(lane.shown, event.clientX * scale);
  }

  function onPointerMove(event: PointerEvent): void {
    const lane = lanes[dragging];
    const deck = latest?.decks[dragging];
    if (lane && deck) lane.scrub.move(event.clientX * scale, lane.spp, deck.length);
  }

  function onPointerUp(): void {
    lanes[dragging]?.scrub.end();
    dragging = -1;
  }

  onMount(() => {
    measureMainCueReach();
    wgl = WaveGl.create(canvas);
    if (!wgl) glProblem = NO_GL;
    const stopWatching = watchContext(canvas, contextLost, contextRestored);
    const observer = new ResizeObserver(([entry]) => {
      cssWidth = entry.contentRect.width;
      cssHeight = entry.contentRect.height;
    });
    observer.observe(root);
    const unlisten = onDeckChanged(({ deck }) => {
      if (deck < lanes.length) void loadInfo(deck);
    });
    waveformStyle()
      .then((style) => {
        fill = style.fill;
        minHalfPx = style.minHalfPx;
        fallbackZoom = zoomPlanFromStyle(style.zoom);
        refreshZoomPlan();
        dirty = true;
      })
      .catch((error: unknown) => {
        console.error('openmixer: waveform style', error);
        // A rejected style must not stop the lanes drawing or seeking: fall back locally to fixed
        // seconds (the lane keys' zoom also stays on this plan).
        fallbackZoom = zoomPlanFromStyle(null);
        refreshZoomPlan();
        dirty = true;
      });
    root.addEventListener('wheel', onWheel, { passive: false });
    const stopFrames = ticker.add(frame);
    sliders.onKey = onLaneKey;
    return () => {
      sliders.onKey = null;
      stopWatching();
      stopFrames();
      observer.disconnect();
      root.removeEventListener('wheel', onWheel);
      void unlisten.then((stop) => stop());
      for (const lane of lanes) wgl?.release(lane.peaks);
    };
  });
</script>

<div
  class="waveforms"
  bind:this={root}
  onpointerdown={onPointerDown}
  onpointermove={onPointerMove}
  onpointerup={onPointerUp}
  onpointercancel={onPointerUp}
  role="presentation"
  title={`Zoom: ${zoomLabel(zoomPlan, zoomStep)}`}
>
  <canvas bind:this={canvas}>{summary}</canvas>
  {#if glProblem}<p class="gl-problem" role="status">{glProblem}</p>{/if}
  {#each boxes as box, i (i)}
    {#if i > 0}
      <div class="separator" style:top="{box.top}px" style:transform="translateY(-100%)"></div>
    {/if}
    <!-- Bar numbers, cue flags, the main cue and the deck letter repeat what the pads and headers say. -->
    <div
      class="lane"
      class:focused={sliders.focused === i}
      data-control="deck{i}.lane"
      data-deck={i}
      style:top="{box.top}px"
      style:height="{box.height}px"
      aria-hidden="true"
    >
      {#each vocalLists[i] ?? [] as _, j (j)}
        <div
          class="vocal-band"
          bind:this={lanes[i].vocalLayer.bands[j]}
          style:background={inks[i]?.vocalRegion}
        ></div>
        <div
          class="vocal-edge"
          bind:this={lanes[i].vocalLayer.edges[j]}
          style:background={inks[i]?.vocalRegion}
          style:opacity={inks[i]?.vocalRegionEdgeAlpha}
        ></div>
      {/each}
      {#each sectionLists[i] ?? [] as section, j (j)}
        <div
          class="section-band"
          bind:this={lanes[i].sectionLayer.bands[j]}
          style:background={inks[i]?.sectionFill}
          style:opacity={inks[i]?.sectionFillAlpha}
        ></div>
        <div
          class="section-edge"
          bind:this={lanes[i].sectionLayer.edges[j]}
          style:background={inks[i]?.sectionEdge}
          style:opacity={inks[i]?.sectionEdgeAlpha}
        ></div>
        <span
          class="section-label"
          bind:this={lanes[i].sectionLayer.labels[j]}
          style:color={inks[i]?.sectionLabel}
          style:background={inks[i]?.sectionLabelBg}
          style:font-size={inks[i] ? `${inks[i]?.sectionLabelSize}px` : null}
          style:padding={inks[i] ? `0 ${inks[i]?.sectionLabelGap}px` : null}>{section.label}</span
        >
      {/each}
      {#each BAR_SLOTS as j (j)}
        <span
          class="bar num"
          bind:this={lanes[i].bars[j]}
          style:font-size={inks[i] ? `${inks[i]?.barNumberSize}px` : null}
          style:bottom={inks[i] ? `${inks[i]?.barNumberInset}px` : null}
        ></span>
      {/each}
      {#each CUE_SLOTS as j (j)}
        {@const colour = hotcueTint(infos[i]?.hotcueMeta?.[j]?.colour, inks[i]?.cues[j])}
        {@const ink = readableInk(colour, inks[i]?.textPrimary, inks[i]?.onAccent)}
        <div class="flag" bind:this={lanes[i].flags[j]}>
          <div class="guide" style:background={inks[i]?.cueGuide} style:opacity={inks[i]?.cueGuideAlpha}></div>
          <span
            class="tab num"
            style:background={colour}
            style:color={ink}
            style:width={inks[i] ? `${inks[i]?.cueFlagWidth}px` : null}
            style:height={inks[i] ? `${inks[i]?.cueFlagHeight}px` : null}>{j + 1}</span
          >
        </div>
      {/each}
      <div class="main-cue" bind:this={lanes[i].mainCue} style:background={inks[i]?.mainCue}>
        <div class="main-cue-cap" style:background={inks[i]?.mainCue}></div>
      </div>
      <span class="letter"><DeckTag deck={i} /></span>
    </div>
  {/each}
</div>

<style>
  .waveforms {
    position: relative;
    height: 100%;
    overflow: hidden;
    background: var(--om-well);
    touch-action: none;
    user-select: none;
  }

  .gl-problem {
    position: absolute;
    inset: auto var(--om-gap) var(--om-gap);
    z-index: 1;
    margin: 0;
    color: var(--om-text-secondary);
    font-size: var(--om-type-body);
    text-align: center;
  }

  canvas {
    position: absolute;
    top: 0;
    left: 0;
    display: block;
    width: 100%;
    height: 100%;
  }

  .separator {
    position: absolute;
    left: 0;
    width: 100%;
    height: 1px;
    background: var(--om-border);
  }

  /* Overlays only: the pointer goes to the region, which picks the lane. */
  .lane {
    position: absolute;
    left: 0;
    width: 100%;
    overflow: hidden;
    pointer-events: none;
  }

  /* The focused lane slider's ring, inside the lane so its edges never clip it. */
  .focused {
    outline: var(--om-focus-border-width) solid var(--om-focus-ring);
    outline-offset: calc(-1 * var(--om-focus-border-width));
  }

  .letter {
    position: absolute;
    top: var(--om-inner-gap);
    left: var(--om-inner-gap);
  }

  .vocal-band,
  .vocal-edge,
  .section-band,
  .section-edge,
  .section-label {
    position: absolute;
    top: 0;
    left: 0;
    display: none;
    pointer-events: none;
  }

  .vocal-band,
  .vocal-edge,
  .section-band,
  .section-edge {
    height: 100%;
  }

  .vocal-edge,
  .section-edge {
    width: var(--om-border-width);
  }

  .section-label {
    height: 1em;
    line-height: 1;
    box-sizing: border-box;
    font-family: var(--om-font-body);
    text-transform: uppercase;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .bar {
    position: absolute;
    left: 0;
    line-height: 1;
    display: none;
    color: var(--om-text-secondary);
  }

  .flag {
    position: absolute;
    top: 0;
    left: 0;
    height: 100%;
    display: none;
  }

  .guide {
    position: absolute;
    top: 0;
    left: 0;
    width: var(--om-cue-marker-width);
    height: 100%;
  }

  .main-cue {
    position: absolute;
    top: 0;
    left: 0;
    width: var(--om-playhead-width);
    height: 100%;
    display: none;
  }

  .main-cue-cap {
    position: absolute;
    top: 0;
    left: 0;
    width: var(--om-density-space-4);
    height: var(--om-density-space-2);
    border-top-right-radius: var(--om-control-radius);
    border-bottom-right-radius: var(--om-control-radius);
  }

  .tab {
    position: absolute;
    top: 0;
    left: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    font-size: var(--om-type-numeral);
    color: var(--om-on-accent);
  }
</style>
