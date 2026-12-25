<script lang="ts">
  import { untrack } from 'svelte';
  import type { Choice } from './devices';
  import { filterTargets, groupTargets, pickTarget } from './targets';
  import './shared.css';

  interface Props {
    targets: Choice[];
    value: string;
    /** Names the list for screen readers. */
    label: string;
    disabled?: boolean;
    /** Enter in the search box acts on the chosen target. */
    onpick?: (id: string) => void;
  }
  let { targets, value = $bindable(), label, disabled = false, onpick }: Props = $props();

  let query = $state('');
  const shown = $derived(filterTargets(targets, query));

  // A search that hides the chosen target moves the choice to the first one shown.
  $effect(() => {
    const next = pickTarget(shown, untrack(() => value));
    if (next !== untrack(() => value)) value = next;
  });

  function keys(event: KeyboardEvent): void {
    if (event.key === 'Enter' && value && !disabled) {
      event.preventDefault();
      onpick?.(value);
    } else if (event.key === 'Escape' && query) {
      // Escape clears the search first and only then reaches the window.
      event.preventDefault();
      event.stopPropagation();
      query = '';
    }
  }
</script>

<div class="picker">
  <input class="s-field" type="search" aria-label="Search: {label}" placeholder="Search controls" bind:value={query} onkeydown={keys} {disabled} />
  <select class="s-field" aria-label={label} bind:value {disabled}>
    {#each groupTargets(shown) as group (group.name)}
      <optgroup label={group.name}>
        {#each group.targets as t (t.id)}<option value={t.id}>{t.label}</option>{/each}
      </optgroup>
    {/each}
  </select>
  <span class="s-note" role="status">{shown.length === 0 ? 'No control matches' : `${shown.length} controls`}</span>
</div>

<style>
  .picker {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--om-inner-gap);
    min-width: 0;
  }
</style>
