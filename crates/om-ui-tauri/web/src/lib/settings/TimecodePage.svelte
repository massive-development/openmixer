<script lang="ts">
  import { onMount } from 'svelte';
  import { timecodeChange, timecodeSettings, timecodeStatus, type TimecodeChange, type TimecodePage } from '../ipc';
  import { singleFlight } from './video';
  import './shared.css';

  const STATUS_MS = 250;

  let page: TimecodePage | null = $state(null);
  let error = $state('');
  // Bumped on a refused edit, so the controls show the stored values again.
  let refusals = $state(0);

  async function change(c: TimecodeChange): Promise<void> {
    try {
      page = await timecodeChange(c);
      error = '';
    } catch (e) {
      error = String(e);
      page = await timecodeSettings().catch(() => page);
      refusals += 1;
    }
  }

  const poll = singleFlight(async () => {
    if (document.hidden || !page) return;
    const status = await timecodeStatus();
    if (page) page.status = status;
  });

  onMount(() => {
    timecodeSettings().then(
      (p) => (page = p),
      (e: unknown) => (error = String(e)),
    );
    const timer = setInterval(() => void poll(), STATUS_MS);
    return () => clearInterval(timer);
  });
</script>

{#if page}
  {#key refusals}
    <form class="s-stack" onsubmit={(e) => e.preventDefault()}>
      <p class="s-note">Timecode cues lighting and video desks. It is not a safety system: pyro, flame and laser rigs need their own operator and interlocks.</p>

      <p class="clock" aria-live="off">
        <span class="time">{page.status.time || '--:--:--:--'}</span>
        <span class="s-title">
          {page.status.lead === null ? 'No deck followed' : `Deck ${page.status.lead} · ${page.status.running ? 'running' : 'stopped'}`}
        </span>
      </p>

      <label class="field">
        <span class="s-title">Frame rate</span>
        <select class="s-field" value={page.rate} onchange={(e) => void change({ field: 'rate', value: e.currentTarget.value as TimecodePage['rate'] })}>
          {#each page.rates as r (r)}<option value={r}>{r === '29.97df' ? '29.97 drop frame' : r} fps</option>{/each}
        </select>
      </label>
      <label class="field">
        <span class="s-title">Follow</span>
        <select class="s-field" value={page.lead} onchange={(e) => void change({ field: 'lead', value: Number(e.currentTarget.value) })}>
          <option value={0}>The deck being heard</option>
          {#each page.decks as d (d.deck)}<option value={d.deck}>Deck {d.deck} only</option>{/each}
        </select>
      </label>

      <label class="s-check">
        <input type="checkbox" checked={page.mtcEnabled} onchange={(e) => void change({ field: 'mtcEnable', value: e.currentTarget.checked })} />
        <span>Send MIDI timecode (MTC)</span>
      </label>
      <label class="field">
        <span class="s-title">MIDI output</span>
        <select class="s-field" value={page.midiPort} onchange={(e) => void change({ field: 'midiPort', value: e.currentTarget.value })}>
          <option value="">None</option>
          {#each page.ports as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
          {#if page.midiPort && !page.ports.some((p) => p.id === page?.midiPort)}<option value={page.midiPort}>{page.midiPort} (not connected)</option>{/if}
        </select>
      </label>
      {#if page.mtcEnabled && page.status.mtcError}<p class="s-error" role="alert">{page.status.mtcError}</p>{/if}

      <label class="s-check">
        <input type="checkbox" checked={page.ltcEnabled} onchange={(e) => void change({ field: 'ltcEnable', value: e.currentTarget.checked })} />
        <span>Send linear timecode (LTC) as audio</span>
      </label>
      <label class="field">
        <span class="s-title">LTC output channel</span>
        <select class="s-field" value={page.ltcChannel} onchange={(e) => void change({ field: 'ltcChannel', value: Number(e.currentTarget.value) })}>
          <option value={0}>None</option>
          {#each { length: Math.max(page.maxLtcChannel, page.ltcChannel) } as _, i (i)}<option value={i + 1}>Channel {i + 1}</option>{/each}
        </select>
      </label>
      <label class="field">
        <span class="s-title">LTC level ({page.ltcLevel}%)</span>
        <input type="range" min="0" max="100" value={page.ltcLevel} onchange={(e) => void change({ field: 'ltcLevel', value: Number(e.currentTarget.value) })} />
      </label>
      {#if page.status.ltcProblem}<p class="s-error" role="alert">{page.status.ltcProblem}</p>{/if}

      <fieldset class="s-stack">
        <legend class="s-title">Offset of the loaded track, in seconds</legend>
        {#each page.decks as d (d.deck)}
          <label class="field">
            <span class="track">Deck {d.deck} · {d.title || 'no library track'}</span>
            <input
              class="s-field"
              type="number"
              step="0.01"
              min={-page.maxOffsetSeconds}
              max={page.maxOffsetSeconds}
              value={d.offsetSeconds}
              disabled={!d.title}
              onchange={(e) => void change({ field: 'offset', deck: d.deck, value: Number(e.currentTarget.value) })}
            />
          </label>
        {/each}
      </fieldset>
      {#if error}<p class="s-error" role="alert">{error}</p>{/if}
    </form>
  {/key}
{:else if error}
  <p class="s-error" role="alert">{error}</p>
{:else}
  <p class="s-note">Loading timecode settings…</p>
{/if}

<style>
  .field {
    display: grid;
    grid-template-columns: 180px minmax(0, 1fr);
    align-items: center;
    gap: var(--om-gap);
  }

  .clock {
    display: flex;
    align-items: baseline;
    gap: var(--om-gap);
    margin: 0;
  }

  .time {
    font-size: var(--om-type-numeral);
    font-variant-numeric: tabular-nums;
    color: var(--om-text-primary);
  }

  input[type='range'] {
    accent-color: var(--om-text-secondary);
  }

  .track {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--om-text-secondary);
    font-size: var(--om-type-label);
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
