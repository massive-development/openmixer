<script lang="ts">
  import { Refusals } from './refusals.svelte';
  import { onMount } from 'svelte';
  import { dmxChange, dmxSettings, dmxStatus, type DmxChange, type DmxPage, type Fixture } from '../ipc';
  import { serialQueue, typedWhole } from './lighting';
  import { FOLLOWS, nextFixture, outputText, PROFILES, PROTOCOLS } from './outputs';
  import { singleFlight } from './video';
  import './shared.css';
  import './outputs.css';

  const STATUS_MS = 1000;

  let page: DmxPage | null = $state(null);
  let error = $state('');
  const refusals = new Refusals();

  function refuse(why: string): void {
    error = why;
    refusals.add();
  }
  // Counts edits, so a status read that started before one cannot undo its reply.
  let edits = 0;
  const queue = serialQueue();

  function send(change: DmxChange): void {
    edits += 1;
    void queue(async () => {
      try {
        page = await dmxChange(change);
        error = '';
      } catch (e) {
        page = await dmxSettings().catch(() => page);
        refuse(String(e));
      }
    });
  }

  function whole(field: 'priority', text: string, min: number, max: number): void {
    const value = typedWhole(text, min, max);
    if (value === null) refuse(`Enter a whole number from ${min} to ${max}.`);
    else send({ field, value });
  }

  function patch(index: number, key: 'universe' | 'address' | 'count', text: string): void {
    const value = typedWhole(text, 1, 65535);
    if (value === null) refuse('Enter a whole number of 1 or more.');
    else edit(index, { [key]: value });
  }

  function edit(index: number, part: Partial<Fixture>): void {
    if (!page) return;
    send({ field: 'fixtures', value: page.fixtures.map((f, i) => (i === index ? { ...f, ...part } : f)) });
  }

  const poll = singleFlight(async () => {
    if (document.hidden || !page) return;
    const before = edits;
    try {
      const status = await dmxStatus();
      if (before === edits) page.status = status;
    } catch (e) {
      error = String(e);
    }
  });

  onMount(() => {
    dmxSettings().then(
      (p) => (page = p),
      (e: unknown) => (error = String(e)),
    );
    const timer = setInterval(() => void poll(), STATUS_MS);
    return () => clearInterval(timer);
  });
</script>

{#snippet slider(field: 'fps' | 'brightness' | 'sensitivity' | 'maxFlashes', label: string, value: number, min: number, max: number, unit: string)}
  <label class="o-field">
    <span class="s-title">{label}: {value}{unit}</span>
    <input type="range" {min} {max} {value} onchange={(e) => send({ field, value: Number(e.currentTarget.value) })} />
  </label>
{/snippet}

{#if page}
  {#key refusals.count}
  {@const limits = page.limits}
  <div class="s-stack">
    <div class="o-head">
      <p class="o-state" role="status">{outputText(page.status, 'packets')}</p>
      <label class="s-check">
        <input type="checkbox" checked={page.enabled} onchange={(e) => send({ field: 'enable', value: e.currentTarget.checked })} />
        <span>Send DMX</span>
      </label>
    </div>
    <p class="s-note">Lights follow the master level and spectrum, the beat, and the colour of the decks on air.</p>
    {#if page.status.error !== null}<p class="s-error" role="alert">{page.status.error}</p>{/if}
    {#if error !== ''}<p class="s-error" role="alert">{error}</p>{/if}

    <div class="o-fields">
      <label class="o-field">
        <span class="s-title">Protocol</span>
        <select class="s-field" value={page.protocol} onchange={(e) => send({ field: 'protocol', value: e.currentTarget.value as DmxPage['protocol'] })}>
          {#each PROTOCOLS as p (p.id)}<option value={p.id}>{p.label}</option>{/each}
        </select>
      </label>
      <label class="o-field">
        <span class="s-title">Node address</span>
        <input class="s-field" type="text" spellcheck="false" autocomplete="off" placeholder="such as 2.0.0.10" value={page.host} onchange={(e) => send({ field: 'host', value: e.currentTarget.value })} />
      </label>
      {#if page.protocol === 'sacn'}
        <label class="o-field">
          <span class="s-title">Priority (0 to {limits.maxPriority})</span>
          <input class="s-field" type="text" inputmode="numeric" value={page.priority} onchange={(e) => whole('priority', e.currentTarget.value, 0, limits.maxPriority)} />
        </label>
        <label class="s-check">
          <input type="checkbox" checked={page.multicast} onchange={(e) => send({ field: 'multicast', value: e.currentTarget.checked })} />
          <span>Multicast (no address needed)</span>
        </label>
      {/if}
    </div>

    <div class="o-fields">
      {@render slider('brightness', 'Brightness', page.brightness, 0, 255, '')}
      {@render slider('sensitivity', 'Sensitivity', page.sensitivity, limits.minSensitivity, limits.maxSensitivity, '%')}
      {@render slider('fps', 'Frames a second', page.fps, limits.minFps, limits.maxFps, '')}
      <label class="s-check">
        <input type="checkbox" checked={page.autoGain} onchange={(e) => send({ field: 'autoGain', value: e.currentTarget.checked })} />
        <span>Automatic gain</span>
      </label>
    </div>

    <h3 class="o-title">Flashing</h3>
    <div class="o-wide">
      {@render slider('maxFlashes', 'Maximum flashes per second', page.maxFlashes, limits.minFlashes, limits.maxFlashes, '')}
    </div>
    <p class="s-note">Flashing light can trigger seizures in people with photosensitive epilepsy; 3 is the usual guideline. This limits what OpenMixer sends, not a fixture's own strobe or programs.</p>

    <h3 class="o-title">Deck colours</h3>
    <div class="o-fields">
      {#each page.deckColors as colour, index (index)}
        <label class="o-field">
          <span class="s-title">Deck {'ABCD'[index]}</span>
          <input type="color" value={colour} onchange={(e) => send({ field: 'deckColor', index, value: e.currentTarget.value })} />
        </label>
      {/each}
    </div>

    <h3 class="o-title">Fixture patch</h3>
    <div class="patch" role="table" aria-label="Fixture patch">
      <div class="row head" role="row">
        {#each ['Universe', 'Address', 'Count', 'Fixture', 'Follows', ''] as name, i (i)}<span role="columnheader">{name}</span>{/each}
      </div>
      {#each page.fixtures as fixture, index (index)}
        <div class="row" role="row">
          <input class="s-field" type="text" inputmode="numeric" aria-label="Universe of row {index + 1}" value={fixture.universe} onchange={(e) => patch(index, 'universe', e.currentTarget.value)} />
          <input class="s-field" type="text" inputmode="numeric" aria-label="Address of row {index + 1}" value={fixture.address} onchange={(e) => patch(index, 'address', e.currentTarget.value)} />
          <input class="s-field" type="text" inputmode="numeric" aria-label="Count of row {index + 1}" value={fixture.count} onchange={(e) => patch(index, 'count', e.currentTarget.value)} />
          <select class="s-field" aria-label="Fixture of row {index + 1}" value={fixture.profile} onchange={(e) => edit(index, { profile: e.currentTarget.value as Fixture['profile'] })}>
            {#each PROFILES as p (p.id)}<option value={p.id}>{p.label}</option>{/each}
          </select>
          <select class="s-field" aria-label="Row {index + 1} follows" value={fixture.follow} onchange={(e) => edit(index, { follow: e.currentTarget.value as Fixture['follow'] })}>
            {#each FOLLOWS as f (f.id)}<option value={f.id}>{f.label}</option>{/each}
          </select>
          <button type="button" class="s-btn" aria-label="Remove row {index + 1}" onclick={() => page && send({ field: 'fixtures', value: page.fixtures.filter((_, i) => i !== index) })}>Remove</button>
        </div>
      {/each}
      {#if page.fixtures.length === 0}<p class="s-note">No fixtures: nothing is sent.</p>{/if}
    </div>
    <div>
      <button type="button" class="s-btn" disabled={page.fixtures.length >= limits.maxFixtures} onclick={() => page && send({ field: 'fixtures', value: [...page.fixtures, nextFixture(page.fixtures, limits.maxUniverse)] })}>Add fixtures</button>
    </div>
    <p class="s-note">Universes count from 1; Art-Net port-address 0 is universe 1. Use a trusted lighting network: neither protocol has a password.</p>
  </div>
  {/key}
{:else if error !== ''}
  <p class="s-error" role="alert">{error}</p>
{:else}
  <p class="s-note">Loading DMX settings…</p>
{/if}

<style>
  .patch {
    display: flex;
    flex-direction: column;
    gap: var(--om-inner-gap);
    overflow-x: auto;
  }

  .row {
    display: grid;
    grid-template-columns: repeat(3, minmax(7ch, 1fr)) repeat(2, minmax(12ch, 2fr)) auto;
    gap: var(--om-inner-gap);
    align-items: center;
  }

  .row .s-field {
    width: 100%;
    box-sizing: border-box;
  }

  .row.head {
    color: var(--om-text-muted);
    font-size: var(--om-type-label);
  }

  /* The last column has no heading; keep it as wide as the buttons under it. */
  .row.head span:last-child {
    min-width: 8ch;
  }
</style>
