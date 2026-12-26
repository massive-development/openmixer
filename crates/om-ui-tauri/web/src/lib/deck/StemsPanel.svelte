<script lang="ts">
  import { stemAllOn, stemFilter, stemMute, stemPrepare, stemSolo, stemToggle, stemVolume, type StemsState } from '../ipc';
  import { canLoadStems, deckStatus, liveChip, queuedText, stemSpoken } from '../liveStems';
  import { filterText } from '../sampler/pads';

  interface Props {
    deck: number;
    stems: StemsState | null;
    /** The deck's tint, for the activity fill of a playing stem. */
    tint: string | null;
    /** An empty deck has nothing to separate. */
    loaded: boolean;
  }

  let { deck, stems, tint, loaded }: Props = $props();

  // Prepared files or live stems (also while they separate): the rows take changes.
  const live = $derived(stems?.live ?? false);
  const status = $derived(deckStatus(stems, loaded));
  const chip = $derived(liveChip(stems));
  const hue = $derived(`var(--om-accent-${deck})`);
  const share = $derived(typeof status.progress === 'number' ? status.progress : null);
</script>

<div class="stems" role="group" aria-label="Stems">
  <div class="head">
    <p class="status" role="status">
      {#each status.parts as part, i (i)}{#if part.mono}<span class="num">{part.text}</span>{:else}{part.text}{/if}{/each}
    </p>
    <div class="actions">
      <button
        type="button"
        class="btn"
        disabled={!canLoadStems(stems, loaded)}
        onclick={() => stemToggle(deck)}
        title="Stems can change only while the deck is stopped"
      >
        {live ? 'Stems off' : 'Load stems'}
      </button>
      <button
        type="button"
        class="btn"
        disabled={!stems || !loaded || !stems.canPrepare || stems.cached || stems.preparing !== null}
        onclick={() => stemPrepare(deck)}
      >
        Prepare
      </button>
      <button type="button" class="btn" disabled={!live} onclick={() => stemAllOn(deck)} title="Unmute all, unity volume, filters off">
        All on
      </button>
      <span class="chip" class:on={chip.on} class:dashed={chip.dashed} class:off={chip.word === 'Off'} style:--tint={hue}>
        <span aria-hidden="true">{chip.word}</span>
        <span class="sr">{chip.spoken}</span>
      </span>
    </div>
  </div>
  <!-- Always 3px tall, so the rows do not move when it shows. -->
  <div
    class="strip"
    class:shown={status.progress !== null}
    class:running={status.progress === 'running'}
    style:--tint={hue}
    role="progressbar"
    aria-label="Splitting stems"
    aria-hidden={status.progress === null}
    aria-valuemin="0"
    aria-valuemax="100"
    aria-valuenow={share === null ? undefined : Math.round(share * 100)}
  >
    <span class="bar" style:width={share === null ? null : `${share * 100}%`}></span>
  </div>
  <div class="rows">
    {#each stems?.stems ?? [] as stem, i (stem.name)}
      {@const queued = queuedText(stem)}
      <div class="row" class:idle={!live}>
        <button
          type="button"
          class="btn name"
          class:lit={live && !stem.muted}
          class:queued={queued !== null}
          aria-pressed={live && !stem.muted}
          aria-label={stemSpoken(stem)}
          disabled={!live}
          style:--fill={tint}
          onclick={() => stemMute(deck, i)}
        >
          <span class="fill" style:width="{Math.round(stem.level * 100)}%"></span>
          <!-- `Drums · queued mute`; where the row is narrow it breaks after the dot, never inside. -->
          <span class="word">
            {#if queued}<span class="keep">{stem.name} ·</span> <span class="keep">{queued}</span>{:else}{stem.name}{/if}
          </span>
        </button>
        <button
          type="button"
          class="btn solo"
          class:lit={stem.soloed}
          aria-pressed={stem.soloed}
          aria-label="Solo {stem.name}"
          disabled={!live}
          onclick={() => stemSolo(deck, i)}
        >
          S
        </button>
        <label class="slider">
          <span class="label">Vol</span>
          <input
            type="range"
            min="0"
            max={stems?.maxVolume ?? 1.5}
            step="0.01"
            value={stem.volume}
            disabled={!live}
            aria-label="{stem.name} volume"
            aria-valuetext="{Math.round(stem.volume * 100)}%"
            oninput={(e) => stemVolume(deck, i, e.currentTarget.valueAsNumber)}
            ondblclick={() => stemVolume(deck, i, 1)}
          />
        </label>
        <label class="slider">
          <span class="label">Filter</span>
          <input
            type="range"
            min="-1"
            max="1"
            step="0.01"
            value={stem.filter}
            disabled={!live}
            aria-label="{stem.name} filter"
            aria-valuetext={filterText(stem.filter)}
            oninput={(e) => stemFilter(deck, i, e.currentTarget.valueAsNumber)}
            ondblclick={() => stemFilter(deck, i, 0)}
          />
        </label>
      </div>
    {/each}
  </div>
</div>

<style>
  .stems {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    grid-template-rows: auto auto minmax(0, 1fr);
    gap: var(--om-density-space-1);
    min-height: 0;
  }

  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--om-inner-gap);
  }

  /* Wraps beside the buttons rather than being cut: two label lines fit within their height. */
  .status {
    flex: 1;
    margin: 0;
    min-width: 0;
    color: var(--om-text-secondary);
    font-size: var(--om-type-label);
    line-height: 1.15;
    overflow-wrap: anywhere;
  }

  .actions {
    flex: none;
    display: flex;
    align-items: center;
    gap: var(--om-inner-gap);
  }

  .rows {
    display: grid;
    grid-template-rows: repeat(4, minmax(var(--om-min-pointer-target), 1fr));
    gap: var(--om-density-space-1);
    min-height: 0;
  }

  .row {
    display: grid;
    grid-template-columns: minmax(5em, 1fr) var(--om-min-pointer-target) minmax(0, 2fr) minmax(0, 2fr);
    align-items: stretch;
    gap: var(--om-inner-gap);
  }

  .btn {
    position: relative;
    min-width: var(--om-min-pointer-target);
    min-height: var(--om-min-pointer-target);
    padding: 0 var(--om-inner-gap);
    overflow: hidden;
    border: var(--om-border-width) solid var(--om-border-strong);
    border-radius: var(--om-control-radius);
    background: var(--om-surface-raised);
    color: var(--om-text-secondary);
    font-family: var(--om-font-body);
    font-size: var(--om-type-label);
    font-weight: 500;
    text-transform: uppercase;
    white-space: nowrap;
    text-overflow: ellipsis;
    cursor: pointer;
  }

  .btn:hover:not(:disabled) {
    background: var(--om-surface-hover);
    color: var(--om-text-primary);
  }

  /* Disabled: the panel's tone and a dashed edge, as DESIGN.md's disabled control. */
  .btn:disabled {
    border-style: dashed;
    border-color: var(--om-border-strong);
    background: var(--om-surface);
    color: var(--om-text-muted);
    cursor: default;
  }

  .lit {
    color: var(--om-text-primary);
    border-color: var(--om-text-muted);
    box-shadow: inset 0 calc(-1 * var(--om-inset-small)) 0 currentColor;
  }

  /* A change waits for the live stems: a dashed edge, and the words say what waits. */
  .queued {
    border-style: dashed;
    border-color: var(--om-text-muted);
  }

  /* The activity fill sits under the word, at the deck's tint. */
  .fill {
    position: absolute;
    inset: 0 auto 0 0;
    background: var(--fill, var(--om-accent-0));
    opacity: var(--om-deck-tint-alpha);
    pointer-events: none;
  }

  .word {
    position: relative;
  }

  .name {
    white-space: normal;
    line-height: 1.15;
  }

  .keep {
    white-space: nowrap;
  }

  /* A transparent edge that turns dashed when the row takes no changes. */
  .slider {
    display: grid;
    grid-template-columns: 3em minmax(0, 1fr);
    align-items: center;
    gap: var(--om-inner-gap);
    padding: 0 var(--om-inner-gap);
    border: var(--om-border-width) dashed transparent;
    border-radius: var(--om-control-radius);
  }

  .idle .slider {
    border-color: var(--om-text-muted);
  }

  .label {
    color: var(--om-text-muted);
    font-size: var(--om-type-label);
    text-transform: uppercase;
  }

  input[type='range'] {
    min-width: 0;
  }

  input:disabled {
    opacity: 0.5;
  }

  /* The live chip: a plain face, the deck's on state while live stems play, dashed when they
     cannot run. It reads as a word, not a control. */
  .chip {
    position: relative;
    display: inline-flex;
    align-items: center;
    min-height: var(--om-min-pointer-target);
    padding: 0 var(--om-inner-gap);
    border: var(--om-border-width) solid var(--om-border-strong);
    border-radius: var(--om-control-radius);
    background: var(--om-surface-raised);
    color: var(--om-text-secondary);
    font-family: var(--om-font-body);
    font-size: var(--om-type-label);
    font-weight: 500;
    text-transform: uppercase;
    white-space: nowrap;
    isolation: isolate;
  }

  .chip.off {
    color: var(--om-text-muted);
  }

  .chip.dashed {
    border-style: dashed;
    border-color: var(--om-border-strong);
    background: var(--om-surface);
  }

  .chip.on {
    border-color: transparent;
    color: var(--om-text-primary);
  }

  .chip.on::before,
  .chip.on::after {
    content: '';
    position: absolute;
    inset: calc(-1 * var(--om-border-width));
    border-radius: inherit;
    pointer-events: none;
  }

  .chip.on::before {
    z-index: -1;
    background: var(--tint);
    opacity: var(--om-deck-tint-alpha);
  }

  .chip.on::after {
    border: var(--om-border-width) solid var(--tint);
    opacity: var(--om-deck-border-alpha);
  }

  .sr {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }

  /* A 3px strip in the well; the share done in the deck's hue, or a sliding piece without one. */
  .strip {
    position: relative;
    height: 3px;
    overflow: hidden;
    border-radius: 1.5px;
    visibility: hidden;
  }

  .strip.shown {
    visibility: visible;
    background: var(--om-well);
  }

  .bar {
    position: absolute;
    inset: 0 auto 0 0;
    background: var(--tint);
  }

  .running .bar {
    width: 30%;
    animation: slide 1.6s linear infinite;
  }

  @keyframes slide {
    from {
      transform: translateX(-100%);
    }
    to {
      transform: translateX(340%);
    }
  }

  /* A narrow deck (`DeckPanel` is the container): the status over the buttons, each slider under its
     word, and a scroll rather than an overlap if a font runs taller. */
  @container (max-width: 400px) {
    .stems {
      gap: 0;
      overflow-y: auto;
    }

    .head {
      flex-direction: column;
      align-items: stretch;
      gap: var(--om-inset-small);
    }

    .actions {
      justify-content: space-between;
    }

    .rows {
      gap: var(--om-inset-small);
    }

    .row {
      grid-template-columns: minmax(0, 1.3fr) var(--om-min-pointer-target) minmax(0, 1fr) minmax(0, 1fr);
      gap: var(--om-inset-large);
    }

    .slider {
      grid-template-columns: minmax(0, 1fr);
      align-content: center;
      gap: 0;
      padding: 0 var(--om-inset-large);
    }

    .label {
      line-height: 1;
    }

    input[type='range'] {
      height: calc(var(--om-min-pointer-target) / 2);
      margin: 0;
    }
  }

  /* Without motion the running piece stands still at the start. */
  @media (prefers-reduced-motion: reduce) {
    .running .bar {
      animation: none;
    }
  }
</style>
