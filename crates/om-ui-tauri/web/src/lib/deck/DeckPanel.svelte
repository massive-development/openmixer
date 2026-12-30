<script lang="ts">
  import { interpolate } from '../clock';
  import Fader from '../controls/Fader.svelte';
  import { setText } from '../dom';
  import { formatBpm, formatPitch, formatTime } from '../format';
  import type { Controls, DeckInfo, DvsStatus, StemsState, StripInk } from '../ipc';
  import type { Snapshot } from '../packet';
  import { ticker } from '../ticker';
  import CueSuggestion from './CueSuggestion.svelte';
  import DeckModes from './DeckModes.svelte';
  import DeckTag from './DeckTag.svelte';
  import GridControls from './GridControls.svelte';
  import DvsChip from './DvsChip.svelte';
  import { lowConfidenceNote } from './gridControls';
  import HotcuePads from './HotcuePads.svelte';
  import LoopRow from './LoopRow.svelte';
  import Nudge from './Nudge.svelte';
  import StemsPanel from './StemsPanel.svelte';
  import Transport from './Transport.svelte';

  interface Props {
    deck: number;
    controls: Controls;
    info: DeckInfo | null;
    ink: StripInk | null;
    snapshot: Snapshot | null;
    /** The deck's stems; null until the shell reports them. */
    stems?: StemsState | null;
    /** The drawer opens on stems (a staged scene). */
    startOnStems?: boolean;
    /** Deck B's panel mirrors deck A's: the tempo fader is on each panel's outer edge. */
    mirrored?: boolean;
    /** The turntable driving this deck; null when none does. */
    dvs?: DvsStatus | null;
  }

  let { deck, controls, info, ink, snapshot, stems = null, startOnStems = false, mirrored = false, dvs = null }: Props = $props();

  // The drawer under the read-outs: hot cue pads, stems or beat-grid corrections.
  let tab: 'cues' | 'stems' | 'grid' = $state('cues');
  $effect(() => {
    if (startOnStems) tab = 'stems';
  });

  let elapsedEl: HTMLElement;

  const frame = $derived(snapshot?.decks[deck]);
  const loaded = $derived(frame?.loaded ?? false);
  const rate = $derived(frame?.rate ?? 1);
  const bpm = $derived(loaded && info?.bpm && frame ? formatBpm(info.bpm * frame.effectiveRate) : '--');
  const pitch = $derived(formatPitch(rate));
  const tempoKey = $derived(`deck${deck}.tempo`);
  // One arrow press changes the tempo by 0.05 %; Shift and the page keys by ten times that.
  const TEMPO_KEY_STEP = 0.0005;
  const tempoStep = $derived(
    controls[tempoKey] ? TEMPO_KEY_STEP / (controls[tempoKey].max - controls[tempoKey].min) : TEMPO_KEY_STEP,
  );

  $effect(() => {
    if (snapshot) ticker.wake(step);
  });

  // Elapsed time; runs every frame while the deck plays.
  function step(now: number): boolean {
    const snap = snapshot;
    const d = snap?.decks[deck];
    if (!snap || !d || !d.loaded || !(d.fileRate > 0)) {
      setText(elapsedEl, '--');
      return false;
    }
    setText(elapsedEl, formatTime(interpolate(d, snap, now) / d.fileRate));
    return d.playing;
  }
</script>

<!-- Both decks share one source order (tempo, read-outs, pads, loops, transport), so Tab and a
     screen reader take them alike; deck B is mirrored by grid areas and flex direction only. -->
<div class="panel" class:mirrored>
  {#if controls[tempoKey]}
    <div class="tempo">
      <!-- As in GPUI: an accidental double-click mid-mix must not jump the tempo. -->
      <!-- The pitch shows once, in the read-out row beside the BPM, as GPUI shows it. -->
      <!-- A press never jumps the tempo: drag from where it is, Shift for a tenth of the travel. -->
      <Fader
        key={tempoKey}
        spec={controls[tempoKey]}
        value={rate}
        stamp={snapshot?.receivedAt ?? 0}
        resettable={false}
        relative
        keyStep={tempoStep}
      />
      <Nudge {deck} {controls} {loaded} />
    </div>
  {/if}
  <div class="main">
    <div class="readouts">
      <span class="tag"><DeckTag {deck} /></span>
      <div>
        <span class="label">BPM</span>
        <div class="bpm num">{bpm}</div>
      </div>
      <div class="sub">
        <span class="label">Pitch</span>
        <b class="num">{pitch}</b>
      </div>
      <div class="sub">
        <span class="label">Elapsed</span>
        <b class="num" bind:this={elapsedEl}>--</b>
      </div>
      {#if loaded && info?.gridLowConfidence}
        <div class="sub grid-low" role="status" title={lowConfidenceNote(info) ?? 'Check the beat grid'}>
          <span class="label">Grid</span>
          <b>Check</b>
        </div>
      {/if}
      {#if dvs}
        <div class="turntable"><DvsChip {deck} {controls} status={dvs} {mirrored} /></div>
      {/if}
      <div class="tabs" role="group" aria-label="Deck drawer">
        <button type="button" class="tab" class:on={tab === 'cues'} aria-pressed={tab === 'cues'} onclick={() => (tab = 'cues')}>
          Cues
        </button>
        <button type="button" class="tab" class:on={tab === 'stems'} aria-pressed={tab === 'stems'} onclick={() => (tab = 'stems')}>
          Stems
        </button>
        <button
          type="button"
          class="tab"
          class:on={tab === 'grid'}
          aria-pressed={tab === 'grid'}
          onclick={() => (tab = 'grid')}
        >
          Grid
        </button>
      </div>
    </div>
    <div class="drawer" class:stems-open={tab === 'stems'}>
      {#if tab === 'stems'}
        <StemsPanel {deck} {stems} tint={ink?.cues[0] ?? null} {loaded} />
      {:else if tab === 'grid'}
        <div class="grid-panel"><GridControls {deck} {controls} {info} {loaded} /></div>
      {:else}
        <HotcuePads {deck} {controls} {info} {ink} {loaded} />
      {/if}
      <div class="loop-slot">
        {#if tab === 'cues'}<CueSuggestion {deck} {info} />{/if}
        <LoopRow {deck} {controls} {info} {frame} />
      </div>
    </div>
    <div class="foot">
      <DeckModes {deck} {controls} {frame} />
      <Transport {deck} {controls} {frame} {mirrored} />
    </div>
  </div>
</div>

<style>
  .panel {
    display: grid;
    grid-template-columns: var(--om-deck-pitch-width) minmax(0, 1fr);
    grid-template-areas: 'tempo main';
    gap: var(--om-gap);
    min-width: 0;
    min-height: 0;
    padding: var(--om-gap);
    background: var(--om-surface);
  }

  .mirrored {
    grid-template-columns: minmax(0, 1fr) var(--om-deck-pitch-width);
    grid-template-areas: 'main tempo';
  }

  /* Deck A's fader sits on the left (outer) edge, deck B's on the right. */
  .tempo {
    grid-area: tempo;
    display: grid;
    grid-template-rows: minmax(0, 1fr) auto;
    gap: var(--om-inner-gap);
    justify-items: center;
    min-height: 0;
  }

  /* A size container: the loop row folds to two rows where eight targets do not fit. */
  .main {
    grid-area: main;
    display: grid;
    /* The column holds the panel's width: an auto one grows with the read-outs, and the pads and
       the transport then run under the mixer. */
    grid-template-columns: minmax(0, 1fr);
    grid-template-rows: auto minmax(0, 1fr) auto;
    gap: var(--om-gap);
    min-width: 0;
    min-height: 0;
    container-type: inline-size;
  }

  .foot {
    display: grid;
    gap: var(--om-inner-gap);
    min-width: 0;
  }

  /* The open tab over the loop row. */
  .drawer {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    grid-template-rows: minmax(0, 1fr) auto;
    gap: var(--om-gap);
    min-height: 0;
  }

  .grid-panel {
    display: grid;
    align-content: start;
    min-width: 0;
    min-height: 0;
  }

  .grid-low b {
    color: var(--om-warning);
    font-size: var(--om-type-label);
    font-weight: 600;
    text-transform: uppercase;
  }

  .readouts {
    display: flex;
    align-items: flex-end;
    gap: var(--om-density-space-5);
    padding-bottom: var(--om-inner-gap);
    border-bottom: var(--om-border-width) solid var(--om-border);
  }

  /* A turntable's deck has its chip on a row of its own, above the read-outs. */
  .turntable {
    flex: 0 0 100%;
    min-width: 0;
    order: -1;
  }

  .readouts:has(.turntable) {
    flex-wrap: wrap;
    row-gap: var(--om-inner-gap);
  }

  /* The deck's tag sits at the panel's outer end, level with the BPM digits. */
  .tag {
    align-self: flex-end;
    margin-bottom: calc((var(--om-type-display) - var(--om-type-numeral) * 1.618) / 2);
  }

  /* Deck B reads from its outer edge: tag, BPM, pitch, elapsed, right-aligned. */
  .mirrored .readouts {
    flex-direction: row-reverse;
    text-align: right;
  }

  .tabs {
    display: flex;
    gap: var(--om-inner-gap);
    margin-left: auto;
  }

  .mirrored .tabs {
    margin-left: 0;
    margin-right: auto;
  }

  /* Too narrow for the read-outs and the tabs side by side: the tabs take a row of their own. */
  @container (max-width: 400px) {
    .readouts {
      flex-wrap: wrap;
      row-gap: var(--om-inset-large);
      margin-bottom: calc(var(--om-inner-gap) - var(--om-gap));
      padding-bottom: var(--om-inset-large);
    }

    .drawer {
      margin-bottom: calc(var(--om-inner-gap) - var(--om-gap));
    }

    .tabs,
    .mirrored .tabs {
      width: 100%;
      margin: 0;
    }

    .tab {
      flex: 1;
    }

    /* Four stem rows and the loops do not both fit; the loops are one tab away, on Cues. */
    .stems-open {
      grid-template-rows: minmax(0, 1fr);
    }

    .stems-open .loop-slot {
      display: none;
    }
  }

  .tab {
    min-height: var(--om-min-pointer-target);
    padding: 0 var(--om-inner-gap);
    border: var(--om-border-width) solid var(--om-border-strong);
    border-radius: var(--om-control-radius);
    background: var(--om-surface-raised);
    color: var(--om-text-secondary);
    font-family: var(--om-font-body);
    font-size: var(--om-type-label);
    font-weight: 500;
    text-transform: uppercase;
    cursor: pointer;
  }

  .tab.on {
    color: var(--om-text-primary);
    border-color: var(--om-text-muted);
    background: var(--om-surface-hover);
    box-shadow: inset 0 calc(-1 * var(--om-inset-small)) 0 currentColor;
  }

  .label {
    display: block;
    color: var(--om-text-muted);
    font-size: var(--om-type-label);
    font-weight: 500;
    text-transform: uppercase;
  }

  .bpm {
    color: var(--om-readout);
    font-size: var(--om-type-display);
    font-weight: 400;
    line-height: 1;
    /* An empty deck's `--` would break between its dashes. */
    white-space: nowrap;
  }

  .sub b {
    display: block;
    color: var(--om-readout-dim);
    font-size: var(--om-type-numeral);
    font-weight: 400;
  }

  /* A short window: tighter gaps, so the pads, loops and transport keep clear of each other. */
  @media (max-height: 899px) {
    .main,
    .drawer,
    .foot {
      gap: var(--om-inset-large);
    }

    @container (max-width: 400px) {
      .readouts {
        row-gap: var(--om-inset-small);
        margin-bottom: 0;
        padding-bottom: var(--om-inset-small);
      }

      .drawer {
        margin-bottom: 0;
      }
    }
  }

  /* A short window has no height for that row: the chip shares the drawer tabs' row. */
  @media (max-height: 899px) {
    .turntable {
      flex: 1 1 50%;
      order: 0;
    }

    .readouts:has(.turntable) {
      row-gap: var(--om-inset-small);
    }

    .readouts:has(.turntable) .tabs {
      width: auto;
      margin: 0 0 0 auto;
    }

    .mirrored .readouts:has(.turntable) .tabs {
      margin: 0 auto 0 0;
    }

    .readouts:has(.turntable) .tab {
      flex: none;
      padding: 0 var(--om-inset-small);
    }
  }
</style>
