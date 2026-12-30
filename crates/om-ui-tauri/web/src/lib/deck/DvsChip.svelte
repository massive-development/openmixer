<script lang="ts">
  import { controlName, deckName } from '../a11y';
  import Button from '../controls/Button.svelte';
  import { control, type Controls, type DvsStatus } from '../ipc';
  import { chipState } from '../settings/dvs';

  interface Props {
    deck: number;
    controls: Controls;
    status: DvsStatus;
    mirrored?: boolean;
  }

  let { deck, controls, status, mirrored = false }: Props = $props();

  const KEY = 'dvs.mode';
  const state = $derived(chipState(status));
  const spec = $derived(controls[KEY]);

  function choose(value: number): void {
    control(KEY, value).catch((error: unknown) => console.error(`openmixer: ${KEY}`, error));
  }
</script>

<!-- The turntable on this deck: what it reads, and the switch a DJ reaches for mid-mix. -->
<div class="dvs" class:mirrored class:warn={state.warn} class:good={state.good} role="group" aria-label="Turntable on {deckName(deck)}">
  <span class="name">Vinyl</span>
  <span class="state" role="status" title={status.error || undefined}>{state.text}</span>
  {#if spec}
    <div class="modes" role="group" aria-label={controlName(KEY, spec.label)}>
      {#each spec.options as option (option.value)}
        {@const chosen = status.modeValue === option.value}
        <Button
          on={chosen}
          pressed={chosen}
          tint="var(--om-accent-{deck})"
          title={option.hint}
          control="{KEY}.{option.value}"
          onpress={() => choose(option.value)}
        >
          {option.label}
        </Button>
      {/each}
    </div>
  {/if}
</div>

<style>
  .dvs {
    display: flex;
    align-items: center;
    gap: var(--om-inner-gap);
    min-width: 0;
    padding: var(--om-inset-small) var(--om-inset-small) var(--om-inset-small) var(--om-inner-gap);
    border: var(--om-border-width) solid var(--om-border-strong);
    border-radius: var(--om-control-radius);
    background: var(--om-surface-raised);
    font-size: var(--om-type-label);
    text-transform: uppercase;
  }

  .mirrored {
    flex-direction: row-reverse;
    padding: var(--om-inset-small) var(--om-inner-gap) var(--om-inset-small) var(--om-inset-small);
  }

  .warn {
    border-color: var(--om-warning);
  }

  .name {
    color: var(--om-text-muted);
    font-weight: 500;
  }

  .state {
    flex: 1;
    overflow: hidden;
    color: var(--om-text-secondary);
    font-weight: 600;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .mirrored .state {
    text-align: right;
  }

  .good .state {
    color: var(--om-text-primary);
  }

  .warn .state {
    color: var(--om-warning);
  }

  .modes {
    display: flex;
    flex: none;
    gap: var(--om-inset-small);
  }

  /* One compact line beside the drawer tabs. */
  @media (max-height: 899px) {
    .dvs,
    .mirrored {
      gap: var(--om-inset-small);
      padding: 0 var(--om-inset-small);
    }

    .name {
      display: none;
    }

    .modes :global(.btn) {
      padding-inline: var(--om-inset-small);
    }
  }
</style>
