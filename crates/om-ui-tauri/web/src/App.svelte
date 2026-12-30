<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { deckName } from './lib/a11y';
  import DeckHeader from './lib/deck/DeckHeader.svelte';
  import DeckPanel from './lib/deck/DeckPanel.svelte';
  import { deckOf } from './lib/deck/selected';
  import AutomixBar from './lib/header/AutomixBar.svelte';
  import { Header } from './lib/header/header.svelte';
  import { isRecordKey, takesTyping } from './lib/header/keys';
  import LatencyReadout from './lib/header/LatencyReadout.svelte';
  import LoudnessMeter from './lib/header/LoudnessMeter.svelte';
  import LaserBadge from './lib/header/LaserBadge.svelte';
  import RecordButton from './lib/header/RecordButton.svelte';
  import BroadcastButton from './lib/header/BroadcastButton.svelte';
  import { DeckData } from './lib/decks.svelte';
  import { artworks } from './lib/artworkCache.svelte';
  import { Instruments } from './lib/instruments.svelte';
  import FxStrip from './lib/fx/FxStrip.svelte';
  import { unitsOn } from './lib/fx/fx';
  import SamplerStrip from './lib/sampler/SamplerStrip.svelte';
  import { DECK_ATTRIBUTE, Loading } from './lib/loading.svelte';
  import { setText } from './lib/dom';
  import { benchStats, FrameRecorder } from './lib/bench';
  import { CONTROL_ATTRIBUTE, layoutMap } from './lib/drive';
  import {
    benchDone,
    samplerLoad,
    control,
    isSmokePlay,
    loadControls,
    recordToggle,
    ready,
    runConfig,
    startStream,
    themeCss,
    windowResized,
    saveNotice,
    uiLayout,
    dvsStatus,
    type Controls,
    type DvsStatus,
  } from './lib/ipc';
  import { themeEpoch } from './lib/themeEpoch.svelte';
  import SettingsOverlay from './lib/settings/SettingsOverlay.svelte';
  import Button from './lib/controls/Button.svelte';
  import Library from './lib/library/Library.svelte';
  import Mixer from './lib/mixer/Mixer.svelte';
  import { firstSnapshot, type Snapshot } from './lib/packet';
  import { afterFirstPaint } from './lib/paint';
  import { applyThemeCss } from './lib/theme';
  import { ticker } from './lib/ticker';
  import LaneSlider from './lib/waveform/LaneSlider.svelte';
  import { LaneSliders } from './lib/waveform/sliders.svelte';
  import Waveforms from './lib/waveform/Waveforms.svelte';

  // The slice shows two decks and their two channels.
  const DECKS = [0, 1];
  // The page's grid areas of deck A and deck B.
  const SIDES = ['a', 'b'];
  // A bench run lets the window settle after its first snapshot before it records.
  const BENCH_WARM_UP_MS = 3000;
  // A drive run measures its controls again this long after the last resize.
  const RESIZE_SETTLE_MS = 250;

  // The layout waits for the theme, so the first paint is already in the theme's colours.
  let themed = $state(false);
  // The deck last pressed or focused: a marker only, nothing routes to it.
  let selectedDeck = $state(DECKS[0]);
  const pickDeck = (event: Event) => (selectedDeck = deckOf(event.target) ?? selectedDeck);
  // Raw: a snapshot is replaced whole 30 times a second, never mutated.
  let snapshot: Snapshot | null = $state.raw(null);
  let controls: Controls = $state.raw({});
  // The lanes' frame cap; the shell's `--ui-fps-cap` replaces the default.
  let fpsCap = $state(60);
  // The mock-device notice, when the run has one (`om_ui::labels`, by GPUI's rule).
  let banner: string | null = $state(null);
  const decks = new DeckData();
  // The sampler's pads and each deck's stems, as the shell reports them.
  const instruments = new Instruments();
  // The sampler drawer over the foot of the waveforms.
  let samplerOpen = $state(false);
  // The FX strip between the decks and the library.
  let fxOpen = $state(false);
  // Shown on the closed strip's button too: a forgotten echo must not hide behind it.
  const fxOn = $derived(unitsOn(instruments.fx));
  // Deck A's drawer starts on stems for a staged scene.
  let openStems = $state(false);
  // After a theme switch the decks read their ink again.
  let seenEpoch = themeEpoch.n;
  $effect(() => {
    const epoch = themeEpoch.n;
    if (epoch === seenEpoch) return;
    seenEpoch = epoch;
    decks.reloadInks();
  });
  // The open dialog, files dropped on a deck, and why a load failed.
  const loading = new Loading();
  // A file dropped on the sampler lands on the pad under it, else on the selected pad.
  loading.onDrop = (path, x, y) => {
    const el = document.elementFromPoint(x, y);
    // The Video settings page takes its own drops; they must not also load a deck behind it.
    if (el?.closest('[data-video-page]')) return true;
    if (!el?.closest('[data-sampler]')) return false;
    const hit = el.closest('[data-pad]')?.getAttribute('data-pad');
    const pad = hit === null || hit === undefined ? instruments.sampler?.selected : Number(hit);
    if (pad !== undefined) samplerLoad(pad, path);
    return true;
  };
  // The top bar's Automix strip and Record button.
  const header = new Header();
  // A banner up while no device runs says why, so it goes once one does.
  let silent = false;
  $effect(() => {
    const running = header.state?.audio.running;
    if (running === false) silent = true;
    else if (running && silent) banner = null;
  });
  // Each lane's keyboard slider follows its deck's overview in the tab order.
  const sliders = new LaneSliders();
  // The settings overlay.
  let settingsOpen = $state(false);
  // The tab a `--settings[=TAB]` run opens; undefined opens Audio for the Settings button.
  let settingsPage = $state<string | undefined>(undefined);
  // The library band under the decks; the top bar's Library button hides it and the stage grows.
  let libraryShown = $state(true);
  let hud: HTMLElement | undefined = $state();
  // The frame counter, only for a bench run or `--debug-panel`.
  let hudShown = $state(false);
  // Resolves once deck A reports a loaded track (the smoke run's round trip waits for it).
  let deckALoaded: (() => void) | null = null;

  function stream(onFirst: (s: Snapshot) => void): Promise<void> {
    return startStream((s) => {
      snapshot = s;
      if (deckALoaded && s.decks[0]?.loaded) {
        deckALoaded();
        deckALoaded = null;
      }
      onFirst(s);
    });
  }

  // A smoke run with a library proves the write path: deck A's play reaches the engine.
  async function smokePlay(): Promise<void> {
    await new Promise<void>((resolve) => {
      if (snapshot?.decks[0]?.loaded) resolve();
      else deckALoaded = resolve;
    });
    await control('deck0.play', 1);
  }

  const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

  // Records the drawn frames for `seconds` after a warm-up, then hands the result to the shell.
  async function bench(seconds: number): Promise<void> {
    const recorder = new FrameRecorder(seconds);
    await sleep(BENCH_WARM_UP_MS);
    ticker.record(recorder);
    await sleep(seconds * 1000);
    ticker.record(null);
    const playing = snapshot?.decks.filter((d) => d.playing).length ?? 0;
    const viewport: [number, number, number] = [window.innerWidth, window.innerHeight, window.devicePixelRatio || 1];
    await benchDone(benchStats(recorder, { benchSeconds: seconds, fpsCap, viewport, decksPlaying: playing }));
  }

  // `--ui-drive-out`: the controls' rectangles for an outside driver, once the layout settled.
  function sendLayout(): void {
    const map = layoutMap(document.querySelectorAll(`[${CONTROL_ATTRIBUTE}]`), window);
    uiLayout(map).catch((error: unknown) => console.error('openmixer: layout map', error));
  }

  // After the first snapshot (the lanes size themselves from it) and the fonts, then on resize.
  async function drive(first: Promise<Snapshot>): Promise<void> {
    await first;
    await document.fonts.ready;
    await afterFirstPaint();
    await afterFirstPaint();
    sendLayout();
    let timer: ReturnType<typeof setTimeout> | undefined;
    window.addEventListener('resize', () => {
      clearTimeout(timer);
      timer = setTimeout(sendLayout, RESIZE_SETTLE_MS);
    });
  }

  // The density follows the window: the shell answers a new theme only when it changes.
  async function fitDensity(): Promise<void> {
    try {
      const css = await windowResized(window.innerWidth, window.innerHeight);
      if (!css) return;
      applyThemeCss(document, css);
      themeEpoch.n++;
    } catch (error) {
      console.error('openmixer: window size', error);
    }
  }

  // The turntable's deck shows its state; polled, as a controller can change the mode too.
  const DVS_POLL_MS = 250;
  let dvs: DvsStatus | null = $state.raw(null);
  onMount(() => {
    const timer = setInterval(() => {
      dvsStatus().then(
        (status) => (dvs = status.enabled ? status : null),
        () => (dvs = null),
      );
    }, DVS_POLL_MS);
    return () => clearInterval(timer);
  });

  // A change that did not reach the disk, said until one does.
  const SAVE_CHECK_MS = 1000;
  let unsaved: string | null = $state(null);
  onMount(() => {
    const timer = setInterval(() => {
      saveNotice().then((said) => (unsaved = said), () => {});
    }, SAVE_CHECK_MS);
    return () => clearInterval(timer);
  });

  async function start(): Promise<void> {
    try {
      const config = await runConfig();
      fpsCap = config.fpsCap;
      banner = config.banner;
      hudShown = config.hud;
      samplerOpen = config.samplerOpen;
      fxOpen = config.fxOpen;
      if (config.stemsTab) openStems = true;
      if (config.settingsTab) {
        settingsPage = config.settingsTab;
        settingsOpen = true;
      }
      if (config.hud) ticker.onHud((text) => setText(hud, text));
      applyThemeCss(document, await themeCss());
      await fitDensity();
      let fit: ReturnType<typeof setTimeout> | undefined;
      window.addEventListener('resize', () => {
        clearTimeout(fit);
        fit = setTimeout(() => void fitDensity(), RESIZE_SETTLE_MS);
      });
      controls = await loadControls().catch((error: unknown) => {
        console.error('openmixer: no control list', error);
        return {};
      });
      themed = true;
      await afterFirstPaint();
      const first = firstSnapshot(stream);
      // A smoke run proves the stream: it reports ready only after a valid packet arrives.
      if (config.smoke) {
        await first;
        if (await isSmokePlay()) await smokePlay();
      } else first.catch((error: unknown) => console.error('openmixer: the stream did not start', error));
      if (config.drive) drive(first).catch((error: unknown) => console.error('openmixer: drive', error));
      await ready();
      if (config.benchSeconds !== null) {
        await first;
        await bench(config.benchSeconds);
      }
    } catch (error) {
      console.error('openmixer: the shell did not start', error);
    }
  }

  // Settings is modal: what had the keyboard gets it back when it closes.
  let opener: HTMLElement | null = null;

  function openSettings(): void {
    opener = document.activeElement as HTMLElement | null;
    settingsPage = undefined;
    settingsOpen = true;
  }

  async function closeSettings(): Promise<void> {
    settingsOpen = false;
    settingsPage = undefined;
    // `inert` has to be gone before anything behind the dialog can take the focus.
    await tick();
    opener?.focus();
  }

  // `r` toggles recording, unless a text field takes the key (the Settings card, a search box).
  function recordKey(event: KeyboardEvent): void {
    // The mixer behind the dialog takes no keys.
    if (settingsOpen) return;
    if (!header.state || !isRecordKey(event) || takesTyping(event.target as HTMLElement | null)) return;
    event.preventDefault();
    void header.press(recordToggle);
  }

  onMount(() => {
    const stop = decks.start(DECKS.length);
    const stopArtwork = artworks.start().catch((error: unknown) => {
      console.error('openmixer: artwork', error);
      return () => {};
    });
    const stopLoading = loading.start(DECKS.length).catch((error: unknown) => {
      console.error('openmixer: file loading', error);
      return () => {};
    });
    const stopInstruments = instruments.start(DECKS.length).catch((error: unknown) => {
      console.error('openmixer: sampler and stems', error);
      return () => {};
    });
    void start();
    const stopHeader = header.start();
    return () => {
      void stopInstruments.then((unlisten) => unlisten());
      void stopArtwork.then((unlisten) => unlisten());
      stopHeader();
      void stop.then((unlisten) => unlisten());
      void stopLoading.then((unlisten) => unlisten());
    };
  });
</script>

<svelte:window onkeydown={recordKey} onpointerdowncapture={pickDeck} onfocusin={pickDeck} />

{#if themed}
  <!-- Source order is the reading and Tab order (deck A, mixer, deck B; a deck's header before its
       panel); the grid areas put each region in its row. -->
  <main class="shell" class:library-hidden={!libraryShown} class:fx-open={fxOpen} inert={settingsOpen}>
    <header class="top-bar">
      <h1 class="wordmark">OPENMIXER</h1>
      <!-- Beside the wordmark, where a narrow bar cannot push it out. -->
      {#if header.state?.laserArmed}<LaserBadge {header} />{/if}
      <button
        type="button"
        class="drawer-toggle"
        class:on={samplerOpen}
        aria-pressed={samplerOpen}
        aria-controls="sampler-drawer"
        onclick={() => (samplerOpen = !samplerOpen)}
      >
        Sampler
      </button>
      <button
        type="button"
        class="drawer-toggle"
        class:on={fxOpen}
        aria-pressed={fxOpen}
        aria-controls="fx-strip"
        aria-label={fxOn > 0 ? `FX, ${fxOn} running` : 'FX'}
        onclick={() => (fxOpen = !fxOpen)}
      >
        FX{#if fxOn > 0}<span class="count num">{fxOn}</span>{/if}
      </button>
      {#if header.state}<AutomixBar bar={header.state.automix} {header} />{/if}
      <Button on={libraryShown} pressed={libraryShown} onpress={() => (libraryShown = !libraryShown)}>Library</Button>
      <!-- Desktop notifications can be off or hidden behind a full screen; this cannot. -->
      {#if header.state?.audio.notice && !header.state.audio.running}
        <!-- No sound at all comes before anything else. -->
        {@const lost = header.state.audio.notice}
        <p class="notice alert" role="alert" title={lost}>{lost}</p>
      {:else if header.state && (header.state.broadcast.reconnecting || header.state.broadcast.failed)}
        {@const bar = header.state.broadcast}
        <p class="notice alert" role="alert" title={bar.error}>
          {bar.failed ? `Broadcast failed: ${bar.error}` : 'Broadcast connection lost. Reconnecting…'}
        </p>
      {:else if unsaved}
        <p class="notice alert" role="alert" title={unsaved}>{unsaved}</p>
      {:else if header.failure}
        <p class="notice alert" role="alert" title={header.failure}>{header.failure}</p>
      {:else if header.state?.audio.notice}
        <p class="notice alert" role="status" title={header.state.audio.notice}>{header.state.audio.notice}</p>
      {:else if banner}
        <p class="notice" role="status" title={banner}>{banner}</p>
      {/if}
      <!-- A frame counter for whoever tunes the window, not part of the instrument. -->
      {#if hudShown}<span class="hud num" bind:this={hud} aria-hidden="true"></span>{/if}
      {#if header.state}
        <LatencyReadout bar={header.state.audio} />
        <LoudnessMeter meter={header.state.loudness} {header} />
        <RecordButton bar={header.state.record} {header} />
        <BroadcastButton bar={header.state.broadcast} {header} />
      {/if}
      <button type="button" class="settings-button" onclick={openSettings}>Settings</button>
    </header>
    {#snippet deckRegions(deck: number)}
      <section
        class="region"
        class:selected={selectedDeck === deck}
        style:--hue="var(--om-accent-{deck})"
        style:grid-area="head-{SIDES[deck]}"
        aria-label="{deckName(deck)} track"
        {...{ [DECK_ATTRIBUTE]: deck }}
      >
        <DeckHeader
          {deck}
          info={decks.infos[deck] ?? null}
          ink={decks.inks[deck] ?? null}
          {snapshot}
          mirrored={deck === 1}
          dropping={loading.target === deck}
          note={loading.notes[deck] ?? null}
          onload={() => void loading.choose(deck).catch((error: unknown) => console.error('openmixer: open', error))}
        />
      </section>
      <LaneSlider {deck} {sliders} />
      <section
        class="region"
        class:selected={selectedDeck === deck}
        style:--hue="var(--om-accent-{deck})"
        style:grid-area="deck-{SIDES[deck]}"
        aria-label="{deckName(deck)} controls"
        {...{ [DECK_ATTRIBUTE]: deck }}
      >
        <DeckPanel
          {deck}
          {controls}
          info={decks.infos[deck] ?? null}
          ink={decks.inks[deck] ?? null}
          {snapshot}
          stems={instruments.stems[deck] ?? null}
          startOnStems={deck === 0 && openStems}
          mirrored={deck === 1}
          dvs={dvs?.deck === deck ? dvs : null}
        />
      </section>
    {/snippet}
    {@render deckRegions(DECKS[0])}
    <section class="region mixer" aria-label="Mixer">
      <Mixer {controls} {snapshot} />
    </section>
    {@render deckRegions(DECKS[1])}
    <section class="waveforms" aria-label="Waveforms">
      <Waveforms {snapshot} {fpsCap} {sliders} />
    </section>
    {#if samplerOpen}
      <section class="sampler-drawer" id="sampler-drawer" aria-label="Sampler">
        <SamplerStrip sampler={instruments.sampler} blocked={settingsOpen} onclose={() => (samplerOpen = false)} />
      </section>
    {/if}
    {#if fxOpen}
      <section class="fx-strip" id="fx-strip" aria-label="Effects">
        <FxStrip racks={instruments.fx} {controls} stamp={snapshot?.receivedAt ?? 0} />
      </section>
    {/if}
    {#if libraryShown}
      <section class="region library-band" aria-label="Library band" data-control="library.band">
        <Library />
      </section>
    {/if}
  </main>
  {#if settingsOpen}<SettingsOverlay initialPage={settingsPage} notice={unsaved} deckCount={DECKS.length} onclose={closeSettings} />{/if}
{/if}

<style>
  /* The border colour shows only in the gaps, as the lines between regions. */
  .shell {
    display: grid;
    /* The two middle columns are the mixer (492 px with the line between them); a deck's header
       runs to the centre line over half of it. */
    grid-template-columns: minmax(0, 1fr) 246px 245px minmax(0, 1fr);
    grid-template-rows: 44px 104px minmax(150px, 0.6fr) 372px minmax(220px, 1fr);
    grid-template-areas:
      'top top top top'
      'head-a head-a head-b head-b'
      'wave wave wave wave'
      'deck-a mixer mixer deck-b'
      'lib lib lib lib';
    gap: var(--om-border-width);
    height: 100%;
    background: var(--om-border);
  }

  /* The library hidden (the top bar's button): the stage takes its height. */
  /* The selected deck's edge is its own hue mixed into the line colour; an outline, so the deck's
     own faces cannot cover it. */
  .region.selected {
    outline: var(--om-focus-border-width) solid
      color-mix(in srgb, var(--hue) calc(var(--om-deck-selected-alpha) * 100%), var(--om-border));
    outline-offset: calc(-1 * var(--om-focus-border-width));
  }

  .shell.library-hidden {
    grid-template-rows: 44px 104px minmax(180px, 1fr) 372px;
  }

  /* The FX strip is a row of its own that the library gives up, so it covers neither a playhead nor
     the transport, and the sampler drawer stays free to open beside it. The waveforms keep the
     height they have in the opening window, so the decks do not move under the DJ's hand. */
  .shell.fx-open {
    grid-template-rows: 44px 104px minmax(163px, 0.6fr) 372px auto minmax(0, 1fr);
    grid-template-areas:
      'top top top top'
      'head-a head-a head-b head-b'
      'wave wave wave wave'
      'deck-a mixer mixer deck-b'
      'fx fx fx fx'
      'lib lib lib lib';
  }

  .shell.fx-open.library-hidden {
    grid-template-rows: 44px 104px minmax(163px, 1fr) 372px auto 0;
  }

  .fx-strip {
    display: grid;
    grid-area: fx;
    grid-template-columns: subgrid;
    min-width: 0;
  }

  .fx-strip > :global(*) {
    grid-column: 1 / -1;
  }

  .fx-open .library-band {
    overflow: hidden;
  }

  .library-band {
    grid-area: lib;
  }

  .top-bar {
    grid-area: top;
    display: flex;
    align-items: center;
    justify-content: space-between;
    position: relative;
    padding: 0 var(--om-gap);
    background: var(--om-surface);
  }

  .wordmark {
    margin: 0;
    font-family: var(--om-font-display);
    font-weight: 700;
    font-size: var(--om-type-headline);
    letter-spacing: 0.14em;
    color: var(--om-text-primary);
  }

  /* Centred on the bar whatever sits either side of it; one line, cut with an ellipsis. */
  .notice {
    position: absolute;
    left: 50%;
    transform: translateX(-50%);
    max-width: 50%;
    margin: 0;
    padding: var(--om-density-space-1) var(--om-inner-gap);
    overflow: hidden;
    border: 1px solid var(--om-border);
    border-radius: var(--om-control-radius);
    background: var(--om-surface-raised);
    color: var(--om-text-secondary);
    font-size: var(--om-type-label);
    white-space: nowrap;
    text-overflow: ellipsis;
  }
  .alert {
    border-color: var(--om-warning);
    color: var(--om-warning);
  }


  .drawer-toggle {
    margin-left: var(--om-gap);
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
    cursor: pointer;
  }

  .drawer-toggle.on {
    color: var(--om-text-primary);
    border-color: var(--om-text-muted);
    background: var(--om-surface-hover);
    box-shadow: inset 0 calc(-1 * var(--om-inset-small)) 0 currentColor;
  }

  .count {
    margin-left: var(--om-density-space-2);
    padding: 0 var(--om-density-space-2);
    border-radius: var(--om-control-radius);
    background: var(--om-text-primary);
    color: var(--om-surface);
  }

  /* Over the foot of the waveforms, in the same grid area, so opening it moves nothing else. */
  .sampler-drawer {
    grid-area: wave;
    align-self: end;
    z-index: 5;
    height: min(180px, 100%);
    min-height: 0;
  }

  .settings-button {
    margin-left: var(--om-gap);
    padding: var(--om-density-space-1) var(--om-inner-gap);
    border: 1px solid var(--om-border-strong);
    border-radius: var(--om-control-radius);
    background: var(--om-surface-raised);
    color: var(--om-text-secondary);
    font: inherit;
    font-size: var(--om-type-label);
    cursor: pointer;
  }

  .settings-button:focus-visible {
    outline: none;
    box-shadow: var(--om-focus-ring);
  }

  .hud {
    color: var(--om-text-muted);
    font-size: var(--om-type-numeral);
  }

  /* One component fills each region. */
  .region {
    display: grid;
    min-width: 0;
    min-height: 0;
  }

  .mixer {
    grid-area: mixer;
  }

  .waveforms {
    grid-area: wave;
    min-height: 0;
    background: var(--om-well);
  }

  /* A short window (1280 x 720 and 800, 1366 x 768): the rows above the library give up height, so
     it keeps its search row and at least four tracks. */
  @media (max-height: 899px) {
    .shell {
      grid-template-rows: 44px 82px minmax(72px, 0.6fr) 304px minmax(214px, 1fr);
    }

    .shell.library-hidden {
      grid-template-rows: 44px 82px minmax(120px, 1fr) 304px;
    }

    .shell.fx-open {
      grid-template-rows: 44px 82px minmax(72px, 0.6fr) 304px auto minmax(0, 1fr);
    }

    .shell.fx-open.library-hidden {
      grid-template-rows: 44px 82px minmax(72px, 1fr) 304px auto 0;
    }
  }
</style>
