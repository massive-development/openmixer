<script lang="ts">
  import Button from '../controls/Button.svelte';
  import { loudnessReset, type LoudnessState } from '../ipc';
  import type { Header } from './header.svelte';

  interface Props {
    meter: LoudnessState;
    header: Header;
  }

  let { meter, header }: Props = $props();

  let open = $state(false);
  let toggle: HTMLButtonElement | undefined = $state();

  const flagged = $derived(meter.clipping || meter.warning !== '');

  // Closes only from inside the panel, so Escape elsewhere keeps its own meaning.
  function key(event: KeyboardEvent): void {
    if (!open || event.key !== 'Escape') return;
    event.stopPropagation();
    open = false;
    toggle?.focus();
  }
</script>

{#snippet bar(short: string, name: string, fill: number, value: string)}
  <div class="row">
    <span class="key" title={name}>{short}</span>
    <span class="track" aria-hidden="true"><span class="level" style:width="{fill * 100}%"></span></span>
    <span class="value num" aria-label="{name} {value} LUFS">{value}</span>
  </div>
{/snippet}

{#snippet stat(short: string, name: string, value: string, unit: string)}
  <div class="stat">
    <span class="key" title={name}>{short}</span>
    <span class="value num" aria-label="{name} {value} {unit}">{value}</span>
    <span class="unit">{unit}</span>
  </div>
{/snippet}

<!-- The panel stays open while the DJ works elsewhere: it is a meter to watch, not a menu. -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="loudness" onkeydown={key}>
  <button
    type="button"
    class="toggle"
    class:open
    bind:this={toggle}
    aria-expanded={open}
    aria-controls="loudness-panel"
    aria-label="Loudness meter"
    title="Loudness of the master (momentary, LUFS)"
    data-control="header.loudness"
    onclick={() => (open = !open)}
  >
    <span>LUFS</span>
    <span class="now num">{meter.momentary}</span>
    <span class="lamp" class:lit={flagged} aria-hidden="true"></span>
  </button>
  {#if open}
    <div class="panel" id="loudness-panel" role="group" aria-label="Loudness">
      <div class="head">
        <span class="title">Loudness</span>
        <Button
          label="Reset loudness"
          title="Start the integrated loudness, the range and the true peak again"
          control="header.loudness.reset"
          onpress={() => void header.press(loudnessReset)}>Reset</Button
        >
      </div>
      {@render bar('M', 'Momentary', meter.momentaryFill, meter.momentary)}
      {@render bar('S', 'Short-term', meter.shortTermFill, meter.shortTerm)}
      <div class="stats">
        {@render stat('I', 'Integrated', meter.integrated, 'LUFS')}
        {@render stat('LRA', 'Loudness range', meter.range, 'LU')}
        {@render stat('TP', 'True peak', meter.truePeak, 'dBTP')}
        {#if meter.clipping}<span class="over" role="status">OVER</span>{/if}
      </div>
      {#if meter.warning !== ''}<p class="warning" role="status">{meter.warning}</p>{/if}
    </div>
  {/if}
</div>

<style>
  .loudness {
    position: relative;
    flex: none;
    margin-right: var(--om-gap);
  }

  .toggle {
    display: flex;
    align-items: center;
    gap: var(--om-density-space-1);
    min-height: var(--om-min-pointer-target);
    padding: 0 var(--om-density-space-2);
    border: var(--om-border-width) solid var(--om-border-strong);
    border-radius: var(--om-control-radius);
    background: var(--om-surface-raised);
    color: var(--om-text-secondary);
    font-family: var(--om-font-body);
    font-size: var(--om-type-label);
    font-weight: 500;
    cursor: pointer;
  }

  .toggle:hover {
    background: var(--om-surface-hover);
  }

  .toggle.open {
    border-color: var(--om-text-muted);
    background: var(--om-surface-hover);
    color: var(--om-text-primary);
    box-shadow: inset 0 calc(-1 * var(--om-inset-small)) 0 currentColor;
  }

  .num {
    font-family: var(--om-font-mono);
    font-size: var(--om-type-numeral);
    color: var(--om-text-primary);
  }

  /* As wide as `-36.0`, so the bar beside it does not move with the level. */
  .now {
    min-width: 5ch;
    text-align: right;
  }

  .lamp {
    width: 8px;
    height: 8px;
    border: var(--om-border-width) solid var(--om-border-strong);
    border-radius: 50%;
  }

  .lamp.lit {
    border-color: var(--om-meter-high);
    background: var(--om-meter-high);
  }

  .panel {
    position: absolute;
    top: calc(100% + var(--om-density-space-2));
    right: 0;
    z-index: 8;
    display: grid;
    gap: var(--om-density-space-2);
    width: 260px;
    padding: var(--om-inner-gap);
    border: var(--om-border-width) solid var(--om-border-strong);
    border-radius: var(--om-control-radius);
    background: var(--om-popup);
    color: var(--om-text-primary);
    font-size: var(--om-type-label);
    box-shadow: 0 var(--om-shadow-offset-y) var(--om-shadow-blur) var(--om-shadow);
  }

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  .title {
    font-weight: 500;
  }

  .row {
    display: grid;
    grid-template-columns: 2ch 1fr 6ch;
    align-items: center;
    gap: var(--om-density-space-2);
  }

  .key,
  .unit {
    color: var(--om-text-muted);
  }

  .value {
    text-align: right;
  }

  .track {
    height: 8px;
    overflow: hidden;
    border-radius: var(--om-control-radius);
    background: var(--om-well);
  }

  /* One neutral colour: loudness has no single right value, so the bar does not judge it. */
  .level {
    display: block;
    height: 100%;
    background: var(--om-text-primary);
  }

  .stats {
    display: grid;
    gap: var(--om-density-space-1);
  }

  .stat {
    display: grid;
    grid-template-columns: 4ch 6ch auto;
    gap: var(--om-density-space-2);
  }

  .over {
    justify-self: start;
    padding: 0 var(--om-density-space-1);
    border-radius: var(--om-control-radius);
    background: var(--om-meter-high);
    color: var(--om-on-accent);
    font-weight: 500;
  }

  .warning {
    margin: 0;
    color: var(--om-warning);
  }
</style>
