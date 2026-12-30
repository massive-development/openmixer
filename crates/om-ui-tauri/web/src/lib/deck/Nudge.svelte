<script lang="ts">
  import { onDestroy } from 'svelte';
  import { controlName } from '../a11y';
  import Button from '../controls/Button.svelte';
  import { PressHold } from '../controls/held';
  import { control, type Controls } from '../ipc';

  interface Props {
    deck: number;
    controls: Controls;
    loaded: boolean;
  }

  let { deck, controls, loaded }: Props = $props();

  const sides = $derived(
    [
      { key: `deck${deck}.nudge.back`, face: '−' },
      { key: `deck${deck}.nudge.forward`, face: '+' },
    ].filter((side) => Object.hasOwn(controls, side.key)),
  );

  function send(key: string, value: number): void {
    control(key, value).catch((error: unknown) => console.error(`openmixer: ${key}`, error));
  }

  // The bend lasts while the button is down.
  const held = new PressHold<string>(
    (key) => send(key, 1),
    (key) => send(key, 0),
  );

  onDestroy(() => held.release());
</script>

<svelte:window onblur={() => held.release()} />

<div class="nudge" role="group" aria-label="Nudge">
  {#each sides as side (side.key)}
    <Button
      disabled={!loaded}
      label={controlName(side.key, controls[side.key].label)}
      title={controls[side.key].label}
      control={side.key}
      onhold={(down) => (down ? held.press(side.key) : held.release(side.key))}
    >
      <span class="num">{side.face}</span>
    </Button>
  {/each}
</div>

<style>
  .nudge {
    display: grid;
    grid-auto-flow: column;
    grid-auto-columns: minmax(0, 1fr);
    gap: var(--om-inset-small);
    width: 100%;
  }
</style>
