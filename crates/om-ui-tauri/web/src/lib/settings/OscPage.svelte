<script lang="ts">
  import { onMount } from 'svelte';
  import { oscChange, oscSettings, oscStatus, type OscChange, type OscPage } from '../ipc';
  import { serialQueue, typedWhole } from './lighting';
  import { outputText } from './outputs';
  import { singleFlight } from './video';
  import './shared.css';
  import './outputs.css';

  const STATUS_MS = 1000;

  let page: OscPage | null = $state(null);
  let error = $state('');
  // Rebuilds the controls after a refusal: an unchanged stored value would not redraw them.
  let refusals = $state(0);

  function refuse(why: string): void {
    error = why;
    refusals += 1;
  }
  let edits = 0;
  const queue = serialQueue();

  function send(change: OscChange): void {
    edits += 1;
    void queue(async () => {
      try {
        page = await oscChange(change);
        error = '';
      } catch (e) {
        page = await oscSettings().catch(() => page);
        refuse(String(e));
      }
    });
  }

  function port(text: string): void {
    const value = typedWhole(text, 1, 65535);
    if (value === null) refuse('Enter a port from 1 to 65535.');
    else send({ field: 'port', value });
  }

  const poll = singleFlight(async () => {
    if (document.hidden || !page) return;
    const before = edits;
    try {
      const status = await oscStatus();
      if (before === edits) page.status = status;
    } catch (e) {
      error = String(e);
    }
  });

  onMount(() => {
    oscSettings().then(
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
      <p class="o-state" role="status">{outputText(page.status, 'bundles')}</p>
      <label class="s-check">
        <input type="checkbox" checked={page.enabled} onchange={(e) => send({ field: 'enable', value: e.currentTarget.checked })} />
        <span>Send OSC</span>
      </label>
    </div>
    <p class="s-note">Deck, beat and mixer state for visuals and lighting software, in the connector's state model.</p>
    {#if page.status.error !== null}<p class="s-error" role="alert">{page.status.error}</p>{/if}
    {#if error !== ''}<p class="s-error" role="alert">{error}</p>{/if}

    <div class="o-fields">
      <label class="o-field">
        <span class="s-title">Target host</span>
        <input class="s-field" type="text" spellcheck="false" autocomplete="off" value={page.host} onchange={(e) => send({ field: 'host', value: e.currentTarget.value })} />
      </label>
      <label class="o-field">
        <span class="s-title">Port</span>
        <input class="s-field" type="text" inputmode="numeric" value={page.port} onchange={(e) => port(e.currentTarget.value)} />
      </label>
      <label class="o-field">
        <span class="s-title">Updates a second: {page.rate}</span>
        <input type="range" min={page.limits.minRate} max={page.limits.maxRate} value={page.rate} onchange={(e) => send({ field: 'rate', value: Number(e.currentTarget.value) })} />
      </label>
    </div>

    <h3 class="o-title">Addresses</h3>
    <p class="s-note"><code>/openmixer/deck/a/…</code> state, track/title, bpm, effectiveBpm, beat, bar, beatInBar, positionSec, fader (and more); <code>b</code> to <code>d</code> for the other decks.</p>
    <p class="s-note"><code>/openmixer/mix/crossfader</code>, <code>/openmixer/mix/masterGain</code>, <code>/openmixer/broadcast/live</code>, <code>/openmixer/recording/active</code>.</p>
    <p class="s-note">OSC is unencrypted and unacknowledged: send it only to a machine you trust.</p>
  </div>
  {/key}
{:else if error !== ''}
  <p class="s-error" role="alert">{error}</p>
{:else}
  <p class="s-note">Loading OSC settings…</p>
{/if}
