<script lang="ts">
  import { onMount } from 'svelte';
  import { automixChooseNext, automixQueue, type AutomixQueue } from '../ipc';

  const POLL_MS = 1000;

  let queue: AutomixQueue | null = $state(null);
  let error: string | null = $state(null);

  async function poll(): Promise<void> {
    try {
      queue = await automixQueue();
      error = null;
    } catch (e) {
      error = String(e);
    }
  }

  async function choose(trackId: number | null): Promise<void> {
    try {
      await automixChooseNext(trackId);
      await poll();
    } catch (e) {
      error = String(e);
    }
  }

  onMount(() => {
    void poll();
    const timer = setInterval(() => void poll(), POLL_MS);
    return () => clearInterval(timer);
  });
</script>

<section aria-labelledby="queue-heading">
  <h3 id="queue-heading">Up next</h3>
  {#if queue}
    <p class="note">{queue.source}{queue.order ? ` · ${queue.order}` : ''}</p>
    {#if queue.upcoming.length}
      <ol>
        {#each queue.upcoming as track (track.trackId)}
          <li class:chosen={track.chosen}>
            <span class="track">
              <span class="title">{track.title}</span>
              <span class="detail">{track.detail}</span>
            </span>
            <button type="button" aria-label={`${track.chosen ? 'Undo the choice of' : 'Play next'}: ${track.title}`} onclick={() => void choose(track.chosen ? null : track.trackId)}>
              {track.chosen ? 'Chosen · undo' : 'Play next'}
            </button>
          </li>
        {/each}
      </ol>
    {:else}
      <p class="note">No track is ready to play.</p>
    {/if}
    {#each queue.notes as line, i (i)}<p class="note">{line}</p>{/each}
    {#if queue.skips.length}
      <h3>Skipped</h3>
      <ul>
        {#each queue.skips as line, i (i)}<li class="note">{line}</li>{/each}
      </ul>
    {/if}
  {/if}
  {#if error}<p class="note" role="alert">{error}</p>{/if}
</section>

<style>
  section {
    display: flex;
    flex-direction: column;
    gap: var(--om-inner-gap);
    margin-top: var(--om-gap);
    padding-top: var(--om-gap);
    border-top: 1px solid var(--om-border);
  }

  h3,
  p,
  ol,
  ul {
    margin: 0;
    padding: 0;
  }

  h3 {
    font-size: var(--om-type-label);
    color: var(--om-text-primary);
  }

  ol,
  ul {
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: var(--om-density-space-1);
  }

  ol li {
    display: flex;
    align-items: center;
    gap: var(--om-gap);
    padding: var(--om-density-space-1) var(--om-inner-gap);
    border: 1px solid var(--om-border);
    border-radius: var(--om-control-radius);
    background: var(--om-surface-raised);
  }

  li.chosen {
    border-color: var(--om-text-primary);
  }

  .track {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-width: 0;
  }

  .title,
  .detail {
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
  }

  .title {
    color: var(--om-text-primary);
    font-size: var(--om-type-label);
  }

  .detail,
  .note {
    color: var(--om-text-muted);
    font-size: var(--om-type-label);
  }

  button {
    padding: var(--om-density-space-1) var(--om-inner-gap);
    border: 1px solid var(--om-border-strong);
    border-radius: var(--om-control-radius);
    background: var(--om-surface-raised);
    color: var(--om-text-primary);
    font: inherit;
    font-size: var(--om-type-label);
  }

  button:focus-visible {
    outline: none;
    box-shadow: var(--om-focus-ring);
  }
</style>
