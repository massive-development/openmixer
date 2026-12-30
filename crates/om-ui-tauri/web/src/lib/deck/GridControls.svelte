<script lang="ts">
  import Button from '../controls/Button.svelte';
  import { control, type Controls, type DeckInfo } from '../ipc';
  import { gridActions, lowConfidenceNote, meterSpec } from './gridControls';

  interface Props {
    deck: number;
    controls: Controls;
    info: DeckInfo | null;
    loaded: boolean;
  }

  let { deck, controls, info, loaded }: Props = $props();

  const actions = $derived(gridActions(controls, deck));
  const meter = $derived(meterSpec(controls, deck));
  const note = $derived(lowConfidenceNote(info));
  const hasGrid = $derived(info?.firstBeatFrame !== null && info?.firstBeatFrame !== undefined);

  function press(key: string): void {
    control(key, 1).catch((error: unknown) => console.error(`openmixer: ${key}`, error));
  }

  function setMeter(value: number): void {
    const spec = meter;
    if (!spec) return;
    control(spec.id, value).catch((error: unknown) => console.error(`openmixer: ${spec.id}`, error));
  }
</script>

{#if actions.length > 0 || meter}
  <div class="grid-controls" role="group" aria-label="Beat grid corrections">
    {#if actions.length > 0}
      <div class="actions">
        {#each actions as action (action.key)}
          <Button
            disabled={!loaded || !hasGrid}
            label={action.label}
            title={action.label}
            control={action.key}
            onpress={() => press(action.key)}
          >
            <span class="face">{action.face}</span>
          </Button>
        {/each}
      </div>
    {/if}
    {#if meter && meter.options.length > 0}
      <label class="meter">
        <span class="label">{meter.label || 'Meter'}</span>
        <select
          value={info?.beatsPerBar ?? meter.default}
          disabled={!loaded || !hasGrid}
          onchange={(event) => setMeter(Number(event.currentTarget.value))}
        >
          {#each meter.options as option (option.value)}
            <option value={option.value} title={option.hint}>{option.label}</option>
          {/each}
        </select>
      </label>
    {/if}
    {#if loaded && note}
      <span class="note" role="status" title={note}>{note}</span>
    {/if}
  </div>
{/if}

<style>
  .grid-controls {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--om-inner-gap);
    min-width: 0;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--om-inner-gap);
  }

  .face {
    white-space: nowrap;
  }

  .meter {
    display: inline-flex;
    align-items: center;
    gap: var(--om-inset-small);
    margin-left: auto;
  }

  .label {
    color: var(--om-text-muted);
    font-size: var(--om-type-label);
    font-weight: 500;
    text-transform: uppercase;
  }

  /* Native select chrome ignores the theme in WebKitGTK; draw the box and a chevron from tokens. */
  select {
    appearance: none;
    min-height: var(--om-min-pointer-target);
    padding: 0 28px 0 var(--om-inner-gap);
    border: var(--om-border-width) solid var(--om-border-strong);
    border-radius: var(--om-control-radius);
    background-color: var(--om-surface-raised);
    background-image: linear-gradient(45deg, transparent 50%, var(--om-text-secondary) 50%),
      linear-gradient(135deg, var(--om-text-secondary) 50%, transparent 50%);
    background-position:
      calc(100% - 14px) 50%,
      calc(100% - 9px) 50%;
    background-size:
      5px 5px,
      5px 5px;
    background-repeat: no-repeat;
    color: var(--om-text-primary);
    font-family: var(--om-font-body);
    font-size: var(--om-type-body);
  }

  select:disabled {
    opacity: 0.5;
  }

  select:focus-visible {
    outline: none;
    box-shadow: var(--om-focus-ring);
  }

  .note {
    color: var(--om-warning);
    font-size: var(--om-type-label);
    font-weight: 500;
    white-space: nowrap;
  }
</style>
