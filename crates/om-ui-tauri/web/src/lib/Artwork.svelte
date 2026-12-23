<script lang="ts">
  import { artworks } from './artworkCache.svelte';

  interface Props {
    /** The library track whose cover to show; null for an empty deck or no track yet. */
    trackId: number | null;
    /** The image's alt text (from `artworkAlt`). */
    alt: string;
    /** A 40 px deck-header square or a small library-row thumbnail. */
    variant?: 'deck' | 'row';
  }

  let { trackId, alt, variant = 'row' }: Props = $props();

  const image = $derived(trackId === null ? null : (artworks.images[trackId] ?? null));

  $effect(() => {
    const id = trackId;
    if (id === null) return;
    artworks.acquire(id);
    return () => artworks.release(id);
  });
</script>

<!-- An empty cover keeps a token-coloured tile as its placeholder, hidden from assistive tech. -->
<span class="art {variant}" aria-hidden={image === null ? 'true' : undefined}>
  {#if image}
    <img src={image.url} {alt} draggable="false" />
  {/if}
</span>

<style>
  .art {
    display: grid;
    flex: none;
    place-items: center;
    box-sizing: border-box;
    overflow: hidden;
    border: var(--om-border-width) solid var(--om-border);
    border-radius: var(--om-control-radius);
    background: var(--om-well);
  }

  .art.deck {
    width: var(--om-deck-row-height);
    height: var(--om-deck-row-height);
  }

  .art.row {
    width: calc(var(--om-density-row-height) - var(--om-density-space-2) * 2);
    height: calc(var(--om-density-row-height) - var(--om-density-space-2) * 2);
  }

  .art img {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: cover;
  }
</style>
