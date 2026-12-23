<script lang="ts">
  import { onMount } from 'svelte';
  import { videoChange, videoFrame, videoSettings, videoStatus, type VideoChange, type VideoPage, type VideoStatus } from '../ipc';
  import { deckText, frameBlob, outputText, singleFlight, typedNumber } from './video';
  import './shared.css';

  /** Status reads, about 4 a second. */
  const STATUS_MS = 250;
  /** Preview reads, about 8 a second. */
  const PREVIEW_MS = 125;

  let page: VideoPage | null = $state(null);
  let status: VideoStatus | null = $state(null);
  let preview: string | null = $state(null);
  // Text as typed; applied on Enter or when the field loses focus.
  let pathA = $state('');
  let pathB = $state('');
  let offsetA = $state('');
  let offsetB = $state('');
  let width = $state('');
  let height = $state('');
  let fps = $state('');
  let error: string | null = $state(null);
  let busy = $state(false);
  let shownFrame = 0;
  let closed = false;

  /** Swaps the previewed frame, freeing the one it replaces. */
  function setPreview(url: string | null): void {
    if (preview) URL.revokeObjectURL(preview);
    preview = url;
  }

  function show(p: VideoPage): void {
    page = p;
    pathA = p.deckAPath;
    pathB = p.deckBPath;
    offsetA = String(p.deckAOffsetSeconds);
    offsetB = String(p.deckBOffsetSeconds);
    width = String(p.width);
    height = String(p.height);
    fps = String(p.fps);
  }

  async function change(c: VideoChange): Promise<void> {
    busy = true;
    try {
      show(await videoChange(c));
      error = null;
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  function applyPath(field: 'deckAPath' | 'deckBPath', value: string): void {
    if (page && value !== page[field]) void change({ field, value });
  }

  function applyNumber(field: 'deckAOffsetSeconds' | 'deckBOffsetSeconds' | 'width' | 'height' | 'fps', text: string): void {
    if (!page) return;
    const typed = typedNumber(text);
    const whole = field === 'width' || field === 'height' || field === 'fps';
    if (typed === null || (whole && !Number.isInteger(typed))) {
      error = whole ? 'Enter a whole number.' : 'Enter a number of seconds, 0 or more.';
      return;
    }
    if (typed !== page[field]) void change({ field, value: typed });
  }

  function onEnter(event: KeyboardEvent, apply: () => void): void {
    if (event.key === 'Enter') apply();
  }

  const pollStatus = singleFlight(async () => {
    if (document.hidden || busy) return;
    try {
      status = await videoStatus();
      // A controller can switch video while the page is open; the typed fields stay as they are.
      if (page && status.enabled !== page.enabled) page = { ...page, enabled: status.enabled };
    } catch (e) {
      error = String(e);
    }
  });

  const pollFrame = singleFlight(async () => {
    if (document.hidden) return;
    if (!page?.enabled) {
      setPreview(null);
      shownFrame = 0;
      return;
    }
    try {
      const next = await videoFrame();
      if (closed) return;
      if (!next) setPreview(null);
      else if (next.frame !== shownFrame) setPreview(URL.createObjectURL(frameBlob(next)));
      shownFrame = next?.frame ?? 0;
    } catch (e) {
      error = String(e);
    }
  });

  onMount(() => {
    videoSettings().then(show, (e: unknown) => (error = String(e)));
    void pollStatus();
    const statusTimer = setInterval(() => void pollStatus(), STATUS_MS);
    const frameTimer = setInterval(() => void pollFrame(), PREVIEW_MS);
    return () => {
      closed = true;
      clearInterval(statusTimer);
      clearInterval(frameTimer);
      setPreview(null);
    };
  });
</script>

{#if page}
  <div class="s-stack">
    <label class="s-check">
      <input type="checkbox" checked={page.enabled} disabled={busy} onchange={(e) => void change({ field: 'enabled', value: e.currentTarget.checked })} />
      <span>Mix video clips with decks A and B</span>
    </label>

    <section class="monitor" aria-label="Video output">
      <div class="screen" style:aspect-ratio="{page.width} / {page.height}">
        {#if preview}
          <img src={preview} alt="Mixed video output" />
        {:else}
          <p class="s-note">{page.enabled ? 'Waiting for the first frame' : 'Video is off'}</p>
        {/if}
      </div>
      {#if status}
        <div class="s-stack readout">
          <p class="s-title" role="status">{outputText(status)}</p>
          <dl>
            {#each [{ name: 'Deck A', deck: status.deckA }, { name: 'Deck B', deck: status.deckB }] as row (row.name)}
              <dt>{row.name}</dt>
              <dd>
                {status.enabled ? deckText(row.deck.state) : 'Off'}
                {#if row.deck.error}<span class="s-error">{row.deck.error}</span>{/if}
              </dd>
            {/each}
          </dl>
          {#if status.hint}<p class="s-error">{status.hint}</p>{/if}
          <p class="s-note">The crossfader fades from deck A's clip to deck B's.</p>
        </div>
      {/if}
    </section>

    {#if error}<p class="s-error" role="alert">{error}</p>{/if}

    <form class="fields" onsubmit={(e) => e.preventDefault()} aria-busy={busy}>
      <label class="s-title" for="video-path-a">Deck A clip</label>
      <input
        id="video-path-a"
        class="s-field"
        type="text"
        spellcheck="false"
        aria-describedby="video-path-note"
        bind:value={pathA}
        readonly={busy}
        onblur={() => applyPath('deckAPath', pathA)}
        onkeydown={(e) => onEnter(e, () => applyPath('deckAPath', pathA))}
      />
      <label class="s-title" for="video-offset-a">Deck A starts at (seconds)</label>
      <input
        id="video-offset-a"
        class="s-field"
        type="text"
        inputmode="decimal"
        aria-describedby="video-offset-note"
        bind:value={offsetA}
        readonly={busy}
        onblur={() => applyNumber('deckAOffsetSeconds', offsetA)}
        onkeydown={(e) => onEnter(e, () => applyNumber('deckAOffsetSeconds', offsetA))}
      />
      <label class="s-title" for="video-path-b">Deck B clip</label>
      <input
        id="video-path-b"
        class="s-field"
        type="text"
        spellcheck="false"
        aria-describedby="video-path-note"
        bind:value={pathB}
        readonly={busy}
        onblur={() => applyPath('deckBPath', pathB)}
        onkeydown={(e) => onEnter(e, () => applyPath('deckBPath', pathB))}
      />
      <label class="s-title" for="video-offset-b">Deck B starts at (seconds)</label>
      <input
        id="video-offset-b"
        class="s-field"
        type="text"
        inputmode="decimal"
        aria-describedby="video-offset-note"
        bind:value={offsetB}
        readonly={busy}
        onblur={() => applyNumber('deckBOffsetSeconds', offsetB)}
        onkeydown={(e) => onEnter(e, () => applyNumber('deckBOffsetSeconds', offsetB))}
      />
      <label class="s-title" for="video-width">Output width × height</label>
      <span class="s-row">
        <input
          id="video-width"
          class="s-field"
          type="text"
          inputmode="numeric"
          size="5"
          title="{page.minWidth} to {page.maxWidth}"
          bind:value={width}
          readonly={busy}
          onblur={() => applyNumber('width', width)}
          onkeydown={(e) => onEnter(e, () => applyNumber('width', width))}
        />
        <span class="s-note" aria-hidden="true">×</span>
        <input
          class="s-field"
          type="text"
          inputmode="numeric"
          size="5"
          aria-label="Output height"
          title="{page.minHeight} to {page.maxHeight}"
          bind:value={height}
          readonly={busy}
          onblur={() => applyNumber('height', height)}
          onkeydown={(e) => onEnter(e, () => applyNumber('height', height))}
        />
      </span>
      <label class="s-title" for="video-fps">Frames per second</label>
      <span class="s-row">
        <input
          id="video-fps"
          class="s-field"
          type="text"
          inputmode="numeric"
          size="5"
          title="{page.minFps} to {page.maxFps}"
          bind:value={fps}
          readonly={busy}
          onblur={() => applyNumber('fps', fps)}
          onkeydown={(e) => onEnter(e, () => applyNumber('fps', fps))}
        />
      </span>
    </form>

    <div class="s-row">
      <label class="s-check">
        <input type="checkbox" checked={page.loopClips} disabled={busy} onchange={(e) => void change({ field: 'loopClips', value: e.currentTarget.checked })} />
        <span>Loop clips</span>
      </label>
      <button type="button" class="s-btn" disabled={busy || !page.enabled} onclick={() => void change({ field: 'reload' })}>Reload clips</button>
    </div>
    <p class="s-note" id="video-path-note">
      A clip is a PNG picture, a folder of PNG frames (played in name order at the output rate) or a video file, which needs the ffmpeg program.
    </p>
    <p class="s-note" id="video-offset-note">The first frame shows when the deck reaches the start time. Video has no sound.</p>
  </div>
{:else if error}
  <p class="s-error" role="alert">{error}</p>
{:else}
  <p class="s-note">Loading video settings…</p>
{/if}

<style>
  .monitor {
    display: grid;
    grid-template-columns: minmax(0, 3fr) minmax(0, 2fr);
    align-items: start;
    gap: var(--om-gap);
  }

  .screen {
    display: grid;
    place-items: center;
    overflow: hidden;
    border: 1px solid var(--om-border);
    border-radius: var(--om-control-radius);
    background: var(--om-well);
  }

  img {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: contain;
  }

  .readout {
    gap: var(--om-inner-gap);
  }

  dl {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    gap: var(--om-density-space-1) var(--om-gap);
    margin: 0;
    font-size: var(--om-type-label);
  }

  dt {
    color: var(--om-text-secondary);
  }

  dd {
    display: flex;
    flex-direction: column;
    margin: 0;
    color: var(--om-text-primary);
    overflow-wrap: anywhere;
  }

  .fields {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    align-items: center;
    gap: var(--om-inner-gap) var(--om-gap);
  }
</style>
