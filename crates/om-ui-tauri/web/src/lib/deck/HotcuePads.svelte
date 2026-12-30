<script lang="ts">
  import { hotcueName } from '../a11y';
  import Button from '../controls/Button.svelte';
  import { formatTime } from '../format';
  import Icon from '../icons/Icon.svelte';
  import { control, type Controls, type DeckInfo, type StripInk } from '../ipc';
  import { hotcueKeys, hotcueMetaFor, hotcueTint } from './pads';

  interface Props {
    deck: number;
    controls: Controls;
    info: DeckInfo | null;
    ink: StripInk | null;
    /** An empty deck's pads are disabled. */
    loaded: boolean;
  }

  let { deck, controls, info, ink, loaded }: Props = $props();

  const pads = $derived(hotcueKeys(controls, deck));

  // Seconds into the track of pad `n`'s cue; null while the pad is empty.
  function cueAt(n: number): number | null {
    const frame = info?.hotcues[n] ?? null;
    return frame === null || !info || !(info.sampleRate > 0) ? null : frame / info.sampleRate;
  }

  function send(key: string): void {
    control(key, 1).catch((error: unknown) => console.error(`openmixer: ${key}`, error));
  }

  // A click sets an empty pad or jumps to a set one; Shift, Alt or Ctrl clears it (GPUI's pads).
  function press(n: number, event: MouseEvent): void {
    const pad = pads[n];
    send(event.shiftKey || event.altKey || event.ctrlKey ? pad.clear : pad.set);
  }

  // Delete or Backspace clears the focused pad, for hands that are on the keys.
  function onKeyDown(n: number, event: KeyboardEvent): void {
    if (event.key !== 'Delete' && event.key !== 'Backspace') return;
    event.preventDefault();
    send(pads[n].clear);
  }

  function hint(label: string, cue: number | null, name: string): string {
    const named = name ? ` "${name}"` : '';
    if (cue === null) return `Set hot cue ${label}${named} at the playhead`;
    return `Jump to hot cue ${label}${named}. Shift-click or Delete clears it`;
  }
</script>

<div class="pads" role="group" aria-label="Hot cues">
  {#each pads as pad, n (pad.set)}
    {@const cue = cueAt(n)}
    {@const meta = hotcueMetaFor(info, n, cue !== null)}
    {@const name = meta?.label ?? ''}
    {@const tint = cue === null ? null : hotcueTint(meta?.colour, ink?.cues[n] ?? null)}
    <Button
      on={cue !== null}
      tint={tint}
      disabled={!loaded}
      label={hotcueName(deck, pad.label, cue, name)}
      title={hint(pad.label, cue, name)}
      control={pad.set}
      onpress={(e) => press(n, e)}
      onkeydown={(e) => onKeyDown(n, e)}
    >
      <span class="pad">
        <!-- The flag marks a pad that holds a cue, so a set pad does not rest on its colour. -->
        <span class="top">
          <span class="head">
            <span class="n num">{pad.label}</span>
            {#if name}<span class="name" title={name}>{name}</span>{/if}
          </span>
          {#if cue !== null}<Icon name="cue" />{/if}
        </span>
        <span class="t num">{cue === null ? '' : formatTime(cue)}</span>
      </span>
    </Button>
  {/each}
</div>

<style>
  .pads {
    display: grid;
    grid-template-columns: repeat(4, minmax(0, 1fr));
    grid-auto-rows: minmax(var(--om-min-target), 1fr);
    gap: var(--om-inner-gap);
    min-height: 0;
  }

  .pads :global(.btn) {
    height: 100%;
    padding: var(--om-inset-large);
  }

  .pad {
    display: flex;
    flex-direction: column;
    justify-content: space-between;
    align-items: stretch;
    height: 100%;
    text-align: left;
  }

  .top {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--om-inset-small);
    min-width: 0;
  }

  /* The number and stored name share the top line; a long name cuts with an ellipsis. */
  .head {
    display: flex;
    align-items: baseline;
    gap: var(--om-inset-small);
    flex: 1;
    min-width: 0;
  }

  .n {
    flex: none;
    font-size: var(--om-type-numeral);
    font-weight: 700;
  }

  .name {
    min-width: 0;
    overflow: hidden;
    color: inherit;
    font-size: var(--om-type-label);
    font-weight: 500;
    white-space: nowrap;
    text-overflow: ellipsis;
    text-transform: none;
  }

  .t {
    color: var(--om-text-secondary);
    font-size: var(--om-type-numeral);
  }

  @media (max-height: 899px) {
    .pads {
      grid-auto-rows: minmax(var(--om-min-pointer-target), 1fr);
      gap: var(--om-inset-large);
    }

    .pads :global(.btn) {
      padding-block: 0;
    }
  }
</style>
