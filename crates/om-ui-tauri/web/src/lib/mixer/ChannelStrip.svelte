<script lang="ts">
  import { controlName, letter } from '../a11y';
  import Button from '../controls/Button.svelte';
  import Fader from '../controls/Fader.svelte';
  import Knob from '../controls/Knob.svelte';
  import Meter from '../controls/Meter.svelte';
  import Icon from '../icons/Icon.svelte';
  import { control, type Controls } from '../ipc';
  import type { MeterScale } from '../meter';
  import type { ChannelFrame } from '../packet';

  interface Props {
    channel: number;
    controls: Controls;
    frame: ChannelFrame | undefined;
    stamp: number;
    scale: MeterScale;
    /** Channel B mirrors channel A: knobs at the outer edge, meter by the master. */
    mirrored?: boolean;
  }

  let { channel, controls, frame, stamp, scale, mirrored = false }: Props = $props();

  /** The knob column top to bottom, as a hardware channel (`om_ui::widgets::mixer::KNOB_ORDER`). */
  const knobs = $derived([
    { key: `ch${channel}.trim`, value: frame?.trim ?? 0 },
    { key: `ch${channel}.eq.high`, value: frame?.eq[2] ?? 0 },
    { key: `ch${channel}.eq.mid`, value: frame?.eq[1] ?? 0 },
    { key: `ch${channel}.eq.low`, value: frame?.eq[0] ?? 0 },
    { key: `ch${channel}.filter`, value: frame?.filter ?? 0 },
  ]);
  const faderKey = $derived(`ch${channel}.fader`);
  const name = $derived(`Channel ${letter(channel)}`);
  const titleId = $derived(`mixer-ch${channel}`);
  const cueKey = $derived(`ch${channel}.pfl`);
  const cued = $derived(frame?.pfl ?? false);
  const sideKey = $derived(`ch${channel}.xfader`);

  // The snapshot says whether the cue is on; a press asks for the other state.
  function pressCue(): void {
    send(cueKey, cued ? 0 : 1);
  }

  function send(key: string, value: number): void {
    control(key, value).catch((error: unknown) => console.error(`openmixer: ${key}`, error));
  }
</script>

<div class="strip" class:mirrored role="group" aria-labelledby={titleId} style:--hue="var(--om-accent-{channel})">
  <h2 id={titleId}><i></i>{name}</h2>
  <div class="knobs">
    {#each knobs as knob (knob.key)}
      {#if controls[knob.key]}
        <Knob
          key={knob.key}
          spec={controls[knob.key]}
          value={knob.value}
          {stamp}
          label={controls[knob.key].label}
          {mirrored}
        />
      {/if}
    {/each}
  </div>
  <div class="fader">
    {#if controls[faderKey]}
      <Fader key={faderKey} spec={controls[faderKey]} value={frame?.fader ?? 0} {stamp} {mirrored} />
    {/if}
  </div>
  <div class="meter">
    <Meter left={frame?.left ?? 0} right={frame?.right ?? 0} {scale} label="{name} level" />
  </div>
  {#if controls[sideKey]}
    <div class="side" role="group" aria-label={controlName(sideKey, controls[sideKey].label)}>
      {#each controls[sideKey].options as option (option.value)}
        {@const chosen = frame?.xfader === option.value}
        <Button
          on={chosen}
          pressed={chosen}
          tint="var(--om-accent-{channel})"
          title="{name}: {option.hint}"
          control="{sideKey}.{option.value}"
          onpress={() => send(sideKey, option.value)}
        >
          {option.label}
        </Button>
      {/each}
    </div>
  {/if}
  {#if controls[cueKey]}
    <div class="cue">
      <Button
        on={cued}
        pressed={cued}
        tint="var(--om-accent-{channel})"
        label="{name} headphone cue"
        title="Listen to {name} in the headphones"
        control={cueKey}
        onpress={pressCue}
      >
        <span class="cue-face"><Icon name="headphones" />{controls[cueKey].label}</span>
      </Button>
    </div>
  {/if}
</div>

<style>
  .strip {
    display: grid;
    grid-template-columns: auto auto minmax(0, 1fr);
    grid-template-rows: var(--om-mixer-title-height) minmax(0, 1fr) auto auto;
    grid-template-areas:
      'title title title'
      'knobs meter fader'
      'side side side'
      'cue cue cue';
    row-gap: var(--om-inset-large);
    column-gap: var(--om-inner-gap);
    min-width: 0;
    min-height: 0;
  }

  .mirrored {
    grid-template-columns: minmax(0, 1fr) auto auto;
    grid-template-areas:
      'title title title'
      'fader meter knobs'
      'side side side'
      'cue cue cue';
  }

  h2 {
    grid-area: title;
    display: flex;
    align-items: center;
    gap: var(--om-density-space-2);
    margin: 0;
    color: var(--om-text-muted);
    font-size: var(--om-type-label);
    font-weight: 500;
    text-transform: uppercase;
  }

  .mirrored h2 {
    flex-direction: row-reverse;
  }

  h2 i {
    width: var(--om-mixer-accent-dot);
    height: var(--om-mixer-accent-dot);
    border-radius: 50%;
    background: var(--hue);
  }

  .knobs {
    grid-area: knobs;
    display: grid;
    grid-template-rows: repeat(5, minmax(0, 1fr));
    align-items: center;
    min-height: 0;
  }

  /* The longest reading under a knob (LPF 100%) fits its column, so it never runs into the meter. */
  .knobs :global(.caption) {
    min-width: 8ch;
  }

  .mirrored .knobs {
    justify-items: end;
  }

  /* The meter stands beside the knob column; the fader keeps to the far side, so the dB labels it
     prints towards the meter have the strip's slack to themselves. */
  .fader {
    grid-area: fader;
    justify-self: end;
    min-height: 0;
  }

  .mirrored .fader {
    justify-self: start;
  }

  .meter {
    grid-area: meter;
    min-height: 0;
    padding: var(--om-inset-large) 0;
  }

  /* Three equal parts, so the sides keep their places whatever the words measure. */
  .side {
    grid-area: side;
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: var(--om-inset-small);
  }

  .cue {
    grid-area: cue;
    display: grid;
  }

  .cue-face {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: var(--om-density-space-2);
  }

  /* A short window: the headphone cue moves up beside the channel's name. */
  @media (max-height: 899px) {
    .strip,
    .mirrored {
      grid-template-rows: auto minmax(0, 1fr) auto;
      row-gap: var(--om-inset-small);
    }

    .strip {
      grid-template-areas:
        'title title cue'
        'knobs meter fader'
        'side side side';
    }

    .mirrored {
      grid-template-areas:
        'cue title title'
        'fader meter knobs'
        'side side side';
    }

    h2 {
      align-self: center;
    }

    .meter {
      padding: var(--om-inset-small) 0;
    }
  }
</style>
