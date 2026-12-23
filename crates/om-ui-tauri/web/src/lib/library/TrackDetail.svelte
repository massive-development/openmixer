<script lang="ts">
  import Artwork from '../Artwork.svelte';
  import { artworkAlt } from '../artwork';
  import { bpmLabel, dateLabel, keyLabel, ratingStars } from './history';
  import type { TrackDetail as Detail } from './ipc';
  import { clock } from './rows';

  interface Props {
    detail: Detail | null;
  }

  let { detail }: Props = $props();
</script>

<section class="detail" aria-label="Track details">
  <h2 class="heading">Track details</h2>
  {#if detail}
    {@const stars = ratingStars(detail.rating)}
    <div class="top">
      <Artwork trackId={detail.trackId} alt={artworkAlt(detail.title)} variant="deck" />
      <div class="names">
        <p class="title" title={detail.title}>{detail.title}</p>
        <p class="artist" title={detail.artist}>{detail.artist || '—'}</p>
      </div>
    </div>
    <dl class="fields">
      <dt>Album</dt><dd title={detail.album}>{detail.album || '—'}</dd>
      <dt>Genre</dt><dd>{detail.genre || '—'}{#if detail.year > 0} · {detail.year}{/if}</dd>
      <dt>BPM</dt><dd class="num">{bpmLabel(detail.bpm)}</dd>
      <dt>Key</dt><dd>{keyLabel(detail.camelot, detail.key)}</dd>
      <dt>Length</dt><dd class="num">{clock(detail.durationSec)}</dd>
      <dt>Rating</dt>
      <dd><span class="stars" role="img" aria-label={stars.label}>{stars.glyph}</span></dd>
      <dt>Plays</dt><dd class="num">{detail.playCount}</dd>
      <dt>Last played</dt><dd>{dateLabel(detail.lastPlayedMs)}</dd>
      <dt>Added</dt><dd>{dateLabel(detail.dateAddedMs)}</dd>
      {#if detail.comment}
        <dt>Comment</dt><dd class="wrap">{detail.comment}</dd>
      {/if}
    </dl>
    <p class="path" title={detail.path}>{detail.path}</p>
  {:else}
    <p class="empty">Select a track to see its details.</p>
  {/if}
</section>

<style>
  .detail {
    display: flex;
    flex-direction: column;
    gap: var(--om-density-space-1);
    min-width: 0;
    min-height: 0;
    padding: var(--om-density-space-1) var(--om-inner-gap);
    overflow: hidden auto;
    border-left: var(--om-border-width) solid var(--om-border);
    background: var(--om-surface-raised);
  }

  .heading {
    margin: 0;
    color: var(--om-text-muted);
    font-family: var(--om-font-display);
    font-size: var(--om-type-label);
    font-weight: 700;
    text-transform: uppercase;
  }

  .top {
    display: flex;
    align-items: center;
    gap: var(--om-inner-gap);
    min-width: 0;
  }

  .names {
    min-width: 0;
  }

  .title,
  .artist {
    margin: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .title {
    color: var(--om-text-primary);
    font-size: var(--om-type-body);
  }

  .artist {
    color: var(--om-text-secondary);
    font-size: var(--om-type-label);
  }

  .fields {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    column-gap: var(--om-density-space-2);
    row-gap: var(--om-density-space-1);
    margin: 0;
    font-size: var(--om-type-label);
  }

  dt {
    color: var(--om-text-muted);
  }

  dd {
    margin: 0;
    min-width: 0;
    overflow: hidden;
    color: var(--om-text-primary);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  dd.wrap {
    white-space: normal;
    overflow-wrap: anywhere;
  }

  .num {
    font-family: var(--om-font-mono);
    font-variant-numeric: tabular-nums;
  }

  .stars {
    color: var(--om-text-secondary);
  }

  .path {
    margin: 0;
    overflow: hidden;
    color: var(--om-text-muted);
    font-size: var(--om-type-label);
    text-overflow: ellipsis;
    white-space: nowrap;
    direction: rtl;
    text-align: left;
    unicode-bidi: plaintext;
    -webkit-user-select: text;
    user-select: text;
  }

  .empty {
    margin: 0;
    color: var(--om-text-muted);
    font-size: var(--om-type-label);
  }
</style>
