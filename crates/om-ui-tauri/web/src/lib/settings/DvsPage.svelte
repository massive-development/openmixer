<script lang="ts">
  import { onMount } from 'svelte';
  import { letter } from '../a11y';
  import { dvsChange, dvsDevices, dvsSettings, dvsStatus, type DvsChange, type DvsPage, type DvsStatus } from '../ipc';
  import { deviceChoices, DVS_MODES, modeNote, speedText, stateText, vinylTime } from './dvs';
  import './shared.css';

  /** Status reads per second while the page is open. */
  const POLL_MS = 250;

  let page: DvsPage | null = $state(null);
  let status: DvsStatus | null = $state(null);
  let devices: string[] = $state([]);
  // Minutes as typed; applied on Enter or when the field loses focus.
  let minutes = $state('');
  let error: string | null = $state(null);
  let busy = $state(false);
  let polling = false;

  function show(p: DvsPage): void {
    page = p;
    minutes = String(Number((p.vinylLengthSeconds / 60).toFixed(2)));
  }

  async function change(c: DvsChange): Promise<void> {
    busy = true;
    try {
      show(await dvsChange(c));
      error = null;
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  function applyLength(): void {
    if (!page) return;
    const value = Math.round(Number(minutes) * 60);
    if (minutes.trim() === '' || !Number.isFinite(value) || value < 0) {
      error = 'Enter the record length in minutes.';
      return;
    }
    if (value !== page.vinylLengthSeconds) void change({ field: 'vinylLengthSeconds', value });
  }

  async function poll(): Promise<void> {
    if (polling || busy || document.hidden) return;
    polling = true;
    try {
      status = await dvsStatus();
      // A controller can switch DVS or its mode while the page is open.
      if (page && (status.enabled !== page.enabled || status.mode !== page.mode)) show(await dvsSettings());
    } catch (e) {
      error = String(e);
    } finally {
      polling = false;
    }
  }

  function refreshDevices(): void {
    dvsDevices().then(
      (d) => (devices = d),
      (e: unknown) => (error = String(e)),
    );
  }

  onMount(() => {
    dvsSettings().then(show, (e: unknown) => (error = String(e)));
    refreshDevices();
    void poll();
    const timer = setInterval(() => void poll(), POLL_MS);
    return () => clearInterval(timer);
  });
</script>

{#if page}
  <form class="s-stack" onsubmit={(e) => e.preventDefault()} aria-busy={busy}>
    <label class="s-check">
      <input type="checkbox" checked={page.enabled} disabled={busy} onchange={(e) => void change({ field: 'enabled', value: e.currentTarget.checked })} />
      <span>Control a deck with timecode vinyl</span>
    </label>
    <label class="row">
      <span class="s-title">Mode</span>
      <select class="s-field" value={page.mode} disabled={busy} aria-describedby="dvs-mode-note" onchange={(e) => void change({ field: 'mode', value: e.currentTarget.value })}>
        {#each DVS_MODES as m (m.id)}<option value={m.id}>{m.label}</option>{/each}
      </select>
    </label>
    <p class="s-note" id="dvs-mode-note">{modeNote(page.mode)}</p>
    <label class="row">
      <span class="s-title">Deck</span>
      <select class="s-field" value={page.deck} disabled={busy} onchange={(e) => void change({ field: 'deck', value: Number(e.currentTarget.value) })}>
        {#each { length: page.decks } as _, i (i)}<option value={i}>Deck {letter(i)}</option>{/each}
        {#if page.deck >= page.decks}<option value={page.deck}>Deck {letter(page.deck)} (not shown)</option>{/if}
      </select>
    </label>
    <div class="row">
      <label class="s-title" for="dvs-input">Input device</label>
      <span class="s-row">
        <select id="dvs-input" class="s-field grow" value={page.inputDevice} disabled={busy} onchange={(e) => void change({ field: 'inputDevice', value: e.currentTarget.value })}>
          {#each deviceChoices(devices, page.inputDevice) as c (c.value)}<option value={c.value}>{c.label}</option>{/each}
        </select>
        <button type="button" class="s-btn" onclick={refreshDevices}>Refresh</button>
      </span>
    </div>
    <label class="row">
      <span class="s-title">Record length (minutes)</span>
      <input
        class="s-field"
        type="text"
        inputmode="decimal"
        bind:value={minutes}
        readonly={busy}
        onblur={applyLength}
        onkeydown={(e) => e.key === 'Enter' && applyLength()}
      />
    </label>
    <p class="s-note">Reads OpenMixer timecode only; other makers' timecode records are not recognised.</p>
    {#if error}<p class="s-error" role="alert">{error}</p>{/if}
  </form>

  {#if status}
    <section class="s-stack status" aria-label="Turntable signal">
      <p class="s-title">Turntable signal</p>
      <p class="headline" class:locked={status.locked} role="status">{stateText(status)}</p>
      <dl>
        <dt>Position</dt>
        <dd>{status.locked ? vinylTime(status.positionSeconds) : '—'}</dd>
        <dt>Remaining</dt>
        <dd>{status.locked ? vinylTime(status.remainingSeconds) : '—'}</dd>
        <dt>Speed</dt>
        <dd>{status.inputDevice !== '' ? speedText(status.speed) : '—'}</dd>
        <dt>Listening to</dt>
        <dd>{status.inputDevice || '—'}</dd>
      </dl>
      {#if status.error}<p class="s-error">No input: {status.error}.</p>{/if}
      {#if status.issues.length > 0}
        <ul aria-label="What to fix">
          {#each status.issues as issue (issue.code)}<li>{issue.hint}</li>{/each}
        </ul>
      {/if}
    </section>
  {/if}
{:else if error}
  <p class="s-error" role="alert">{error}</p>
{:else}
  <p class="s-note">Loading turntable settings…</p>
{/if}

<style>
  .row {
    display: grid;
    grid-template-columns: 180px minmax(0, 1fr);
    align-items: center;
    gap: var(--om-gap);
  }

  .grow {
    flex: 1;
  }

  .status {
    margin-top: var(--om-gap);
    padding-top: var(--om-gap);
    border-top: 1px solid var(--om-border);
  }

  .headline {
    margin: 0;
    font-size: var(--om-type-body);
    color: var(--om-text-secondary);
  }

  .headline.locked {
    color: var(--om-text-primary);
    font-weight: 600;
  }

  dl {
    display: grid;
    grid-template-columns: 180px minmax(0, 1fr);
    gap: var(--om-density-space-1) var(--om-gap);
    margin: 0;
    font-size: var(--om-type-label);
  }

  dt {
    color: var(--om-text-secondary);
  }

  dd {
    margin: 0;
    color: var(--om-text-primary);
    font-variant-numeric: tabular-nums;
  }

  ul {
    margin: 0;
    padding-left: var(--om-gap);
    color: var(--om-warning);
    font-size: var(--om-type-label);
  }
</style>
