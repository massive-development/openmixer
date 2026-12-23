<script lang="ts">
  import Artwork from '../Artwork.svelte';
  import { artworkAlt } from '../artwork';
  import Button from '../controls/Button.svelte';
  import type { Drag } from './dragger.svelte';
  import { bpmLabel, HISTORY_EMPTY, historySummary, keyLabel, LoadGate, playedLabel } from './history';
  import type { HistoryEntry, HistoryView } from './ipc';
  import { clock, deckLetter } from './rows';

  interface Props {
    history: HistoryView;
    drag: Drag;
    /** A search is pending or in flight: load/paging actions wait so rows stay stable. */
    busy?: boolean;
    onload: (trackId: number) => void;
    onolder: () => void;
    onnewer: () => void;
  }

  let { history, drag, busy = false, onload, onolder, onnewer }: Props = $props();

  const entries = $derived(history.entries);
  const summary = $derived(
    history.error ? 'History unavailable' : historySummary(history.total, entries.length, history.offset),
  );
  const gate = new LoadGate();
  const paged = $derived(history.offset > 0 || history.offset + entries.length < history.total);

  function load(entry: HistoryEntry): void {
    if (busy) return;
    if (gate.allow(entry.trackId)) onload(entry.trackId);
  }

  function press(event: PointerEvent, entry: HistoryEntry, row: number): void {
    if (busy) return;
    if (event.target instanceof Element && event.target.closest('button')) return;
    drag.press(event, { kind: 'track', trackId: entry.trackId, row, label: entry.title });
  }

  function doubleClick(event: MouseEvent, entry: HistoryEntry): void {
    if (busy || drag.justDragged()) return;
    // A double-click on the Load button is the button's own click; the gate also stops a second load.
    if (event.target instanceof Element && event.target.closest('button')) return;
    load(entry);
  }
</script>

<section class="history" aria-label="Recent plays" aria-busy={busy}>
  <div class="summary-row">
    <h2 class="summary" role="status">{summary}</h2>
    {#if !history.error}
      <span class="hint">Double-click a play, or drag it to a deck, to load it.</span>
    {/if}
  </div>
  {#if history.error}
    <p class="error" role="alert">Couldn't read play history: {history.error}</p>
  {:else if entries.length === 0}
    <p class="empty" role="status">{HISTORY_EMPTY}</p>
  {:else}
    <div class="table" role="table" aria-label="Recent plays" aria-rowcount={history.total} aria-colcount={8}>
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
          <!-- Double-click is a mouse shortcut; the Load button in the row is the keyboard path. -->
          <!-- svelte-ignore a11y_no_static_element_interactions, a11y_interactive_supports_focus -->
          <div
            class="row"
            class:broken={entry.error !== null}
            role="row"
            aria-rowindex={history.offset + row + 1}
            onpointerdown={(e) => press(e, entry, row)}
            ondblclick={(e) => doubleClick(e, entry)}
          >
            <div class="td num" role="cell">{playedLabel(entry.playedMs)}</div>
            <div class="td title" role="cell">
              <Artwork trackId={entry.trackId} alt={artworkAlt(entry.title)} variant="row" />
              {#if entry.onDeck !== null}
                <span class="mark" style:color="var(--om-accent-{entry.onDeck})">{deckLetter(entry.onDeck)}</span>
              {/if}
              <span class="text">{entry.title}</span>
              {#if entry.error}<span class="reason">{entry.error}</span>{/if}
            </div>
            <div class="td" role="cell"><span class="text">{entry.artist || '—'}</span></div>
            <div class="td numeric" role="cell">{bpmLabel(entry.bpm)}</div>
            <div class="td numeric" role="cell">{keyLabel(entry.camelot, entry.key)}</div>
            <div class="td numeric" role="cell">{clock(entry.durationSec)}</div>
            <div class="td numeric" role="cell">{entry.deck === null ? '—' : deckLetter(entry.deck)}</div>
            <div class="td action" role="cell">
              <Button
                disabled={busy}
                onpress={(e) => {
                  e.stopPropagation();
                  load(entry);
                }}
                label={entry.artist
                  ? `Load ${entry.title} by ${entry.artist} to deck`
                  : `Load ${entry.title} to deck`}
              >
                Load
              </Button>
            </div>
          </div>
        {/each}
      </div>
    </div>
    {#if paged}
      <div class="more">
        {#if history.offset > 0}
          <Button disabled={busy} onpress={onnewer}>Newer</Button>
        {/if}
        {#if history.offset + entries.length < history.total}
          <Button disabled={busy} onpress={onolder}>Older</Button>
        {/if}
        <span class="note">Page {Math.floor(history.offset / history.limit) + 1} of {Math.ceil(history.total / history.limit)}</span>
      </div>
    {/if}
  {/if}
</section>

<style>
  .history {
    display: grid;
    grid-template-rows: auto minmax(0, 1fr) auto;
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

  .empty,
  .error {
    margin: 0;
    padding: var(--om-gap) var(--om-inner-gap);
    color: var(--om-text-primary);
    font-size: var(--om-type-body);
  }

  .empty {
    color: var(--om-text-secondary);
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
    min-width: 0;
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

  .more {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: var(--om-gap);
    padding: var(--om-density-space-1) var(--om-inner-gap);
  }

  .note {
    color: var(--om-text-secondary);
    font-size: var(--om-type-label);
  }
</style>
