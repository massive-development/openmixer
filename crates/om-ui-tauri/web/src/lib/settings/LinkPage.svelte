<script lang="ts">
  import { onMount } from 'svelte';
  import { linkChange, linkSettings, linkStatus, type LinkChange, type LinkPage } from '../ipc';
  import { serialQueue } from './lighting';
  import { leadText, linkText } from './link';
  import { singleFlight } from './video';
  import './shared.css';
  import './outputs.css';

  const STATUS_MS = 500;

  let page: LinkPage | null = $state(null);
  let error = $state('');
  // Rebuilds the controls after a refusal: an unchanged stored value would not redraw them.
  let refusals = $state(0);
  let edits = 0;
  const queue = serialQueue();

  function send(change: LinkChange): void {
    edits += 1;
    void queue(async () => {
      try {
        page = await linkChange(change);
        error = '';
      } catch (e) {
        page = await linkSettings().catch(() => page);
        error = String(e);
        refusals += 1;
      }
    });
  }

  const poll = singleFlight(async () => {
    if (document.hidden || !page) return;
    const before = edits;
    try {
      const status = await linkStatus();
      if (before === edits) page.status = status;
    } catch (e) {
      error = String(e);
    }
  });

  onMount(() => {
    linkSettings().then(
      (p) => (page = p),
      (e: unknown) => (error = String(e)),
    );
    const timer = setInterval(() => void poll(), STATUS_MS);
    return () => clearInterval(timer);
  });
</script>

{#if page}
  {#key refusals}
  <div class="s-stack">
    <div class="o-head">
      <p class="o-state" role="status">{linkText(page.status)}</p>
      <label class="s-check">
        <input type="checkbox" checked={page.enabled} onchange={(e) => send({ field: 'enable', value: e.currentTarget.checked })} />
        <span>Share the beat over Ableton Link</span>
      </label>
    </div>
    <p class="s-note">Lighting, video and music software on this network that supports Link can follow your tempo and bar.</p>
    {#if leadText(page.status) !== ''}<p class="s-note">{leadText(page.status)}</p>{/if}
    {#if page.status.error !== null}<p class="s-error" role="alert">{page.status.error}</p>{/if}
    {#if error !== ''}<p class="s-error" role="alert">{error}</p>{/if}

    <div class="o-fields">
      <label class="o-field">
        <span class="s-title">Timing offset: {page.offsetMs} ms</span>
        <input type="range" min={-page.maxOffsetMs} max={page.maxOffsetMs} value={page.offsetMs} onchange={(e) => send({ field: 'offset', value: Number(e.currentTarget.value) })} />
      </label>
    </div>
    <p class="s-note">The beat already allows for your sound card's delay. Move this right if the lights are ahead of the music, left if they are behind.</p>

    <h3 class="o-title">OpenMixer leads</h3>
    <p class="s-note">Turning this on moves every app in the Link session to the beat of the deck being heard. Nothing in the session can change your decks. The deck needs a beat grid.</p>
    <p class="s-note">Link carries timing only. Do not use it as a safety system.</p>
  </div>
  {/key}
{:else if error !== ''}
  <p class="s-error" role="alert">{error}</p>
{:else}
  <p class="s-note">Loading Link settings…</p>
{/if}
