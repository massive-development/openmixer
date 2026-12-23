<script lang="ts">
  import type { AudioBarState } from '../ipc';

  interface Props {
    bar: AudioBarState;
  }

  let { bar }: Props = $props();
</script>

<!-- Output latency and dropouts. Quiet while all is well; the words say what is wrong, the colour
     only draws the eye to them. -->
<span class="latency" class:alert={bar.alert} title={bar.detail} data-control="header.latency">{bar.label}</span>

<style>
  .latency {
    flex: none;
    margin: 0 var(--om-gap);
    color: var(--om-text-muted);
    font-family: var(--om-font-mono);
    font-size: var(--om-type-numeral);
    /* The label keeps its two spaces between the figures. */
    white-space: pre;
  }

  .alert {
    color: var(--om-warning);
  }
</style>
