<script lang="ts">
  import { open } from '@tauri-apps/plugin-dialog';
  import { onDestroy, onMount } from 'svelte';
  import { failure } from './devices';
  import {
    canImport,
    importing,
    libraryPrefs,
    libraryPrefsChange,
    librarySources,
    librarySourcesChange,
    minutesOf,
    type LibraryPrefs,
    type LibraryPrefsChange,
    type LibrarySourcesChange,
  } from './library';
  import { Pager } from './pager.svelte';
  import './shared.css';

  // Scans and imports run on their own; this is how often the page looks at them.
  const POLL_MS = 500;

  const pager = new Pager(librarySources);
  const page = $derived(pager.page);
  const running = $derived(page !== null && importing(page.import));
  let prefs: LibraryPrefs | null = $state(null);
  // The interval as typed; it is applied on Enter or when the field loses focus.
  let typed = $state('');

  const change = (c: LibrarySourcesChange): Promise<void> => pager.send(() => librarySourcesChange(c));

  function showPrefs(p: LibraryPrefs): void {
    prefs = p;
    typed = String(p.scanIntervalMinutes);
  }

  async function changePrefs(c: LibraryPrefsChange): Promise<void> {
    try {
      showPrefs(await libraryPrefsChange(c));
    } catch (e) {
      pager.notice = failure(e);
    }
  }

  function applyInterval(): void {
    const minutes = minutesOf(typed);
    if (minutes === null) typed = String(prefs?.scanIntervalMinutes ?? '');
    else if (minutes !== prefs?.scanIntervalMinutes) void changePrefs({ field: 'scanIntervalMinutes', value: minutes });
  }

  /** Asks for a file or folder, then makes `edit` of it. */
  async function choose(directory: boolean, edit: (path: string) => LibrarySourcesChange): Promise<void> {
    try {
      const path = await open({ directory, multiple: false });
      if (typeof path === 'string') await change(edit(path));
    } catch (e) {
      pager.notice = failure(e);
    }
  }

  onMount(() => {
    pager.start(POLL_MS);
    libraryPrefs().then(showPrefs, (e: unknown) => (pager.notice = failure(e)));
  });
  onDestroy(() => pager.stop());
</script>

{#if page}
  <div class="s-stack page">
    <section class="s-stack" aria-label="Watch folders">
      <h3 class="s-title">Watch folders</h3>
      {#if page.available}
        <p class="s-note">Music in these folders is added to the library and analysed. Removing a folder here keeps its tracks and deletes no files.</p>
        {#if page.folders.length > 0}
          <ul class="folders">
            {#each page.folders as folder (folder)}
              <li>
                <span class="path" title={folder}>{folder}</span>
                <button type="button" class="s-btn" aria-label={`Remove ${folder}`} onclick={() => void change({ field: 'removeFolder', value: folder })}>Remove</button>
              </li>
            {/each}
          </ul>
        {:else}
          <p class="empty">No folders yet. Add a folder your music is in.</p>
        {/if}
        <div class="s-row">
          <button type="button" class="s-btn" onclick={() => void choose(true, (value) => ({ field: 'addFolder', value }))}>Add folder…</button>
          <button type="button" class="s-btn" disabled={page.scanning || page.folders.length === 0} onclick={() => void change({ field: 'rescan' })}>Scan now</button>
          <span class="s-note" role="status">{page.scanning ? 'Scanning…' : page.scan}</span>
        </div>
      {:else if page.inMemory}
        <p class="s-note">This library runs in memory, without a file, so watch folders, scanning and importing need a library stored in a file.</p>
      {:else}
        <p class="s-note">Watch folders and scanning are not available, but importing another program's library still is (below).</p>
      {/if}
      {#if prefs}
        <label class="s-check">
          <input type="checkbox" checked={prefs.scanOnStart} onchange={(e) => void changePrefs({ field: 'scanOnStart', value: e.currentTarget.checked })} />
          Scan when OpenMixer starts
        </label>
        <p class="s-note">This option applies the next time OpenMixer starts.</p>
        <label class="s-check">
          <input type="checkbox" checked={prefs.autoGain} onchange={(e) => void changePrefs({ field: 'autoGain', value: e.currentTarget.checked })} />
          Auto gain on track load
        </label>
        <p class="s-note">Trims each loaded track toward -14 LUFS without passing -1 dBTP, using its analysed loudness. Off by default.</p>
        <label class="s-check">
          Scan again every
          <input
            class="s-field minutes num"
            type="text"
            size={4}
            inputmode="numeric"
            bind:value={typed}
            onblur={applyInterval}
            onkeydown={(e) => e.key === 'Enter' && applyInterval()}
          />
          minutes (1 to <span class="num">{prefs.maxIntervalMinutes}</span>)
        </label>
      {/if}
    </section>

    <section class="s-stack" aria-label="Beat grids">
      <h3 class="s-title">Beat grids</h3>
      <p class="s-note">
        Tracks analysed by an earlier version can have a grid half a beat late. Re-analyse them all; saved cues and loops
        that sat on the old beats move with the grid.
      </p>
      <div class="s-row">
        <button type="button" class="s-btn" onclick={() => void change({ field: 'reanalyseGrids' })}>Re-analyse old beat grids</button>
      </div>
    </section>

    <section class="s-stack" aria-label="Import from another program">
      <h3 class="s-title">Import from another program</h3>
      <p class="s-note">
        Brings over tracks, cues, loops and playlists. The other program's files are only read, and what you already have in OpenMixer is kept.
      </p>
      {#if page.importers.length > 0}
        <p class="s-note">Reads: {page.importers.join(', ')}.</p>
      {/if}
      {#if page.inMemory}
        <p class="s-note">This library is not stored in a file, so importing another program's library is not available.</p>
      {/if}
      <div class="s-row">
        <button type="button" class="s-btn" disabled={running || !canImport(page)} onclick={() => void choose(false, (value) => ({ field: 'import', value }))}>Choose file…</button>
        <button type="button" class="s-btn" disabled={running || !canImport(page)} onclick={() => void choose(true, (value) => ({ field: 'import', value }))}>Choose folder…</button>
      </div>
      <p class="outcome" class:failed={page.import.state === 'failed'} role={page.import.state === 'failed' ? 'alert' : 'status'}>{page.import.line}</p>
      {#if page.import.problems.length > 0}
        <details>
          <summary>What did not come over</summary>
          <ul class="problems">
            {#each page.import.problems as problem, i (i)}<li>{problem}</li>{/each}
          </ul>
        </details>
      {/if}
    </section>
    {#if pager.notice}<p class="s-notice" class:error={pager.notice.error} role={pager.notice.error ? 'alert' : 'status'}>{pager.notice.text}</p>{/if}
  </div>
{:else if pager.notice}
  <p class="s-error" role="alert">{pager.notice.text}</p>
{:else}
  <p class="s-note">Loading library settings…</p>
{/if}

<style>
  .page {
    gap: calc(2 * var(--om-gap));
  }

  .folders,
  .problems {
    margin: 0;
    padding: 0;
    list-style: none;
    font-size: var(--om-type-label);
  }

  .folders {
    border: 1px solid var(--om-border);
    border-radius: var(--om-control-radius);
    background: var(--om-well);
  }

  .folders li {
    display: flex;
    align-items: center;
    gap: var(--om-gap);
    padding: var(--om-density-space-1) var(--om-inner-gap);
  }

  .folders li + li {
    border-top: 1px solid var(--om-border);
  }

  /* The end of a path tells folders apart, so a long one is cut at its start. */
  .path {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    direction: rtl;
    text-align: left;
    unicode-bidi: plaintext;
  }

  .empty,
  .outcome {
    margin: 0;
    font-size: var(--om-type-label);
    color: var(--om-text-primary);
  }

  .outcome.failed {
    color: var(--om-warning);
  }

  .minutes {
    text-align: right;
  }

  details {
    font-size: var(--om-type-label);
    color: var(--om-text-secondary);
  }

  summary {
    cursor: pointer;
  }

  .problems {
    padding-top: var(--om-inner-gap);
    overflow-wrap: anywhere;
  }
</style>
