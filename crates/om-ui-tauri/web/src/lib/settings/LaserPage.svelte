<script lang="ts">
  import { Refusals } from './refusals.svelte';
  import { onMount } from 'svelte';
  import { laserChange, laserSettings, laserStatus, type LaserChange, type LaserPage } from '../ipc';
  import { singleFlight } from './video';
  import './shared.css';

  const STATUS_MS = 250;
  const PROTOCOLS = { idn: 'IDN (ILDA Digital Network)', etherDream: 'Ether Dream' } as const;
  const PATTERNS = { wave: 'Wave', circle: 'Circle', fan: 'Sweeping line' } as const;
  const PHASES = { disarmed: 'Disarmed', connecting: 'Connecting', armed: 'ARMED', fault: 'Disarmed by a fault' } as const;

  let page: LaserPage | null = $state(null);
  let error = $state('');
  let confirmed = $state(false);
  const refusals = new Refusals();
  const live = $derived.by(() => {
    const phase = (page as LaserPage | null)?.status.phase;
    return phase === 'armed' || phase === 'connecting';
  });

  async function change(c: LaserChange): Promise<void> {
    try {
      page = await laserChange(c);
      error = '';
    } catch (e) {
      error = String(e);
      page = await laserSettings().catch(() => page);
      refusals.add();
    }
  }

  const poll = singleFlight(async () => {
    if (document.hidden || !page || !page.enabled) return;
    const status = await laserStatus();
    if (page) page.status = status;
  });

  onMount(() => {
    laserSettings().then(
      (p) => (page = p),
      (e: unknown) => (error = String(e)),
    );
    const timer = setInterval(() => void poll(), STATUS_MS);
    return () => clearInterval(timer);
  });
</script>

{#if page}
  <form class="s-stack" onsubmit={(e) => e.preventDefault()}>
    <p class="s-notice error">
      A laser can blind. OpenMixer is not a safety system and meets no laser regulation. Use it only with a qualified operator, a hardware emergency stop and a beam path you have checked.
    </p>

    <label class="s-check">
      <input type="checkbox" checked={page.enabled} onchange={(e) => void change({ field: 'enable', value: e.currentTarget.checked })} />
      <span>Enable laser output</span>
    </label>

    {#if !page.enabled}
      <p class="s-note">Laser output is off. Turn it on to set up the projector and arm it.</p>
    {:else}
      <div class="arming" class:live>
        <span class="phase" role="status">{PHASES[page.status.phase]}</span>
        {#if live}
          <button type="button" class="s-btn on" onclick={() => void change({ field: 'disarm' })}>Disarm</button>
        {:else}
          <label class="s-check">
            <input type="checkbox" bind:checked={confirmed} />
            <span>The beam path is clear and I have the hardware stop</span>
          </label>
          <button
            type="button"
            class="s-btn"
            disabled={!confirmed || !page.host}
            onclick={() => {
              void change({ field: 'arm', confirmed });
              confirmed = false;
            }}>Arm</button
          >
        {/if}
      </div>
      {#if page.status.error}<p class="s-error" role="alert">{page.status.error}</p>{/if}

      {#key refusals.count}
        <label class="field">
          <span class="s-title">Protocol</span>
          <select class="s-field" value={page.protocol} onchange={(e) => void change({ field: 'protocol', value: e.currentTarget.value as LaserPage['protocol'] })}>
            {#each Object.entries(PROTOCOLS) as [id, label] (id)}<option value={id}>{label}</option>{/each}
          </select>
        </label>
        <label class="field">
          <span class="s-title">DAC address</span>
          <input class="s-field" type="text" placeholder="192.168.1.50" value={page.host} onchange={(e) => void change({ field: 'host', value: e.currentTarget.value })} />
        </label>
        <label class="field">
          <span class="s-title">Figure</span>
          <select class="s-field" value={page.pattern} onchange={(e) => void change({ field: 'pattern', value: e.currentTarget.value as LaserPage['pattern'] })}>
            {#each page.patterns as p (p)}<option value={p}>{PATTERNS[p]}</option>{/each}
          </select>
        </label>
        <label class="field">
          <span class="s-title">Colour</span>
          <input type="color" value={page.color} onchange={(e) => void change({ field: 'color', value: e.currentTarget.value })} />
        </label>
        <label class="field">
          <span class="s-title">Power limit ({page.brightness}%)</span>
          <input type="range" min="0" max="100" value={page.brightness} onchange={(e) => void change({ field: 'brightness', value: Number(e.currentTarget.value) })} />
        </label>
        <label class="field">
          <span class="s-title">Size ({page.size}%)</span>
          <input type="range" min="0" max="100" value={page.size} onchange={(e) => void change({ field: 'size', value: Number(e.currentTarget.value) })} />
        </label>
        <label class="field">
          <span class="s-title">Lowest beam ({page.minHeight}%)</span>
          <input type="range" min="-100" max="100" value={page.minHeight} onchange={(e) => void change({ field: 'minHeight', value: Number(e.currentTarget.value) })} />
        </label>
      {/key}
      <p class="s-note">Below {page.minVisibleSize}% Size some figures are too small to pass the safety check and stay dark.</p>
      <p class="s-note">Lowest beam 0% lights only the upper half of the field. Where that lands in the room depends on how the projector is mounted: check it.</p>
      <p class="s-note">While armed, raising Power limit or Size, or lowering Lowest beam, disarms. Tightening them applies at once.</p>
    {/if}
    {#if error}<p class="s-error" role="alert">{error}</p>{/if}
  </form>
{:else if error}
  <p class="s-error" role="alert">{error}</p>
{:else}
  <p class="s-note">Loading laser settings…</p>
{/if}

<style>
  .field {
    display: grid;
    grid-template-columns: 180px minmax(0, 1fr);
    align-items: center;
    gap: var(--om-gap);
  }

  .arming {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--om-gap);
    padding: var(--om-gap);
    border: 1px solid var(--om-border);
    border-radius: var(--om-control-radius);
    background: var(--om-surface-raised);
  }

  .arming.live {
    border-color: var(--om-warning);
  }

  .live .phase {
    color: var(--om-warning);
  }

  .phase {
    color: var(--om-text-primary);
  }

  input[type='color'] {
    justify-self: start;
  }
</style>
