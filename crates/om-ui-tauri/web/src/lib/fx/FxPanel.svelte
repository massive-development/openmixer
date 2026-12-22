<script module lang="ts">
  // The unit each rack last showed, kept while the strip is closed.
  const remembered = new Map<number | null, number>();
</script>

<script lang="ts">
  import { untrack } from 'svelte';
  import Button from '../controls/Button.svelte';
  import Knob from '../controls/Knob.svelte';
  import { control, type Controls, type FxRack } from '../ipc';
  import { onRight, partName, rackName, rackTint, startUnit, tempoLines } from './fx';

  interface Props {
    rack: FxRack;
    controls: Controls;
    stamp: number;
  }

  let { rack, controls, stamp }: Props = $props();

  let index = $state(untrack(() => remembered.get(rack.channel) ?? startUnit(rack)));
  const unit = $derived(rack.units[index]);
  const name = $derived(rackName(rack));
  const tint = $derived(rackTint(rack));
  const enableLabel = $derived(unit ? (controls[unit.enableKey]?.label ?? '') : '');

  function select(i: number): void {
    index = i;
    remembered.set(rack.channel, i);
  }

  function toggle(): void {
    if (!unit) return;
    const { enableKey, enabled } = unit;
    control(enableKey, enabled ? 0 : 1).catch((error: unknown) => console.error(`openmixer: ${enableKey}`, error));
  }
</script>

<div class="panel" class:mirrored={onRight(rack)} role="group" aria-label="{name} effects" style:--hue={tint}>
  <div class="row">
    <h2><i></i>{name}</h2>
    <div class="units" role="group" aria-label="{name} effect units">
      {#each rack.units as u, i (i)}
        <Button
          on={i === index}
          pressed={i === index}
          label="{name} {u.name}, {u.enabled ? 'running' : 'off'}"
          onpress={() => select(i)}
        >
          <span class="unit"><i class="lamp" class:running={u.enabled}></i>{u.name}</span>
        </Button>
      {/each}
    </div>
  </div>
  {#if unit}
    <div class="row">
      <Button
        on={unit.enabled}
        {tint}
        solid
        pressed={unit.enabled}
        label={partName(rack, unit, enableLabel)}
        control={unit.enableKey}
        onpress={toggle}
      >
        {enableLabel}
      </Button>
      <div class="knobs">
        <!-- Keyed by control, so a knob never carries a held value over to another unit. -->
        {#each unit.knobs as knob (knob.key)}
          {@const spec = controls[knob.key]}
          {#if spec}
            <Knob
              key={knob.key}
              {spec}
              value={knob.value}
              {stamp}
              label={spec.label}
              name={partName(rack, unit, spec.label)}
              mirrored={onRight(rack)}
            />
          {/if}
        {/each}
      </div>
      <span class="tempo num">{#each tempoLines(unit) as line (line)}<span>{line}</span>{/each}</span>
    </div>
  {/if}
</div>

<style>
  .panel {
    display: grid;
    align-content: center;
    gap: var(--om-inner-gap);
    min-width: 0;
    padding: var(--om-inner-gap) var(--om-gap);
    background: var(--om-surface);
  }

  .row {
    display: flex;
    align-items: center;
    gap: var(--om-gap);
    min-width: 0;
  }

  .mirrored .row {
    flex-direction: row-reverse;
  }

  h2 {
    display: flex;
    flex: none;
    align-items: center;
    gap: var(--om-density-space-2);
    margin: 0;
    color: var(--om-text-muted);
    font-size: var(--om-type-label);
    font-weight: 500;
    text-transform: uppercase;
  }

  .mirrored h2 {
    flex-direction: row-reverse;
  }

  h2 i {
    width: var(--om-mixer-accent-dot);
    height: var(--om-mixer-accent-dot);
    border-radius: 50%;
    background: var(--hue);
  }

  /* Wraps rather than hides: a unit out of sight could be running. */
  .units {
    display: flex;
    flex: 1;
    flex-wrap: wrap;
    gap: var(--om-density-space-1);
    min-width: 0;
  }

  .mirrored .units {
    justify-content: flex-end;
  }

  .unit {
    display: grid;
    justify-items: center;
    gap: var(--om-inset-small);
  }

  /* Tighter than a lone button: the built-in effects then fit one row under the mixer. */
  .units :global(.btn) {
    padding: 0 var(--om-density-space-2);
  }

  /* A bar over the name: an empty slot while the unit is off, the rack's colour while it runs. */
  .lamp {
    width: 100%;
    height: var(--om-inset-large);
    border-radius: var(--om-control-radius);
    background: var(--om-well);
  }

  .lamp.running {
    background: var(--hue);
  }

  .knobs {
    display: flex;
    flex: 1;
    flex-wrap: wrap;
    gap: var(--om-inner-gap) var(--om-gap);
    min-width: 0;
  }

  .mirrored .knobs {
    flex-direction: row-reverse;
  }

  .tempo {
    display: grid;
    flex: none;
    white-space: nowrap;
    color: var(--om-text-muted);
    font-size: var(--om-type-label);
  }
</style>
