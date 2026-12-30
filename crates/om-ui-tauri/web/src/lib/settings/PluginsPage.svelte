<script lang="ts">
  import { onDestroy, onMount } from 'svelte';
  import { openPluginWindow, paramFraction, paramValue, pluginsChange, pluginsPage, failure, type PluginParam, type PluginsChange } from './devices';
  import { Pager } from './pager.svelte';
  import './shared.css';

  // Latency and values a plugin's own window changed follow within this many milliseconds.
  const POLL_MS = 1000;
  const SLIDER_STEPS = 1000;

  const pager = new Pager(pluginsPage);
  const page = $derived(pager.page);
  // The plugin whose generic parameter panel is open.
  let openParams: string | null = $state(null);
  // A slider being dragged shows its own value until it is let go.
  let dragging: Record<string, number> = $state({});

  const change = (c: PluginsChange): Promise<void> => pager.send(() => pluginsChange(c));
  const key = (id: string, param: string): string => `${id}\u0000${param}`;
  const shown = (id: string, p: PluginParam): number => dragging[key(id, p.id)] ?? p.value;
  const shownText = (id: string, p: PluginParam): string => {
    const value = dragging[key(id, p.id)];
    return value === undefined ? p.text : String(Number(value.toFixed(3)));
  };

  function release(id: string, p: PluginParam, value: number): void {
    const { [key(id, p.id)]: _, ...rest } = dragging;
    dragging = rest;
    void change({ field: 'setParam', value: { id, param: p.id, value } });
  }

  async function openWindow(id: string): Promise<void> {
    try {
      pager.notice = { text: await openPluginWindow(id), error: false };
    } catch (error) {
      pager.notice = failure(error);
    }
  }

  onMount(() => pager.start(POLL_MS));
  onDestroy(() => pager.stop());
</script>

{#if !page}
  <p class="s-note">Loading plugins…</p>
{:else if !page.available}
  <p class="s-note" role="status">Plugins are not available.</p>
{:else}
  <div class="s-stack" aria-busy={pager.busy}>
    {#if page.disabled}
      <p class="s-notice" role="status">Plugins are off for this run (--no-plugins). Nothing was loaded or changed.</p>
    {/if}

    <section class="s-stack" aria-label="Plugin slots">
      <h3 class="s-title">Slots</h3>
      <p class="s-note">A plugin in a slot processes that deck, or the master, inside OpenMixer. If a plugin crashes, the music stops; restart and bypass or remove it.</p>
      {#each page.slots as slot (slot.channel ?? 'master')}
        <div class="s-row plugin slot">
          <span class="slot-label">{slot.label}</span>
          <select
            class="s-field slot-pick"
            aria-label="{slot.label} plugin"
            disabled={page.disabled}
            value={slot.plugin ?? ''}
            onchange={(e) => void change({ field: 'setSlot', value: { channel: slot.channel, plugin: e.currentTarget.value || null } })}
          >
            <option value="">None (dry)</option>
            {#if slot.plugin && !page.slotChoices.some((c) => c.id === slot.plugin)}
              <option value={slot.plugin}>{slot.plugin} (not loaded)</option>
            {/if}
            {#each page.slotChoices as c (c.id)}
              <option value={c.id}>{c.label}</option>
            {/each}
          </select>
          {#if slot.plugin}
            <button
              type="button"
              class="s-btn"
              class:on={slot.bypass}
              aria-pressed={slot.bypass}
              disabled={page.disabled}
              onclick={() => void change({ field: 'slotBypass', value: { channel: slot.channel, bypass: !slot.bypass } })}
            >{slot.bypass ? 'Bypassed' : 'Bypass'}</button>
          {/if}
          {#if slot.cost}<span class="s-note cost">{slot.cost}</span>{/if}
        </div>
        {#if slot.problem}
          <p class="s-note problem" role="status">{slot.label}: {slot.problem}</p>
        {/if}
      {/each}
    </section>

    {#if page.errors.length > 0 || page.skipped.length > 0}
      <section class="s-stack" aria-label="Plugin problems">
        <h3 class="s-title">Problems ({page.errors.length + page.skipped.length})</h3>
        {#each page.errors as error (error)}
          <p class="s-note problem" role="status">{error}</p>
        {/each}
        {#each page.skipped as file (file)}
          <div class="s-row">
            <span class="name problem">{file}</span>
            <button type="button" class="s-btn" onclick={() => void change({ field: 'retrySkipped', value: file })}>Try again</button>
          </div>
          <p class="s-note">Skipped after it took OpenMixer down while loading. Try again once the file is fixed.</p>
        {/each}
      </section>
    {/if}

    <section class="s-stack" aria-label="Loaded plugins">
      <h3 class="s-title">Loaded plugins</h3>
      {#each page.loaded as plugin (plugin.id)}
        <div class="s-row plugin">
          <span class="name" title={plugin.id}>{plugin.name}</span>
          {#if plugin.fault}<span class="s-note num problem">{plugin.fault}</span>{/if}
          {#if plugin.cost}<span class="s-note num">{plugin.cost}</span>{/if}
          {#if plugin.latency}<span class="s-note num">{plugin.latency}</span>{/if}
          {#if plugin.hasWindow}
            <button type="button" class="s-btn" onclick={() => void openWindow(plugin.id)}>Window</button>
          {/if}
          <button
            type="button"
            class="s-btn"
            class:on={openParams === plugin.id}
            aria-expanded={openParams === plugin.id}
            onclick={() => (openParams = openParams === plugin.id ? null : plugin.id)}
          >Parameters</button>
          <button type="button" class="s-btn" onclick={() => void change({ field: 'unload', value: plugin.id })}>Unload</button>
        </div>
        {#if openParams === plugin.id}
          <div class="params" role="group" aria-label="{plugin.id} parameters">
            {#each plugin.params as p (p.id)}
              <label class="param">
                <span class="name">{p.name}</span>
                <input
                  type="range"
                  min="0"
                  max={SLIDER_STEPS}
                  value={Math.round(paramFraction({ ...p, value: shown(plugin.id, p) }) * SLIDER_STEPS)}
                  aria-valuetext={shownText(plugin.id, p)}
                  oninput={(e) => (dragging[key(plugin.id, p.id)] = paramValue(p, Number(e.currentTarget.value) / SLIDER_STEPS))}
                  onchange={(e) => release(plugin.id, p, paramValue(p, Number(e.currentTarget.value) / SLIDER_STEPS))}
                />
                <span class="value num">{shownText(plugin.id, p)}</span>
                <button type="button" class="s-btn" onclick={() => release(plugin.id, p, p.default)}>Reset</button>
              </label>
            {:else}
              <p class="s-note">This plugin has no parameters.</p>
            {/each}
          </div>
        {/if}
      {:else}
        <p class="s-note">No plugin is loaded.</p>
      {/each}
    </section>

    <section class="s-stack" aria-label="Built-in plugins">
      <h3 class="s-title">Built-in plugins</h3>
      {#each page.builtins as b (b.id)}
        <div class="s-row plugin">
          <span class="name">{b.label} ({b.id})</span>
          <button type="button" class="s-btn" onclick={() => void change({ field: 'loadBuiltin', value: b.id })}>Load</button>
        </div>
      {:else}
        <p class="s-note">No built-in plugin to load.</p>
      {/each}
    </section>

    <section class="s-stack" aria-label="Plugin folder">
      <h3 class="s-title">Folder</h3>
      <div class="s-row">
        <button type="button" class="s-btn" onclick={() => void change({ field: 'reload' })}>Reload the plugin folder</button>
      </div>
      <p class="s-note path">
        Plugin folder: {page.folder}. Shared-library (C ABI) plugins in it are loaded; any that fail are listed above with the reason.
        {page.themeCount} plugin theme(s) are in Appearance.
      </p>
      <p class="s-note">
        OpenMixer loads plugins in its own process. If a plugin crashes, the music stops until OpenMixer is started again;
        a file that took it down while loading is skipped on the next start and listed above.
      </p>
    </section>

    {#if page.clap}
      {@const clap = page.clap}
      <section class="s-stack" aria-label="CLAP plugins">
        <h3 class="s-title">CLAP plugins</h3>
        {#if clap.scan === 'unasked'}
          <p class="s-note">May OpenMixer scan the standard CLAP folders? Until you answer, only the plugin folder is scanned.</p>
        {/if}
        <div class="s-row">
          <button type="button" class="s-btn" class:on={clap.scan === 'allowed'} aria-pressed={clap.scan === 'allowed'} onclick={() => void change({ field: 'clapScan', value: clap.scan !== 'allowed' })}>
            Standard folders: {clap.scan === 'allowed' ? 'scanned' : 'not scanned'}
          </button>
          {#if !clap.warningAccepted}
            <button type="button" class="s-btn" onclick={() => void change({ field: 'clapAcceptWarning' })}>Accept the warning and load</button>
          {:else}
            <button type="button" class="s-btn" onclick={() => void change({ field: 'clapRevokeWarning' })}>Withdraw acceptance</button>
          {/if}
        </div>
        <p class="s-note">
          {clap.warningAccepted
            ? 'The in-process warning was accepted. Withdrawing it unloads the CLAP plugins until you accept again.'
            : 'A CLAP plugin runs its native code inside OpenMixer, so a crashing plugin stops the music. CLAP plugins are not loaded until you accept this warning.'}
        </p>
        <div class="s-list files">
          {#each clap.files as f (f)}<div class="file">{f}</div>{:else}<div class="s-note file">No .clap file found.</div>{/each}
        </div>
        {#if clap.standardFolders.length > 0}
          <p class="s-note path">Standard folders: {clap.standardFolders.join(', ')}</p>
        {/if}
      </section>
    {/if}

    {#if pager.notice}<p class="s-notice" class:error={pager.notice.error} role="status">{pager.notice.text}</p>{/if}
  </div>
{/if}

<style>
  h3 {
    font-weight: normal;
  }

  .slot-label {
    flex: 0 0 64px;
    font-size: var(--om-type-label);
    color: var(--om-text-secondary);
  }

  .slot-pick {
    flex: 1;
    min-width: 0;
  }

  .cost {
    flex: 0 0 auto;
  }

  .problem {
    color: var(--om-warning);
  }

  .plugin .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    font-size: var(--om-type-body);
    color: var(--om-text-primary);
  }

  .params {
    display: flex;
    flex-direction: column;
    gap: var(--om-density-space-1);
    padding: var(--om-inner-gap);
    border: 1px solid var(--om-border);
    border-radius: var(--om-control-radius);
  }

  .param {
    display: grid;
    grid-template-columns: minmax(80px, 1fr) minmax(120px, 2fr) 64px auto;
    align-items: center;
    gap: var(--om-inner-gap);
    font-size: var(--om-type-label);
    color: var(--om-text-secondary);
  }

  .value {
    text-align: center;
    color: var(--om-text-primary);
  }

  .path {
    overflow-wrap: anywhere;
  }

  .files {
    max-height: 90px;
    padding: var(--om-density-space-1) var(--om-inner-gap);
  }

  .file {
    overflow: hidden;
    text-overflow: ellipsis;
    font-size: var(--om-type-label);
    color: var(--om-text-secondary);
  }
</style>
