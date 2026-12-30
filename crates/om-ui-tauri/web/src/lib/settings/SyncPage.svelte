<script lang="ts">
  import { Refusals } from './refusals.svelte';
  import { onMount } from 'svelte';
  import { syncChange, syncSettings, type SyncChange, type SyncPage } from '../ipc';
  import './shared.css';

  let page: SyncPage | null = $state(null);
  let error: string | null = $state(null);
  let busy = $state(false);
  const refusals = new Refusals();
  const noteOf = (p: SyncPage): string => p.modes.find((m) => m.id === p.mode)?.note ?? '';

  async function change(c: SyncChange): Promise<void> {
    busy = true;
    try {
      page = await syncChange(c);
      error = null;
    } catch (e) {
      error = String(e);
      page = await syncSettings().catch(() => page);
      refusals.add();
    } finally {
      busy = false;
    }
  }

  onMount(() => {
    syncSettings().then(
      (p) => (page = p),
      (e: unknown) => (error = String(e)),
    );
  });
</script>

{#if page}
  {#key refusals.count}
  <form class="s-stack" onsubmit={(e) => e.preventDefault()} aria-busy={busy}>
    <label class="mode">
      <span class="s-title">Lock to the leader</span>
      <select class="s-field" value={page.mode} disabled={busy} onchange={(e) => void change({ field: 'mode', value: e.currentTarget.value })}>
        {#each page.modes as m (m.id)}<option value={m.id}>{m.label}</option>{/each}
      </select>
    </label>
    <p class="s-note" aria-live="polite">{noteOf(page)}</p>
    <fieldset class="s-stack">
      <legend class="s-title">Keep sync on</legend>
      {#each page.keep as k (k.id)}
        <label class="s-check">
          <input type="checkbox" checked={k.on} disabled={busy} onchange={(e) => void change({ field: 'keep', value: { id: k.id, on: e.currentTarget.checked } })} />
          <span>{k.label}</span>
        </label>
      {/each}
    </fieldset>
    {#if error}<p class="s-error" role="alert">{error}</p>{/if}
  </form>
  {/key}
{:else if error}
  <p class="s-error" role="alert">{error}</p>
{:else}
  <p class="s-note">Loading sync settings…</p>
{/if}

<style>
  .mode {
    display: grid;
    grid-template-columns: 180px minmax(0, 1fr);
    align-items: center;
    gap: var(--om-gap);
  }

  fieldset {
    margin: 0;
    padding: 0;
    border: 0;
  }

  legend {
    padding: 0 0 var(--om-inner-gap);
  }
</style>
