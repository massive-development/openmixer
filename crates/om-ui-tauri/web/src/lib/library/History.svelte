<script lang="ts">
  import Artwork from '../Artwork.svelte';
  import { artworkAlt } from '../artwork';
  import Button from '../controls/Button.svelte';
  import type { Drag } from './dragger.svelte';
  import { bpmLabel, HISTORY_EMPTY, historySummary, keyLabel, playedLabel } from './history';
  import type { HistoryEntry, HistoryView } from './ipc';
  import { clock, deckLetter } from './rows';

  interface Props {
    history: HistoryView;
    drag: Drag;
    onload: (trackId: number) => void;
  }

  let { history, drag, onload }: Props = $props();

  const entries = $derived(history.entries);
  const summary = $derived(historySummary(entries.length, history.limit));

  function press(event: PointerEvent, entry: HistoryEntry, row: number): void {
    if (event.target instanceof Element && event.target.closest('button')) return;
    drag.press(event, { kind: 'track', trackId: entry.trackId, row, label: entry.title });
  }

  function click(event: MouseEvent, entry: HistoryEntry): void {
    if (drag.justDragged()) return;
    // A double-click on the Load button must not load twice; the button's own click handles it.
    if (event.type === 'dblclick' && event.target instanceof Element && event.target.closest('button')) return;
    onload(entry.trackId);
  }

  function key(event: KeyboardEvent, trackId: number): void {
    if (event.target !== event.currentTarget) return;
    if (event.key !== 'Enter' && event.key !== ' ') return;
    event.preventDefault();
    onload(trackId);
  }
</script>

<section class="history" aria-label="Recent plays">
  <div class="summary-row">
    <h2 class="summary" role="status">{summary}</h2>
    <span class="hint">Double-click a play, or drag it to a deck, to load it.</span>
  </div>
  {#if entries.length === 0}
    <p class="empty" role="status">{HISTORY_EMPTY}</p>
  {:else}
    <div class="table" role="table" aria-label="Recent plays" aria-rowcount={entries.length}>
      <div class="head" role="row">
        <span class="th" role="columnheader">Played</span>
        <span class="th" role="columnheader">Title</span>
        <span class="th" role="columnheader">Artist</span>
        <span class="th numeric" role="columnheader">BPM</span>
        <span class="th numeric" role="columnheader">Key</span>
        <span class="th numeric" role="columnheader">Length</span>
        <span class="th numeric" role="columnheader">Deck</span>
        <span class="th action" role="columnheader">Load</span>
      </div>
      <div class="body" role="rowgroup">
        {#each entries as entry, row (entry.playId)}
          <!-- Keys are the row's own Enter/Space and the Load button's click. -->
          <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
          <div
            class="row"
            class:broken={entry.error !== null}
            role="row"
            tabindex="0"
            onpointerdown={(e) => press(e, entry, row)}
            ondblclick={(e) => click(e, entry)}
            onkeydown={(e) => key(e, entry.trackId)}
          >
            <div class="td num" role="gridcell">{playedLabel(entry.playedMs)}</div>
            <div class="td title" role="gridcell">
              <Artwork trackId={entry.trackId} alt={artworkAlt(entry.title)} variant="row" />
              {#if entry.onDeck !== null}
                <span class="mark" style:color="var(--om-accent-{entry.onDeck})">{deckLetter(entry.onDeck)}</span>
              {/if}
              <span class="text">{entry.title}</span>
              {#if entry.error}<span class="reason">{entry.error}</span>{/if}
            </div>
            <div class="td" role="gridcell"><span class="text">{entry.artist || '—'}</span></div>
            <div class="td numeric" role="gridcell">{bpmLabel(entry.bpm)}</div>
            <div class="td numeric" role="gridcell">{keyLabel(entry.camelot, entry.key)}</div>
            <div class="td numeric" role="gridcell">{clock(entry.durationSec)}</div>
            <div class="td numeric" role="gridcell">{entry.deck === null ? '—' : deckLetter(entry.deck)}</div>
            <div class="td action" role="gridcell">
              <Button onpress={(e) => { e.stopPropagation(); onload(entry.trackId); }} label={`Load ${entry.title} to deck`}>
                Load
              </Button>
            </div>
          </div>
        {/each}
      </div>
    </div>
  {/if}
</section>

<style>
  .history {
    display: grid;
    grid-template-rows: auto minmax(0, 1fr);
    min-width: 0;
    min-height: 0;
  }

  .summary-row {
    display: flex;
    align-items: center;
    gap: var(--om-gap);
    min-height: var(--om-density-control-height);
    min-width: 0;
  }

  .summary {
    margin: 0;
    color: var(--om-text-primary);
    font-family: var(--om-font-display);
    font-size: var(--om-type-body);
    font-weight: 700;
  }

  .hint {
    min-width: 0;
    overflow: hidden;
    color: var(--om-text-muted);
    font-size: var(--om-type-label);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .empty {
    margin: 0;
    padding: var(--om-gap) var(--om-inner-gap);
    color: var(--om-text-secondary);
    font-size: var(--om-type-body);
  }

  .table {
    display: grid;
    grid-template-rows: var(--om-density-control-height) minmax(0, 1fr);
    min-width: 0;
    min-height: 0;
    font-size: var(--om-type-body);
  }

  .head,
  .row {
    display: grid;
    grid-template-columns:
      minmax(0, 1.1fr) minmax(0, 2.6fr) minmax(0, 1.8fr) minmax(0, 0.6fr)
      minmax(0, 0.6fr) minmax(0, 0.7fr) minmax(0, 0.6fr) auto;
    align-items: center;
    gap: 0 var(--om-density-space-2);
  }

  .head {
    border-bottom: var(--om-border-width) solid var(--om-border);
    color: var(--om-text-muted);
    font-size: var(--om-type-label);
  }

  .th {
    min-width: 0;
    padding: 0 var(--om-inner-gap);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .body {
    overflow: hidden auto;
  }

  .row {
    min-height: var(--om-library-row-height);
    box-sizing: border-box;
    border-bottom: var(--om-border-width) solid var(--om-border);
    color: var(--om-text-primary);
    cursor: default;
  }

  .row:hover {
    background: var(--om-surface-hover);
  }

  /* A track that would not load: dashed edge and dimmed, never red. */
  .row.broken {
    border-bottom-style: dashed;
    color: var(--om-text-muted);
  }

  .td {
    display: flex;
    align-items: center;
    gap: var(--om-density-space-2);
    min-width: 0;
    padding: 0 var(--om-inner-gap);
    overflow: hidden;
    white-space: nowrap;
  }

  .num {
    font-family: var(--om-font-mono);
    font-variant-numeric: tabular-nums;
  }

  .numeric {
    justify-content: flex-end;
    text-align: right;
  }

  .action {
    justify-content: flex-end;
  }

  .text {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .mark {
    flex: none;
    font-family: var(--om-font-display);
    font-weight: 700;
  }

  .reason {
    flex: none;
    color: var(--om-text-secondary);
    font-size: var(--om-type-label);
  }
</style>
