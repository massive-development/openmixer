<script lang="ts">
  import { onMount } from 'svelte';
  import { lightingChange, lightingDiscover, lightingSettings, lightingSetupAudioSync, lightingStatus, type LightingChange, type LightingPage } from '../ipc';
  import {
    advancedChips,
    bandCaption,
    checkedText,
    controlKey,
    deskText,
    deviceText,
    draftsOf,
    guidance,
    hostProblem,
    keptDrafts,
    levelPercent,
    liveSender,
    liveText,
    modeTag,
    MODES,
    PATTERNS,
    placeOf,
    PLACES,
    SAMPLE,
    searchText,
    serialQueue,
    setupView,
    stateText,
    stripLeds,
    stripText,
    syncText,
    typedWhole,
    type DraftField,
    type Drafts,
    type Led,
    type LiveSender,
    type Place,
  } from './lighting';
  import { singleFlight } from './video';
  import './shared.css';

  /** Status reads, twice a second. */
  const STATUS_MS = 500;
  /** The closest two levels of a dragged band are sent. */
  const LIVE_MS = 80;
  const MAX_PORT = 65535;
  /** LEDs in the strip preview: three over each channel. */
  const PREVIEW_LEDS = 48;

  let page: LightingPage | null = $state(null);
  // Text as typed; applied on Enter or when the field loses focus.
  let drafts: Drafts = $state({ host: '', ddpPort: '', syncPort: '', ledCount: '' });
  // Values picked but not yet confirmed, by control, so a late reply never jumps a control back.
  let picked: Record<string, string | number | boolean | undefined> = $state({});
  let errors: Partial<Record<Place, string>> = $state({});
  let loadError = $state('');
  let pending = $state(0);
  let requesting = $state(false);
  // The channel under the pointer or the keyboard, named in full above the desk.
  let hovered: number | null = $state(null);
  let focused: number | null = $state(null);
  const touched = $derived(hovered ?? focused);
  // Counts edits, so a status read that started before one cannot undo its reply.
  let edits = 0;

  // Controls are not disabled while an edit is in flight (that drops focus and the click that
  // blurred a field); the queue keeps the edits in order instead.
  const queue = serialQueue();
  const latest = new Map<string, number>();
  const sending = new Set<string>();
  const bands = new Map<number, LiveSender<number>>();

  function show(p: LightingPage): void {
    page = p;
    drafts = draftsOf(p);
  }

  function send(c: LightingChange, typed?: { field: DraftField; text: string }): Promise<void> {
    pending += 1;
    edits += 1;
    return queue(async () => {
      try {
        const next = await lightingChange(c);
        if (page) drafts = keptDrafts(drafts, page, next, typed);
        page = next;
        delete errors[placeOf(c)];
        if (c.field === 'host') delete errors.setup;
      } catch (e) {
        // The typed text stays, so a mistake can be corrected rather than typed again.
        errors[placeOf(c)] = String(e);
      } finally {
        pending -= 1;
      }
    });
  }

  /** Holds `value` on the control until a later pick or the release of this one. */
  function hold(key: string, value: string | number | boolean): number {
    const turn = (latest.get(key) ?? 0) + 1;
    latest.set(key, turn);
    picked[key] = value;
    return turn;
  }

  function release(key: string, turn: number): void {
    if (latest.get(key) === turn) delete picked[key];
  }

  /** A switch, list, slider or colour; a refused one falls back to the stored value. */
  async function pick(c: LightingChange): Promise<void> {
    const key = controlKey(c);
    const turn = hold(key, c.value);
    await send(c);
    release(key, turn);
  }

  function band(index: number): LiveSender<number> {
    let sender = bands.get(index);
    if (!sender) {
      sender = liveSender(LIVE_MS, (value) => send({ field: 'bandLevel', index, value }));
      bands.set(index, sender);
    }
    return sender;
  }

  /** A band being dragged: the lights follow before it is let go. */
  function dragBand(index: number, value: number): void {
    hold(`bandLevel:${index}`, value);
    band(index).push(value);
  }

  async function dropBand(index: number, value: number): Promise<void> {
    const key = `bandLevel:${index}`;
    const turn = hold(key, value);
    band(index).push(value);
    await band(index).idle();
    release(key, turn);
  }

  function shown<T extends string | number | boolean>(key: string, stored: T): T {
    return (picked[key] as T | undefined) ?? stored;
  }

  function submit(field: DraftField, c: LightingChange): void {
    const text = drafts[field];
    const key = `${field}=${text}`;
    // Enter followed by blur must not send the same edit twice.
    if (sending.has(key)) return;
    sending.add(key);
    void send(c, { field, text }).finally(() => sending.delete(key));
  }

  function applyHost(): void {
    if (!page) return;
    const value = drafts.host.trim();
    if (value === page.host) {
      delete errors.host;
      return;
    }
    const problem = hostProblem(value);
    if (problem !== '') errors.host = problem;
    else submit('host', { field: 'host', value });
  }

  function applyWhole(field: 'ddpPort' | 'syncPort' | 'ledCount', min: number, max: number): void {
    if (!page) return;
    const value = typedWhole(drafts[field], min, max);
    if (value === null) errors[PLACES[field]] = `Enter a whole number from ${min} to ${max}.`;
    else if (value !== page[field]) submit(field, { field, value });
    else delete errors[PLACES[field]];
  }

  function onEnter(event: KeyboardEvent, apply: () => void): void {
    if (event.key === 'Enter') apply();
  }

  async function findDevices(): Promise<void> {
    if (!page) return;
    edits += 1;
    try {
      page.status = await lightingDiscover();
    } catch (e) {
      errors.host = String(e);
    }
  }

  function useDevice(host: string): void {
    drafts.host = host;
    applyHost();
  }

  function setupAudioSync(): void {
    requesting = true;
    delete errors.setup;
    pending += 1;
    edits += 1;
    // Queued behind any address edit, so the config is never written to the previous device.
    void queue(async () => {
      try {
        if (!page) return;
        if (drafts.host.trim() !== page.host) throw 'The new address is not applied yet.';
        // Returns once the write has started; the status polls tell how it ends.
        page.status = await lightingSetupAudioSync();
      } catch (e) {
        errors.setup = String(e);
      } finally {
        requesting = false;
        pending -= 1;
      }
    });
  }

  const poll = singleFlight(async () => {
    if (document.hidden || pending > 0 || !page) return;
    const before = edits;
    try {
      // Status only: the rest of the page is what the user is editing.
      const status = await lightingStatus();
      if (before === edits) page.status = status;
      loadError = '';
    } catch (e) {
      loadError = String(e);
    }
  });

  onMount(() => {
    lightingSettings().then(show, (e: unknown) => (loadError = String(e)));
    const timer = setInterval(() => void poll(), STATUS_MS);
    return () => {
      clearInterval(timer);
      bands.forEach((sender) => sender.flush());
    };
  });
</script>

{#snippet refusal(at: Place)}
  {#if errors[at]}<p class="s-error" role="alert">{errors[at]}</p>{/if}
{/snippet}

{#snippet twoWay(field: 'enable' | 'manualSpectrum', stored: boolean, label: string, off: string, on: string)}
  <div class="s-row" role="radiogroup" aria-labelledby="lighting-{field}">
    <span id="lighting-{field}" class="s-title">{label}</span>
    <span class="segment">
      {#each [false, true] as value (value)}
        <label>
          <input class="unseen" type="radio" name="lighting-{field}" checked={shown(field, stored) === value} onchange={() => void pick({ field, value })} />
          <span class="face" class:engaged={value}>{value ? on : off}</span>
        </label>
      {/each}
    </span>
  </div>
{/snippet}

{#snippet strip(leds: Led[], colours: string[])}
  <span class="strip" aria-hidden="true">
    {#each leds as led, i (i)}
      <i><b style:background={colours[led.band]} style:opacity={led.light}></b></i>
    {/each}
  </span>
{/snippet}

{#snippet toggle(field: 'autoGain' | 'syncMulticast' | 'mirror' | 'reverse', stored: boolean, label: string)}
  <label class="s-check">
    <input type="checkbox" checked={shown(field, stored)} onchange={(e) => void pick({ field, value: e.currentTarget.checked })} />
    <span>{label}</span>
  </label>
{/snippet}

{#snippet slider(field: 'brightness' | 'fps' | 'gamma' | 'sensitivity' | 'maxFlashes', label: string, stored: number, min: number, max: number, step: number, unit: string)}
  <div class="setting">
    <label class="s-title" for="lighting-{field}">{label}</label>
    <output class="num chip" for="lighting-{field}">{shown(field, stored).toFixed(step < 1 ? 1 : 0)}{unit}</output>
    <input
      id="lighting-{field}"
      type="range"
      {min}
      {max}
      {step}
      value={shown(field, stored)}
      oninput={(e) => (picked[field] = Number(e.currentTarget.value))}
      onchange={(e) => void pick({ field, value: Number(e.currentTarget.value) })}
    />
  </div>
{/snippet}

{#snippet whole(field: 'ddpPort' | 'syncPort' | 'ledCount', label: string, min: number, max: number)}
  <div class="setting">
    <label class="s-title" for="lighting-{field}">{label}</label>
    <input
      id="lighting-{field}"
      class="s-field num"
      type="text"
      inputmode="numeric"
      bind:value={drafts[field]}
      onblur={() => applyWhole(field, min, max)}
      onkeydown={(e) => onEnter(e, () => applyWhole(field, min, max))}
    />
  </div>
{/snippet}

{#if page}
  {@const status = page.status}
  {@const mode = shown('mode', page.mode)}
  {@const pattern = shown('pattern', page.pattern)}
  {@const manual = shown('manualSpectrum', page.manualSpectrum)}
  {@const setup = setupView(requesting, status)}
  {@const colours = page.bandColors.map((c, i) => shown(`bandColor:${i}`, c))}
  {@const own = page.bandLevels.map((v, i) => shown(`bandLevel:${i}`, v))}
  {@const levels = manual ? own : status.bandLevels}
  {@const look = { pattern, brightness: shown('brightness', page.brightness), mirror: shown('mirror', page.mirror), reverse: shown('reverse', page.reverse) }}
  {@const plain = { pattern: 'spectrum' as const, brightness: 255, mirror: false, reverse: false }}
  <!-- Manual levels are drawn as they are dragged; the status would show them half a second late. -->
  {@const heard = { bands: levels, level: manual ? Math.max(...own) : status.level }}
  {@const sent = status.phase === 'streaming' ? heard : { bands: levels.map(() => 0), level: 0 }}
  <div class="s-stack lighting" aria-busy={pending > 0}>
    <section class="console" aria-label="Lighting console">
      <div class="head">
        <span class="lamp {status.phase}" aria-hidden="true"></span>
        <div class="says">
          <p class="state" class:failed={status.phase === 'failed'} role="status">{stateText(status)}</p>
          <p class="guide">{guidance(page)}</p>
        </div>
        {@render twoWay('enable', page.enabled, 'Lights', 'Off', 'On')}
      </div>
      {@render refusal('switch')}
      <!-- A failed setup says so by its button. -->
      {#if status.lastError && setup.failure === ''}<p class="s-error" role="alert">{status.lastError}</p>{/if}
      {#if loadError !== ''}<p class="s-error" role="alert">{loadError}</p>{/if}

      <div class="address">
        <label class="s-title" for="lighting-host">WLED address</label>
        <input
          id="lighting-host"
          class="s-field"
          type="text"
          spellcheck="false"
          autocapitalize="off"
          autocomplete="off"
          placeholder="IP address or host name, such as wled.local"
          aria-invalid={errors.host !== undefined}
          bind:value={drafts.host}
          onblur={applyHost}
          onkeydown={(e) => onEnter(e, applyHost)}
        />
        {#if pending === 0 && drafts.host.trim() !== '' && drafts.host.trim() !== page.host}<span class="s-note">Press Enter to use it</span>{/if}
      </div>
      {@render refusal('host')}

      <div class="s-row">
        <button type="button" class="s-btn" disabled={status.discovery.state === 'searching'} onclick={findDevices}>Find devices</button>
        <span class="s-note" role="status">{searchText(status.discovery)}</span>
      </div>
      {#if status.discovery.devices.length > 0}
        <ul class="found" aria-label="Devices found">
          {#each status.discovery.devices as device (device.host)}
            <li>
              <button type="button" class="s-btn" class:on={device.host === page.host} aria-pressed={device.host === page.host} onclick={() => useDevice(device.host)}>
                {device.name || 'WLED'} · {device.host}
              </button>
            </li>
          {/each}
        </ul>
      {/if}

      <dl>
        <div>
          <dt>Device</dt>
          <dd title={deviceText(status)}>{deviceText(status)}</dd>
        </div>
        <div>
          <dt>Reachable</dt>
          <dd>{checkedText(status, status.reachable, 'Yes', 'No')}</dd>
        </div>
        <div>
          <dt>Audio sync</dt>
          <dd>{checkedText(status, status.audioSyncReady, 'Ready', 'Not ready')}</dd>
        </div>
        <div>
          <dt>Live on WLED</dt>
          <dd title={status.live ? liveText(status) : undefined}>{checkedText(status, status.live, liveText(status), 'No')}</dd>
        </div>
        <div>
          <dt>Level</dt>
          <dd class="num">{status.level} / 255</dd>
        </div>
        <div>
          <dt>Frames sent</dt>
          <dd class="num">{status.framesSent.toLocaleString()}</dd>
        </div>
      </dl>

      <div class="desk" role="group" aria-labelledby="lighting-spectrum" aria-describedby="lighting-desk">
        <div class="s-row">
          <h3 id="lighting-spectrum">Spectrum</h3>
          <span class="s-note readout">
            {#if touched === null}Low to high, centre frequency in Hz{:else}{page.bandLabels[touched]}, level <span class="num">{levels[touched] ?? 0}</span>{/if}
          </span>
          {@render twoWay('manualSpectrum', page.manualSpectrum, 'Source', 'Live mix', 'Manual')}
        </div>
        {@render strip(stripLeds(sent, status.effectiveMode === 'wledEffects' ? plain : look, PREVIEW_LEDS), colours)}
        <p class="s-note">{stripText(status, pattern)}</p>

        <div class="channels" class:manual>
          {#each page.bandLabels as label, i (i)}
            <div class="channel" role="presentation" onpointerenter={() => (hovered = i)} onpointerleave={() => (hovered = null)}>
              <span class="num" aria-hidden="true">{levels[i] ?? 0}</span>
              <div class="travel">
                <span class="slot"><span class="fill" style:height="{levelPercent(levels[i])}%" style:--hue={colours[i]}></span></span>
                <input
                  type="range"
                  min="0"
                  max="255"
                  aria-label="Level of {label}"
                  aria-orientation="vertical"
                  value={own[i]}
                  disabled={!manual}
                  oninput={(e) => dragBand(i, Number(e.currentTarget.value))}
                  onchange={(e) => void dropBand(i, Number(e.currentTarget.value))}
                  onfocus={() => (focused = i)}
                  onblur={() => {
                    focused = null;
                    bands.get(i)?.flush();
                  }}
                />
              </div>
              <span class="num caption" title={label}>{bandCaption(label)}</span>
              <input
                type="color"
                aria-label="Colour of {label}"
                title="Colour of {label}"
                value={colours[i]}
                oninput={(e) => (picked[`bandColor:${i}`] = e.currentTarget.value)}
                onchange={(e) => void pick({ field: 'bandColor', index: i, value: e.currentTarget.value })}
              />
            </div>
          {/each}
        </div>
        <p id="lighting-desk" class="s-note">{deskText(manual, status)}</p>
        {@render refusal('spectrum')}
      </div>
    </section>

    <section class="s-stack" aria-labelledby="lighting-mode">
      <h3 id="lighting-mode">Output mode</h3>
      <div class="cards" role="radiogroup" aria-labelledby="lighting-mode">
        {#each MODES as m (m.id)}
          {@const tag = modeTag(m.id, mode, status)}
          <label>
            <input class="unseen" type="radio" name="lighting-mode" aria-describedby="lighting-mode-{m.id}" checked={mode === m.id} onchange={() => void pick({ field: 'mode', value: m.id })} />
            <span class="face card">
              <span class="name">{m.label}{#if tag !== ''}<span class="chip">{tag}</span>{/if}</span>
              <span id="lighting-mode-{m.id}" class="s-note">{m.hint}</span>
            </span>
          </label>
        {/each}
      </div>
      {@render refusal('mode')}

      <div class="sync">
        <div>
          <p class="line"><span class="s-title">Audio sync</span> <span role="status">{syncText(page, setup)}</span></p>
          <p class="s-note">Only WLED effects needs it. Setup changes the device: AudioReactive on, receiving on port {page.syncPort}. WLED may restart.</p>
        </div>
        <button type="button" class="s-btn" disabled={setup.busy || drafts.host.trim() === ''} onclick={setupAudioSync}>
          {setup.busy ? 'Setting up…' : 'Set up WLED audio sync'}
        </button>
      </div>
      {@render refusal('setup')}
      {#if !errors.setup && setup.failure !== ''}<p class="s-error" role="alert">{setup.failure}</p>{/if}
    </section>

    <section class="s-stack" aria-labelledby="lighting-pattern">
      <div class="s-row">
        <h3 id="lighting-pattern">Pixel pattern</h3>
        <span class="s-note">{status.effectiveMode === 'wledEffects' || mode === 'wledEffects' ? 'Not used by WLED effects; pick the effect in WLED.' : 'How OpenMixer pixels draws the mix, shown in your band colours.'}</span>
      </div>
      <div class="cards" role="radiogroup" aria-labelledby="lighting-pattern">
        {#each PATTERNS as p (p.id)}
          <label>
            <input class="unseen" type="radio" name="lighting-pattern" checked={pattern === p.id} onchange={() => void pick({ field: 'pattern', value: p.id })} />
            <span class="face card">
              <span class="name">{p.label}</span>
              {@render strip(stripLeds(SAMPLE, { ...plain, pattern: p.id }, page.bandColors.length), colours)}
            </span>
          </label>
        {/each}
      </div>
      {@render refusal('pattern')}
    </section>

    <section class="s-stack" aria-labelledby="lighting-flashing">
      <h3 id="lighting-flashing">Flashing</h3>
      {@render slider('maxFlashes', 'Maximum flashes per second', page.maxFlashes, page.limits.minFlashes, page.limits.maxFlashes, 1, '')}
      <p class="s-note">Flashing light can trigger seizures in people with photosensitive epilepsy; 3 is the usual guideline. This limits OpenMixer pixels and the peak sent to WLED, not the flashing of WLED's own effects.</p>
      {@render refusal('flashing')}
    </section>

    <details>
      <summary>
        <h3>Advanced</h3>
        {#if errors.audio || errors.pixels || errors.network}<span class="chip wrong">Needs a correction</span>{/if}
        {#each advancedChips(page) as chip (chip)}<span class="chip">{chip}</span>{/each}
      </summary>
      <div class="groups">
        <section class="group" aria-labelledby="lighting-audio">
          <h4 id="lighting-audio">Audio</h4>
          {@render slider('sensitivity', 'Sensitivity', page.sensitivity, page.limits.minSensitivity, page.limits.maxSensitivity, 1, '%')}
          {@render toggle('autoGain', page.autoGain, 'Automatic gain')}
          {@render refusal('audio')}
        </section>
        <section class="group" aria-labelledby="lighting-pixels">
          <h4 id="lighting-pixels">OpenMixer pixels</h4>
          {@render slider('brightness', 'Brightness', page.brightness, 0, 255, 1, '')}
          {@render slider('gamma', 'Gamma', page.gamma, page.limits.minGamma, page.limits.maxGamma, 0.1, '')}
          {@render slider('fps', 'Frames per second', page.fps, page.limits.minFps, page.limits.maxFps, 1, '')}
          {@render whole('ledCount', 'LED count (0: from WLED)', 0, page.limits.maxLeds)}
          {@render toggle('mirror', page.mirror, 'Mirror from the middle')}
          {@render toggle('reverse', page.reverse, 'Reverse direction')}
          {@render refusal('pixels')}
        </section>
        <section class="group" aria-labelledby="lighting-network">
          <h4 id="lighting-network">Network</h4>
          {@render whole('ddpPort', 'Pixel port (DDP)', 1, MAX_PORT)}
          {@render whole('syncPort', 'Audio sync port', 1, MAX_PORT)}
          {@render toggle('syncMulticast', page.syncMulticast, 'Audio sync by multicast')}
          <p class="s-note">Turn multicast off to send only to the address above, which helps on Wi-Fi.</p>
          {@render refusal('network')}
        </section>
      </div>
    </details>
  </div>
{:else if loadError !== ''}
  <p class="s-error" role="alert">{loadError}</p>
{:else}
  <p class="s-note">Loading lighting settings…</p>
{/if}

<style>
  .found {
    display: flex;
    flex-wrap: wrap;
    gap: var(--om-inner-gap);
    margin: 0;
    padding: 0;
    list-style: none;
  }

  /* The page folds by its own width: the dialog is narrower than the window. */
  .lighting {
    container-type: inline-size;
    --cap: var(--om-thumb-size);
  }

  h3,
  h4 {
    margin: 0;
    font-size: var(--om-type-body);
    font-weight: 500;
    color: var(--om-text-primary);
  }

  h4 {
    font-size: var(--om-type-label);
  }

  p {
    margin: 0;
  }

  /* shared.css clears the outline of these; the window's focus ring comes back here. */
  .s-btn:focus-visible,
  .s-field:focus-visible,
  .unseen:focus-visible + .face {
    outline: var(--om-focus-border-width) solid var(--om-focus-ring);
    outline-offset: var(--om-inset-small);
    box-shadow: none;
  }

  /* The console: a recessed instrument, status on top and the 16 channels under it. */
  .console {
    display: flex;
    flex-direction: column;
    gap: var(--om-inner-gap);
    padding: var(--om-gap);
    border: var(--om-border-width) solid var(--om-border);
    border-radius: var(--om-card-radius);
    background: var(--om-well);
  }

  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--om-gap);
  }

  .says {
    flex: 1;
    min-width: 24ch;
  }

  .state {
    font-family: var(--om-font-display);
    font-size: var(--om-type-headline);
    font-weight: 700;
    line-height: 1.2;
    color: var(--om-text-primary);
  }

  .state.failed {
    color: var(--om-danger);
  }

  .guide {
    color: var(--om-text-secondary);
  }

  /* Off is a ring, on is filled, so the lamp reads without its colour. */
  .lamp {
    flex: none;
    box-sizing: border-box;
    width: var(--om-type-headline);
    height: var(--om-type-headline);
    border: var(--om-inset-small) solid var(--om-border-strong);
    border-radius: 50%;
  }

  .lamp.starting {
    border-color: var(--om-text-primary);
    border-right-color: transparent;
  }

  .lamp.streaming {
    border-color: var(--om-sync-on);
    background: var(--om-sync-on);
  }

  .lamp.failed {
    border-color: var(--om-danger);
    background: var(--om-danger);
  }

  .address {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--om-inner-gap);
  }

  .address .s-field {
    flex: 1;
    min-width: 20ch;
    background: var(--om-surface);
  }

  .s-field[aria-invalid='true'] {
    border-color: var(--om-danger);
  }

  /* An empty field must not read as filled in. */
  .s-field::placeholder {
    color: var(--om-text-muted);
  }

  dl {
    display: grid;
    grid-template-columns: minmax(0, 5fr) repeat(2, minmax(0, 2fr)) minmax(0, 4fr) repeat(2, minmax(0, 2fr));
    gap: var(--om-inner-gap);
    margin: 0;
  }

  dt {
    font-size: var(--om-type-label);
    color: var(--om-text-muted);
  }

  /* One line each: a reading that changes must not move the channels from under the hand. */
  dd {
    margin: 0;
    overflow: hidden;
    color: var(--om-text-primary);
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .desk {
    display: flex;
    flex-direction: column;
    gap: var(--om-inset-large);
    padding-top: var(--om-inner-gap);
    border-top: var(--om-border-width) solid var(--om-border);
  }

  .readout {
    flex: 1;
  }

  /* As wide as the channels under it, so in the spectrum pattern each stands below its own LEDs. */
  .strip {
    display: flex;
  }

  .strip i {
    flex: 1;
    height: var(--om-gap);
    margin: 0 var(--om-meter-segment-gap) 0 0;
    border-radius: var(--om-meter-segment-gap);
    /* An unlit LED: grey in every theme, where a raised surface would be white in a light one. */
    background: var(--om-border);
    overflow: hidden;
  }

  .strip b {
    display: block;
    height: 100%;
    transition: opacity var(--om-motion-base-ms) linear;
  }

  .channels {
    display: grid;
    grid-template-columns: repeat(16, minmax(0, 1fr));
    row-gap: var(--om-inner-gap);
    padding-top: var(--om-inset-large);
  }

  .channel {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--om-inset-large);
    min-width: 0;
  }

  .channel .num {
    font-size: var(--om-type-label);
    color: var(--om-text-primary);
  }

  .channel .caption {
    color: var(--om-text-secondary);
  }

  .travel {
    --length: 128px;
    position: relative;
    width: 100%;
    height: var(--length);
  }

  /* Ends where the middle of the cap does, so the top of the light is the setting. */
  .slot {
    position: absolute;
    inset: calc(var(--cap) / 2) 30%;
    background: var(--om-surface);
    box-shadow: 0 0 0 var(--om-border-width) var(--om-border-strong);
  }

  .fill {
    --lit: var(--om-meter-segment);
    position: absolute;
    inset: auto 0 0;
    background: repeating-linear-gradient(to top, var(--hue) 0 var(--lit), transparent var(--lit) calc(var(--lit) + var(--om-meter-segment-gap)));
    transition: height var(--om-motion-base-ms) linear;
  }

  /* Under the hand, the light keeps up with the cap. */
  .manual .fill {
    transition: none;
  }

  input[type='range'] {
    appearance: none;
    height: var(--om-density-control-height);
    margin: 0;
    background: transparent;
    cursor: pointer;
  }

  /* A turned horizontal slider: drag, click and arrow keys work alike in every web view. */
  .travel input {
    position: absolute;
    top: 50%;
    left: 50%;
    width: var(--length);
    height: var(--om-min-pointer-target);
    transform: translate(-50%, -50%) rotate(-90deg);
    cursor: ns-resize;
  }

  /* Inside the travel, clear of the numbers at both ends. */
  .travel input:focus-visible {
    outline-offset: calc(-1 * var(--om-inset-small));
  }

  input[type='range']::-webkit-slider-thumb {
    appearance: none;
    box-sizing: border-box;
    width: var(--cap);
    height: var(--om-density-control-height);
    border: var(--om-border-width) solid var(--om-border-strong);
    border-radius: var(--om-control-radius);
    background:
      linear-gradient(var(--om-text-primary), var(--om-text-primary)) center / var(--om-inset-small) 70% no-repeat,
      var(--om-surface-raised);
    box-shadow: 0 0 var(--om-shadow-blur) var(--om-shadow);
  }

  input[type='range']:hover:not(:disabled)::-webkit-slider-thumb {
    background-color: var(--om-surface-hover);
    border-color: var(--om-text-primary);
  }

  /* Following the mix there is nothing to hold: the cap is only a mark at the manual level. */
  .travel input:disabled {
    cursor: default;
  }

  .travel input:disabled::-webkit-slider-thumb {
    border-color: transparent;
    background: linear-gradient(var(--om-text-muted), var(--om-text-muted)) center / var(--om-border-width) 100% no-repeat;
    box-shadow: none;
  }

  input[type='color'] {
    box-sizing: border-box;
    width: 70%;
    height: var(--om-density-control-height);
    padding: var(--om-inset-small);
    border: var(--om-border-width) solid var(--om-border-strong);
    border-radius: var(--om-control-radius);
    background: var(--om-surface);
    cursor: pointer;
  }

  input[type='color']::-webkit-color-swatch-wrapper {
    padding: 0;
  }

  input[type='color']::-webkit-color-swatch {
    border: 0;
    border-radius: 0;
  }

  /* Choices: a real radio button under each face, for the keyboard and screen readers. */
  label:has(> .unseen) {
    position: relative;
    display: block;
    cursor: pointer;
  }

  .unseen {
    position: absolute;
    inset: 0;
    margin: 0;
    opacity: 0;
    cursor: pointer;
  }

  .face {
    display: block;
    box-sizing: border-box;
    border: var(--om-border-width) solid var(--om-border-strong);
    border-radius: var(--om-control-radius);
    background: var(--om-surface);
    color: var(--om-text-secondary);
  }

  label:hover > .face {
    background: var(--om-surface-hover);
  }

  .unseen:checked + .face {
    border-color: var(--om-text-secondary);
    background: var(--om-surface-raised);
    color: var(--om-text-primary);
  }

  .segment {
    display: flex;
  }

  .segment .face {
    padding: var(--om-density-space-1) var(--om-gap);
    font-size: var(--om-type-label);
  }

  /* Only what is switched on lights up; Off and Live mix are the resting ends. */
  .segment .unseen:checked + .engaged {
    background: var(--om-text-primary);
    border-color: var(--om-text-primary);
    color: var(--om-on-accent);
  }

  .cards {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: var(--om-inner-gap);
  }

  .card {
    display: flex;
    flex-direction: column;
    gap: var(--om-inset-large);
    height: 100%;
    padding: var(--om-inner-gap);
  }

  .name {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--om-inner-gap);
    font-weight: 500;
  }

  /* The dot of the hidden radio button, so the choice does not rest on the border's tone. */
  .name::before {
    content: '';
    flex: none;
    box-sizing: border-box;
    width: var(--om-gap);
    height: var(--om-gap);
    border: var(--om-border-width) solid var(--om-border-strong);
    border-radius: 50%;
  }

  .unseen:checked + .face .name::before {
    border: var(--om-inset-large) solid var(--om-text-primary);
  }

  .chip {
    padding: 0 var(--om-inset-large);
    border: var(--om-border-width) solid var(--om-border);
    border-radius: var(--om-control-radius);
    background: var(--om-well);
    color: var(--om-text-secondary);
    font-size: var(--om-type-label);
    font-weight: 400;
  }

  .chip.wrong {
    border-color: var(--om-danger);
    color: var(--om-text-primary);
  }

  .sync {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--om-inner-gap) var(--om-gap);
  }

  .sync > div {
    flex: 1;
    min-width: 28ch;
  }

  .line {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: var(--om-inner-gap);
  }

  summary {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--om-inset-large);
    padding: var(--om-density-space-1) 0;
    cursor: pointer;
  }

  /* A flex summary has no marker of its own. */
  summary::before {
    content: '';
    border: var(--om-inset-large) solid transparent;
    border-left-color: var(--om-text-secondary);
  }

  details[open] > summary::before {
    transform: translateY(25%) rotate(90deg);
  }

  /* Open, the controls below say the same. */
  details[open] .chip:not(.wrong, .num) {
    display: none;
  }

  summary h3 {
    margin-right: var(--om-inner-gap);
  }

  .groups {
    display: grid;
    grid-template-columns: repeat(3, minmax(0, 1fr));
    gap: var(--om-gap);
    margin-top: var(--om-inner-gap);
  }

  .group {
    display: flex;
    flex-direction: column;
    gap: var(--om-inner-gap);
  }

  .setting {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    align-items: center;
    gap: var(--om-inset-small) var(--om-inner-gap);
  }

  .setting .s-field {
    width: 8ch;
  }

  .setting input[type='range'] {
    grid-column: 1 / -1;
    width: 100%;
    background: linear-gradient(var(--om-border-strong), var(--om-border-strong)) center / 100% var(--om-inset-small) no-repeat;
  }

  .setting input[type='range']::-webkit-slider-thumb {
    height: calc(var(--om-density-control-height) - var(--om-inset-large));
  }

  @container (max-width: 560px) {
    .cards,
    .groups {
      grid-template-columns: minmax(0, 1fr);
    }

    dl {
      grid-template-columns: repeat(3, minmax(0, 1fr));
    }
  }

  /* Two rows of eight, still low to high. */
  @container (max-width: 460px) {
    .channels {
      grid-template-columns: repeat(8, minmax(0, 1fr));
    }
  }
</style>
