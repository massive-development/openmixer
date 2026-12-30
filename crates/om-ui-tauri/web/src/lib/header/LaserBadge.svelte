<script lang="ts">
  import { laserDisarm } from '../ipc';
  import type { Header } from './header.svelte';

  let { header }: { header: Header } = $props();
</script>

<!-- Shown only while the laser is armed; one press stops it. Above the Settings scrim, so it can
     be reached from every page. -->
<button
  type="button"
  class="laser"
  title="The laser is armed. Press to disarm."
  data-control="laser.disarm"
  onclick={() => void header.press(laserDisarm)}
>
  <strong>Laser armed</strong>
  <span>Disarm</span>
</button>

<style>
  .laser {
    position: relative;
    z-index: 11;
    display: flex;
    flex: none;
    align-items: center;
    gap: var(--om-inner-gap);
    min-height: var(--om-min-pointer-target);
    margin-left: var(--om-gap);
    padding: 0 var(--om-inner-gap);
    border: var(--om-border-width) solid var(--om-warning);
    border-radius: var(--om-control-radius);
    background: var(--om-warning);
    color: var(--om-ground);
    font-family: var(--om-font-body);
    font-size: var(--om-type-label);
    font-weight: 700;
    text-transform: uppercase;
    white-space: nowrap;
    cursor: pointer;
  }

  span {
    padding: 0 var(--om-density-space-2);
    border-radius: var(--om-control-radius);
    background: var(--om-ground);
    color: var(--om-warning);
  }

  .laser:focus-visible {
    box-shadow: var(--om-focus-ring);
  }
</style>
