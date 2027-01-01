<script lang="ts">
  import { open } from '@tauri-apps/plugin-dialog';
  import { onDestroy, onMount } from 'svelte';
  import { midiChange, midiPage, type HidSection, type MidiChange } from './devices';
  import { Pager } from './pager.svelte';
  import './shared.css';
  import TargetPicker from './TargetPicker.svelte';

  // A controller plugged in with the page open shows up within this many milliseconds.
  const POLL_MS = 1000;

  const pager = new Pager(midiPage);
  const page = $derived(pager.page);
  let target = $state('');
  let control = $state('auto');
  let pickup = $state(false);

  const change = (c: MidiChange): Promise<void> => pager.send(() => midiChange(c));
  const learning = $derived(page?.learning ?? null);
  const labelOf = (id: string): string => page?.targets.find((t) => t.id === id)?.label ?? id;

  const learn = (value: string): Promise<void> => change({ field: 'learn', value: { target: value, control, pickup } });

  async function chooseMap(): Promise<void> {
    const file = await open({ multiple: false, directory: false, filters: [{ name: 'Controller map', extensions: ['json'] }] });
    if (typeof file === 'string') await change({ field: 'loadMap', value: file });
  }

  onMount(() => pager.start(POLL_MS));
  // Leaving the page stops a waiting learn, so a control touched later is not rebound.
  onDestroy(() => {
    pager.stop();
    if (learning !== null) void midiChange({ field: 'cancelLearn' });
  });
  // The first target is the one a Learn press takes until another is picked.
  $effect(() => {
    if (!target && page && page.targets.length > 0) target = page.targets[0].id;
  });
</script>

{#snippet hidSection(hid: HidSection)}
  <section class="s-stack" aria-label="HID controllers">
    <h3 class="s-title">HID controllers</h3>
    {#each hid.devices as device (device)}<p class="s-note path">In use: {device}</p>{/each}
    {#each hid.errors as error, i (i)}<p class="s-notice error path" role="alert">{error}</p>{/each}
    {#if hid.hint}<p class="s-note">{hid.hint}</p>{/if}
    {#if hid.maps.length === 0 && hid.errors.length === 0}
      <p class="s-note">No HID map is installed. A HID controller needs one in the hid-maps folder beside the preferences.</p>
    {:else if hid.devices.length === 0 && hid.errors.length === 0}
      <p class="s-note">No device for {hid.maps.join(', ')} is connected.</p>
    {/if}
  </section>
{/snippet}

{#if !page}
  <p class="s-note">Loading MIDI settings…</p>
{:else if !page.available}
  <div class="s-stack">
    <p class="s-note" role="status">MIDI is not available (see the terminal for the reason).</p>
    {@render hidSection(page.hid)}
  </div>
{:else}
  <div class="s-stack" aria-busy={pager.busy}>
    <fieldset class="inputs">
      <legend class="s-title">Input devices</legend>
      <label class="s-check">
        <input type="checkbox" checked={page.enableAll} onchange={(e) => void change({ field: 'enableAll', value: e.currentTarget.checked })} />
        All inputs
      </label>
      {#each page.inputs as name (name)}
        <label class="s-check">
          <input
            type="checkbox"
            checked={page.enableAll || page.enabledInputs.includes(name)}
            disabled={page.enableAll}
            onchange={() => void change({ field: 'toggleInput', value: name })}
          />
          {name}
        </label>
      {/each}
      {#if page.inputs.length === 0}<p class="s-note">No MIDI input device is listed.</p>{/if}
      <p class="s-note">Turn off All inputs to choose the devices one by one.</p>
    </fieldset>

    <section class="s-stack" aria-label="Controller map">
      <h3 class="s-title">Controller map</h3>
      <p class="s-note path">Map file: {page.mapFile}</p>
      {#if page.mapError}<p class="s-notice error path" role="alert">{page.mapError}</p>{/if}
      {#if page.liveTargets.length > 0}
        <p class="s-note" role="status">This map can start or stop: {page.liveTargets.join(', ')}.</p>
      {/if}
      <div class="s-row">
        <button type="button" class="s-btn" onclick={() => void chooseMap()}>Load map file…</button>
        <button type="button" class="s-btn" onclick={() => void change({ field: 'loadCurrentMap' })}>Load the current map</button>
        <button type="button" class="s-btn" onclick={() => void change({ field: 'useDefaultMap' })}>Use the default map</button>
      </div>
      {#if page.unmapped}<p class="s-note">No control is mapped yet: use a built-in map or MIDI learn.</p>{/if}
      <div class="s-row">
        <span class="s-note">Built-in maps:</span>
        {#each page.builtinMaps as map (map.id)}
          <button type="button" class="s-btn" onclick={() => void change({ field: 'useBuiltinMap', value: map.id })}>{map.label}</button>
        {/each}
      </div>
    </section>

    <section class="s-stack" aria-label="MIDI learn">
      <h3 class="s-title">MIDI learn: pick a target, then move a control</h3>
      <div class="s-row">
        <TargetPicker targets={page.targets} bind:value={target} label="Learn target" disabled={learning !== null} onpick={(value) => void learn(value)} />
        {#if learning !== null}
          <button type="button" class="s-btn on" onclick={() => void change({ field: 'cancelLearn' })}>Cancel learn</button>
          <span class="s-note" role="status">Learning {labelOf(learning)}…</span>
        {:else}
          <button type="button" class="s-btn" disabled={!target} onclick={() => void learn(target)}>Learn</button>
        {/if}
      </div>
      <div class="s-row">
        <label class="s-check">
          Control
          <select class="s-field" bind:value={control} disabled={learning !== null}>
            {#each page.learnControls as c (c.id)}<option value={c.id}>{c.label}</option>{/each}
          </select>
        </label>
        <label class="s-check"><input type="checkbox" bind:checked={pickup} disabled={learning !== null} /> Soft takeover</label>
      </div>
      <p class="s-note">Choose an encoder type for endless knobs and jog wheels. Soft takeover ignores a knob or fader until it reaches the value on screen. Hold a control bound to Shift while you learn to bind the shift layer.</p>
    </section>

    {@render hidSection(page.hid)}

    {#if pager.notice}<p class="s-notice" class:error={pager.notice.error} role="status">{pager.notice.text}</p>{/if}
  </div>
{/if}

<style>
  .inputs {
    display: flex;
    flex-direction: column;
    gap: var(--om-density-space-1);
    margin: 0;
    padding: 0;
    border: 0;
    min-width: 0;
  }

  h3 {
    font-weight: normal;
  }

  .path {
    overflow-wrap: anywhere;
  }
</style>
