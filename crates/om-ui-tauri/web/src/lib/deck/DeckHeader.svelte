<script lang="ts">
  import Artwork from '../Artwork.svelte';
  import { artworkAlt } from '../artwork';
  import { deckName, letter } from '../a11y';
  import Button from '../controls/Button.svelte';
  import Icon from '../icons/Icon.svelte';
  import { setText } from '../dom';
  import type { DeckInfo, StripInk } from '../ipc';
  import type { Snapshot } from '../packet';
  import { ticker } from '../ticker';
  import { barBeatText, effectiveBpmText, remainingText } from './deckHeader';
  import Overview from './Overview.svelte';

  interface Props {
    deck: number;
    info: DeckInfo | null;
    ink: StripInk | null;
    snapshot: Snapshot | null;
    /** Deck B's header mirrors deck A's: read-outs from the centre, the letter at the outer edge. */
    mirrored?: boolean;
    /** A file dragged over the window would drop here. */
    dropping?: boolean;
    /** Why the last load into this deck failed, while it shows. */
    note?: string | null;
    /** Opens the file dialog for this deck. */
    onload: () => void;
  }

  let { deck, info, ink, snapshot, mirrored = false, dropping = false, note = null, onload }: Props = $props();

  let remainEl: HTMLElement;
  let barEl: HTMLElement;

  const frame = $derived(snapshot?.decks[deck]);
  const loaded = $derived(frame?.loaded ?? false);
  const key = $derived(loaded ? (info?.keyText ?? '--') : '--');
  const warning = $derived(note ?? info?.fault ?? null);
  const bpm = $derived(loaded ? effectiveBpmText(info?.bpm, frame) : '--');
  const artId = $derived(info?.trackId ?? null);
  const artAlt = $derived(artworkAlt(info?.title || info?.titleText || ''));

  $effect(() => {
    void info;
    if (snapshot) ticker.wake(step);
  });

  // Remaining time at the current rate; runs every frame while the deck plays.
  function step(now: number): boolean {
    const snap = snapshot;
    const d = snap?.decks[deck];
    if (!snap || !d || !d.loaded || !(d.fileRate > 0)) {
      setText(remainEl, '--');
      setText(barEl, '--');
      return false;
    }
    setText(remainEl, remainingText(d, snap, now));
    setText(barEl, barBeatText(d, snap, now, info));
    return d.playing;
  }
</script>

<!-- Mirrored by grid areas only, so both decks keep one source, reading and Tab order. -->
<div class="head" class:dropping style:--hue="var(--om-accent-{deck})">
  <div class="row" class:mirrored>
    <!-- The region's name already says which deck this is. -->
    <div class="letter" aria-hidden="true">{letter(deck)}</div>
    <div class="load">
      <Button label="Load a track into {deckName(deck)}" title="Load a track (or drop a file on the deck)" onpress={onload}>
        <span class="face"><Icon name="load" />Load</span>
      </Button>
    </div>
    <div class="cover">
      <Artwork trackId={artId} alt={artAlt} variant="deck" />
    </div>
    <div class="track">
      <div class="title" class:empty={!loaded}>{info?.titleText ?? ''}</div>
      {#if warning}
        <div class="artist note" role="status" title={warning}>{warning}</div>
      {:else}
        <div class="artist">{loaded ? (info?.artist ?? '') : ''}</div>
      {/if}
    </div>
    <div class="stat key">
      <span class="label">Key</span>
      <b class="num">{key}</b>
    </div>
    <div class="stat bpm">
      <span class="label">BPM</span>
      <b class="num">{bpm}</b>
    </div>
    <div class="stat bar">
      <span class="label">Bar</span>
      <b class="num" bind:this={barEl}>--</b>
    </div>
    <div class="stat time">
      <span class="label">Remain</span>
      <b class="num" bind:this={remainEl}>--</b>
    </div>
  </div>
  <Overview {deck} {info} {ink} {snapshot} />
</div>

<style>
  .head {
    display: grid;
    grid-template-rows: minmax(0, 1fr) auto;
    gap: var(--om-inset-large);
    min-width: 0;
    padding: var(--om-inner-gap) var(--om-gap);
    background: var(--om-surface);
  }

  .row {
    display: grid;
    grid-template-columns: auto auto auto minmax(0, 1fr) auto auto auto auto;
    grid-template-areas: 'letter load cover track key bpm bar time';
    gap: var(--om-gap);
    align-items: center;
    min-width: 0;
  }

  /* The read-outs start from the centre line and the track's words end at the letter. */
  .row.mirrored {
    grid-template-columns: auto auto auto auto minmax(0, 1fr) auto auto auto;
    grid-template-areas: 'time bar bpm key track cover load letter';
  }

  .letter {
    grid-area: letter;
    display: grid;
    place-items: center;
    /* The deck tag's rule at the headline size: the letter's size times the golden ratio. */
    width: calc(var(--om-type-headline) * 1.618);
    height: calc(var(--om-type-headline) * 1.618);
    border-radius: var(--om-control-radius);
    background: var(--hue);
    color: var(--om-on-accent);
    font-family: var(--om-font-display);
    font-size: var(--om-type-headline);
    font-weight: 700;
  }

  .track {
    grid-area: track;
    min-width: 0;
  }

  .load {
    grid-area: load;
  }

  .cover {
    grid-area: cover;
    display: flex;
  }

  .face {
    display: inline-flex;
    align-items: center;
    gap: var(--om-inset-large);
  }

  /* A drag over the window marks the deck it would land on with the deck's hue, inside the edge. */
  .dropping {
    box-shadow: inset 0 0 0 var(--om-focus-border-width) var(--hue);
  }

  .mirrored .track {
    text-align: right;
  }

  .key {
    grid-area: key;
  }

  .bpm {
    grid-area: bpm;
  }

  .time {
    grid-area: time;
  }

  .bar {
    grid-area: bar;
  }

  .title,
  .artist {
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .title {
    color: var(--om-text-primary);
    font-size: var(--om-density-deck-title-size);
    font-weight: 500;
  }

  /* An empty deck's words step back. */
  .empty {
    color: var(--om-text-muted);
    font-weight: 400;
  }

  .artist {
    color: var(--om-text-muted);
    font-size: var(--om-type-body);
  }

  /* Why a load failed, in place of the artist until it times out. */
  .note {
    color: var(--om-warning);
  }

  .stat {
    text-align: right;
  }

  .mirrored .stat {
    text-align: left;
  }

  /* The label and numeral tiers' own line heights, so the pair keeps inside the row at 125% text. */
  .label {
    display: block;
    color: var(--om-text-muted);
    font-size: var(--om-type-label);
    font-weight: 500;
    line-height: 1.2;
    text-transform: uppercase;
  }

  .stat b {
    display: block;
    color: var(--om-readout);
    margin-top: var(--om-inset-small);
    font-size: var(--om-type-numeral-large);
    font-weight: 400;
    line-height: 1;
  }

  /* Room for 999.4, so the column does not shift as bars change. */
  .bar b {
    min-width: 5ch;
  }

  /* Room for -mm:ss.t, so the column does not shift as minutes change. */
  .time b {
    min-width: 8ch;
  }
</style>
