<script lang="ts">
  import { broadcastToggle, type BroadcastBarState } from '../ipc';
  import type { Header } from './header.svelte';

  interface Props {
    bar: BroadcastBarState;
    header: Header;
  }

  let { bar, header }: Props = $props();

  const on = $derived(bar.live || bar.connecting);
  // A failed sender is only cleared by a press; the next press goes live again.
  const name = $derived(on ? 'Stop broadcasting' : bar.failed ? 'Clear the broadcast error' : 'Go live');
  const hint = $derived(bar.error !== '' ? bar.error : on ? `${name}: ${bar.detail}` : name);
  const said = $derived(bar.live ? 'On air' : bar.reconnecting ? 'Broadcast connection lost, reconnecting' : bar.connecting ? 'Connecting to the broadcast server' : bar.error !== '' ? `Broadcast: ${bar.error}` : '');
</script>

<!-- The ring of the dot fills while on air, amber while connecting. Red stays for recording. -->
<button
  type="button"
  class="broadcast"
  class:live={bar.live}
  class:connecting={bar.connecting}
  class:failed={bar.failed || (!on && bar.error !== '')}
  aria-label={name}
  aria-pressed={on}
  title={hint}
  data-control="broadcast.toggle"
  onclick={() => void header.press(broadcastToggle)}
>
  <span class="dot" aria-hidden="true"></span>
  <span class="label" class:num={bar.live}>{bar.label}</span>
</button>
<!-- Said when it changes, not on every tick of the clock. -->
<span class="sr" role="status">{said}</span>

<style>
  .broadcast {
    display: flex;
    flex: none;
    align-items: center;
    gap: var(--om-density-space-1);
    min-height: var(--om-min-pointer-target);
    padding: 0 var(--om-density-space-2);
    border: var(--om-border-width) solid var(--om-border-strong);
    border-radius: var(--om-control-radius);
    background: var(--om-surface-raised);
    color: var(--om-text-primary);
    font-family: var(--om-font-body);
    font-size: var(--om-type-label);
    font-weight: 500;
    cursor: pointer;
  }

  .broadcast:hover {
    background: var(--om-surface-hover);
  }

  .broadcast:active {
    background: var(--om-well);
  }

  .broadcast:focus-visible {
    outline: none;
    box-shadow: var(--om-focus-ring);
  }

  .live {
    border-color: var(--om-text-primary);
  }

  .connecting {
    border-color: var(--om-meter-mid);
  }

  /* The dot is the same size as the Record button's. */
  .dot {
    flex: none;
    width: 10px;
    height: 10px;
    border: var(--om-border-width) solid var(--om-text-secondary);
    border-radius: 50%;
  }

  .live .dot {
    border-color: var(--om-text-primary);
    background: var(--om-text-primary);
  }

  .connecting .dot {
    border-color: var(--om-meter-mid);
  }

  .failed .label {
    color: var(--om-meter-high);
  }

  .num {
    font-family: var(--om-font-mono);
    font-size: var(--om-type-numeral);
  }

  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
