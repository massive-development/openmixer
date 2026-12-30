<script lang="ts">
  import { controlName, valueText } from '../a11y';
  import { control, type ControlSpec } from '../ipc';
  import { Held, PressTravel, faderValue, relativeFaderValue } from './drag';
  import { keyValue, STEP } from './keys';
  import { toPosition, toValue } from './range';

  interface Props {
    key: string;
    spec: ControlSpec | undefined;
    /** The snapshot's value, engine units. */
    value: number;
    /** Changes with every snapshot, so a held value knows when the engine has caught up. */
    stamp: number;
    /** Vertical faders read 1 at the top; the crossfader is horizontal. */
    horizontal?: boolean;
    /** Whether a double-click, or Delete, restores the default. */
    resettable?: boolean;
    /** dB labels on the right (deck B's strip mirrors deck A's). */
    mirrored?: boolean;
    /** A drag moves from the current value instead of jumping to the pointer (the tempo fader). */
    relative?: boolean;
    /** What one arrow press moves, as a share of travel; Shift and the page keys move ten. */
    keyStep?: number;
  }

  let {
    key,
    spec,
    value,
    stamp,
    horizontal = false,
    resettable = true,
    mirrored = false,
    relative = false,
    keyStep = STEP,
  }: Props = $props();

  const held = new Held();
  // A double-click whose second press dragged ends a drag; it does not reset.
  const travel = new PressTravel();
  let shown = $state(0);
  let thumb: HTMLDivElement;

  $effect(() => {
    void stamp;
    held.onSnapshot();
    shown = held.shown(value);
  });

  const position = $derived(spec ? toPosition(shown, spec) : 0);
  const name = $derived(controlName(key, ''));
  const text = $derived(valueText(key, shown));
  const ticks = $derived(horizontal ? [] : (spec?.ticks ?? []));

  function send(v: number): void {
    held.set(v);
    shown = v;
    control(key, v).catch((error: unknown) => console.error(`openmixer: ${key}`, error));
  }

  // Where a relative drag started: the travel position and pointer at the press.
  let anchor = { position: 0, x: 0, y: 0, fine: false };

  // The thumb's centre travels between half a thumb in from each end.
  function positionAt(event: PointerEvent, track: HTMLElement): number {
    const r = track.getBoundingClientRect();
    const size = horizontal ? thumb.offsetWidth : thumb.offsetHeight;
    const length = (horizontal ? r.width : r.height) - size;
    if (relative) {
      const along = horizontal ? event.clientX - anchor.x : anchor.y - event.clientY;
      return relativeFaderValue(anchor.position, along, length, anchor.fine);
    }
    if (horizontal) return faderValue(event.clientX, r.left + size / 2, length, false);
    return faderValue(event.clientY, r.top + size / 2, length, true);
  }

  function onPointerDown(event: PointerEvent): void {
    if (!spec || event.button !== 0) return;
    const track = event.currentTarget as HTMLElement;
    track.setPointerCapture(event.pointerId);
    travel.begin(event.clientX, event.clientY);
    held.begin(shown);
    anchor = { position, x: event.clientX, y: event.clientY, fine: event.shiftKey };
    if (!relative) send(toValue(positionAt(event, track), spec));
  }

  function onPointerMove(event: PointerEvent): void {
    if (!spec || !held.active) return;
    travel.move(event.clientX, event.clientY);
    send(toValue(positionAt(event, event.currentTarget as HTMLElement), spec));
  }

  function onPointerUp(): void {
    held.end();
  }

  // One whole move: held as a drag is, so the thumb does not flick back before the engine answers.
  function setTo(v: number): void {
    held.begin(v);
    send(v);
    held.end();
  }

  function onDoubleClick(): void {
    if (spec && resettable && !travel.dragged) setTo(spec.default);
  }

  function onKeyDown(event: KeyboardEvent): void {
    if (!spec) return;
    const next = keyValue(event, shown, spec, resettable, keyStep);
    if (next === null) return;
    event.preventDefault();
    setTo(next);
  }
</script>

<div
  class="fader"
  class:horizontal
  data-control={key}
  role="slider"
  tabindex="0"
  aria-label={name}
  aria-valuenow={shown}
  aria-valuemin={spec?.min}
  aria-valuemax={spec?.max}
  aria-valuetext={text}
  aria-orientation={horizontal ? 'horizontal' : 'vertical'}
  title="{name}: {text}"
  style:--pos={position}
  onpointerdown={onPointerDown}
  onpointermove={onPointerMove}
  onpointerup={onPointerUp}
  onpointercancel={onPointerUp}
  ondblclick={onDoubleClick}
  onkeydown={onKeyDown}
>
  <div class="slot"></div>
  {#if ticks.length > 0}
    <!-- The dB scale GPUI prints beside the fader, at the law's positions. -->
    <div class="scale" class:mirrored aria-hidden="true">
      {#each ticks as tick (tick.pos)}
        <i class:major={tick.major} class:unity={tick.unity} style:--at={tick.pos}></i>
        {#if tick.label}<span class="num" class:unity={tick.unity} style:--at={tick.pos}>{tick.label}</span>{/if}
      {/each}
    </div>
  {:else if !horizontal}<div class="ticks"></div>{/if}
  <div class="thumb" data-control="{key}.thumb" bind:this={thumb}></div>
</div>

<style>
  .fader {
    --thumb: var(--om-density-control-height);
    position: relative;
    width: var(--om-mixer-fader-width);
    height: 100%;
    min-height: 0;
    cursor: ns-resize;
    touch-action: none;
  }

  .horizontal {
    width: 100%;
    height: var(--om-mixer-crossfader-height);
    cursor: ew-resize;
  }

  /* The recessed slot the thumb runs in, between the thumb's centre at each end. */
  .slot {
    position: absolute;
    left: 50%;
    top: calc(var(--thumb) / 2);
    bottom: calc(var(--thumb) / 2);
    width: 2px;
    margin-left: -1px;
    background: var(--om-well);
    box-shadow: 0 0 0 var(--om-border-width) var(--om-border-strong);
  }

  .horizontal .slot {
    top: 50%;
    bottom: auto;
    left: calc(var(--thumb) / 2);
    right: calc(var(--thumb) / 2);
    width: auto;
    height: 2px;
    margin: -1px 0 0;
  }

  /* Eight equal steps of tick marks along both edges of the travel. */
  .ticks {
    position: absolute;
    top: calc(var(--thumb) / 2);
    bottom: calc(var(--thumb) / 2);
    left: 0;
    right: 0;
    pointer-events: none;
    background:
      repeating-linear-gradient(to bottom, var(--om-border) 0 1px, transparent 1px 12.5%) left / var(--om-inner-gap)
        calc(100% - 1px) no-repeat,
      repeating-linear-gradient(to bottom, var(--om-border) 0 1px, transparent 1px 12.5%) right / var(--om-inner-gap)
        calc(100% - 1px) no-repeat;
  }

  /* The marks sit either side of the thumb, long and short as GPUI's; labels stand outside the
     fader, on the knob side, centred on their mark. */
  .scale {
    position: absolute;
    top: calc(var(--thumb) / 2);
    bottom: calc(var(--thumb) / 2);
    left: 0;
    right: 0;
    pointer-events: none;
  }

  /* A mark in each gutter beside the thumb, ending a small inset short of it as GPUI's do; drawn
     as one line with its middle left clear. */
  .scale i {
    --len: var(--om-inset-small);
    --ink: var(--om-text-muted);
    --end: calc(var(--om-inner-gap) - var(--om-inset-small));
    position: absolute;
    left: 0;
    right: 0;
    bottom: calc(var(--at) * 100%);
    height: var(--om-border-width);
    transform: translateY(50%);
    background: linear-gradient(
      to right,
      transparent calc(var(--end) - var(--len)),
      var(--ink) calc(var(--end) - var(--len)) var(--end),
      transparent var(--end) calc(100% - var(--end)),
      var(--ink) calc(100% - var(--end)) calc(100% - var(--end) + var(--len)),
      transparent calc(100% - var(--end) + var(--len))
    );
  }

  .scale i.major {
    --len: var(--om-inset-large);
  }

  .scale i.unity {
    --ink: var(--om-text-primary);
  }

  .scale span {
    position: absolute;
    bottom: calc(var(--at) * 100%);
    right: calc(100% + var(--om-inset-large));
    transform: translateY(50%);
    color: var(--om-text-secondary);
    font-size: var(--om-type-label);
    line-height: 1;
    white-space: nowrap;
  }

  .scale.mirrored span {
    right: auto;
    left: calc(100% + var(--om-inset-large));
  }

  .scale span.unity {
    color: var(--om-text-primary);
  }

  .thumb {
    position: absolute;
    left: var(--om-inner-gap);
    right: var(--om-inner-gap);
    top: calc((1 - var(--pos)) * (100% - var(--thumb)));
    height: var(--thumb);
    border: var(--om-border-width) solid var(--om-border-strong);
    border-radius: var(--om-control-radius);
    background: var(--om-surface-raised);
    box-shadow: 0 var(--om-shadow-offset-y) var(--om-shadow-blur) var(--om-shadow);
  }

  .horizontal .thumb {
    top: var(--om-inner-gap);
    bottom: var(--om-inner-gap);
    left: calc(var(--pos) * (100% - var(--thumb)));
    right: auto;
    width: var(--thumb);
    height: auto;
  }

  /* The centre line across the thumb. */
  .thumb::after {
    content: '';
    position: absolute;
    left: var(--om-inset-small);
    right: var(--om-inset-small);
    top: 50%;
    height: 2px;
    margin-top: -1px;
    background: var(--om-text-primary);
  }

  .horizontal .thumb::after {
    left: 50%;
    right: auto;
    top: var(--om-inset-small);
    bottom: var(--om-inset-small);
    width: 2px;
    height: auto;
    margin: 0 0 0 -1px;
  }
</style>
