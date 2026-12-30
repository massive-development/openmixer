<script lang="ts">
  import { controlName } from '../a11y';
  import Button from '../controls/Button.svelte';
  import { control, type Controls } from '../ipc';
  import type { DeckFrame } from '../packet';

  interface Props {
    deck: number;
    controls: Controls;
    frame: DeckFrame | undefined;
  }

  let { deck, controls, frame }: Props = $props();

  const loaded = $derived(frame?.loaded ?? false);
  // Short faces: five share the panel's width. `title` carries the full name. Key lock and snapping
  // are deck settings that outlast a track, so an empty deck takes them too.
  const modes = $derived(
    [
      { name: 'keylock', face: 'Key lock', on: frame?.keylock ?? false, needsTrack: false },
      { name: 'quantize', face: 'Snap', on: frame?.quantize ?? false, needsTrack: false },
      { name: 'slip', face: 'Slip', on: frame?.slip ?? false, needsTrack: true },
      { name: 'reverse', face: 'Rev', on: frame?.reverse ?? false, needsTrack: true },
      { name: 'leader', face: 'Lead', on: frame?.leader ?? false, needsTrack: true },
    ]
      .map((mode) => ({ ...mode, key: `deck${deck}.${mode.name}` }))
      .filter((mode) => Object.hasOwn(controls, mode.key)),
  );

  // A toggle sends the opposite of what the engine reports.
  function toggle(key: string, on: boolean): void {
    control(key, on ? 0 : 1).catch((error: unknown) => console.error(`openmixer: ${key}`, error));
  }
</script>

<div class="modes" role="group" aria-label="Deck modes">
  {#each modes as mode (mode.key)}
    <Button
      on={mode.on}
      pressed={mode.on}
      tint="var(--om-accent-{deck})"
      disabled={mode.needsTrack && !loaded}
      label={controlName(mode.key, controls[mode.key].label)}
      title={controls[mode.key].label}
      control={mode.key}
      onpress={() => toggle(mode.key, mode.on)}
    >
      <span class="face">{mode.face}</span>
    </Button>
  {/each}
</div>

<style>
  .modes {
    display: grid;
    grid-auto-flow: column;
    grid-auto-columns: minmax(0, auto);
    gap: var(--om-inset-large);
  }

  .face {
    white-space: nowrap;
  }
</style>
