<script lang="ts">
  import { untrack } from 'svelte';
  import type { Controls, FxRack } from '../ipc';
  import { rackOrder } from './fx';
  import FxPanel from './FxPanel.svelte';

  interface Props {
    racks: FxRack[];
    controls: Controls;
    /** Changes with every snapshot. */
    stamp: number;
  }

  let { racks, controls, stamp }: Props = $props();

  // Racks come by event, but a knob counts snapshots to end its hold: taking them on the
  // snapshot's beat keeps an event from being counted as one and flicking the knob back.
  const shown = $derived.by(() => {
    void stamp;
    return untrack(() => rackOrder(racks));
  });
</script>

<div class="strip" class:three={shown.length === 3} style:--racks={shown.length}>
  {#each shown as rack (rack.channel)}
    <FxPanel {rack} {controls} {stamp} />
  {/each}
</div>

<style>
  /* More racks than fit keep their width and scroll sideways. */
  .strip {
    display: grid;
    grid-template-columns: repeat(var(--racks), minmax(max-content, 1fr));
    gap: var(--om-border-width);
    overflow-x: auto;
    background: var(--om-border);
  }

  /* Two channels: each rack stands under its deck and the master under the mixer. */
  .three {
    grid-template-columns: subgrid;
    grid-column: 1 / -1;
  }

  .three > :global(:nth-child(2)) {
    grid-column: span 2;
  }
</style>
