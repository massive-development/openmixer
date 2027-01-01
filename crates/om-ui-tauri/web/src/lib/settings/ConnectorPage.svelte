<script lang="ts">
  import { Refusals } from './refusals.svelte';
  import { onMount } from 'svelte';
  import { connectorChange, connectorSettings, connectorStatus, type ConnectorChange, type ConnectorPage } from '../ipc';
  import { clientsText, dropsText, stateText, typedCount } from './connector';
  import { singleFlight } from './video';
  import './shared.css';

  /** Status reads, twice a second. */
  const STATUS_MS = 500;

  let page: ConnectorPage | null = $state(null);
  // Text as typed; applied on Enter or when the field loses focus.
  let host = $state('');
  let port = $state('');
  let maxClients = $state('');
  let shown = $state(false);
  let copied = $state('');
  let error: string | null = $state(null);
  let busy = $state(false);
  const refusals = new Refusals();

  function show(p: ConnectorPage): void {
    page = p;
    host = p.host;
    port = String(p.port);
    maxClients = String(p.maxClients);
  }

  async function change(c: ConnectorChange): Promise<void> {
    busy = true;
    copied = '';
    try {
      show(await connectorChange(c));
      error = null;
    } catch (e) {
      // The typed text stays, so a mistake can be corrected rather than typed again.
      error = String(e);
      // What is stored goes back on screen.
      if (page) show(page);
      refusals.add();
    } finally {
      busy = false;
    }
  }

  function applyHost(): void {
    if (page && host.trim() !== page.host) void change({ field: 'host', value: host });
  }

  function applyCount(field: 'port' | 'maxClients', text: string): void {
    if (!page) return;
    const value = typedCount(text);
    if (value === null) error = 'Enter a whole number.';
    else if (value !== page[field]) void change({ field, value });
  }

  function onEnter(event: KeyboardEvent, apply: () => void): void {
    if (event.key === 'Enter') apply();
  }

  async function copy(token: string): Promise<void> {
    try {
      if (!navigator.clipboard) throw new Error('no clipboard');
      await navigator.clipboard.writeText(token);
      copied = 'Token copied.';
    } catch {
      copied = 'Could not copy. Show the token and select it.';
    }
  }

  const poll = singleFlight(async () => {
    if (document.hidden || busy || !page) return;
    try {
      const status = await connectorStatus();
      // A controller can switch the connector while the page is open, which also makes the token.
      const token = page.token === '' && status.running ? (await connectorSettings()).token : page.token;
      page = { ...page, enabled: status.enabled, status, token };
    } catch (e) {
      error = String(e);
    }
  });

  onMount(() => {
    connectorSettings().then(show, (e: unknown) => (error = String(e)));
    const timer = setInterval(() => void poll(), STATUS_MS);
    return () => clearInterval(timer);
  });
</script>

{#if page}
  {#key refusals.count}
  <div class="s-stack">
    <label class="s-check">
      <input type="checkbox" checked={page.enabled} disabled={busy} onchange={(e) => void change({ field: 'enable', value: e.currentTarget.checked })} />
      <span>Let programs such as chat bots follow the mix</span>
    </label>

    <section class="readout" aria-label="Connector status">
      <dl>
        <dt>Status</dt>
        <dd class="state" class:live={page.status.running} role="status">{stateText(page.status)}</dd>
        <dt>Clients</dt>
        <dd>{clientsText(page.status)}</dd>
        <dt>Dropped</dt>
        <dd>{dropsText(page.status)}</dd>
      </dl>
      {#if page.status.lastError !== ''}<p class="s-error" role="alert">{page.status.lastError}</p>{/if}
      {#if page.status.exposed}<p class="s-error">Other machines on the network can reach this, without encryption.</p>{/if}
    </section>

    <form class="s-stack" onsubmit={(e) => e.preventDefault()} aria-busy={busy}>
      <div class="row">
        <label class="s-title" for="connector-host">Host</label>
        <input
          id="connector-host"
          class="s-field"
          type="text"
          spellcheck="false"
          autocapitalize="off"
          bind:value={host}
          readonly={busy}
          onblur={applyHost}
          onkeydown={(e) => onEnter(e, applyHost)}
        />
      </div>
      <div class="row">
        <label class="s-title" for="connector-port">Port</label>
        <input
          id="connector-port"
          class="s-field short"
          type="text"
          inputmode="numeric"
          bind:value={port}
          readonly={busy}
          onblur={() => applyCount('port', port)}
          onkeydown={(e) => onEnter(e, () => applyCount('port', port))}
        />
      </div>
      <div class="row">
        <label class="s-title" for="connector-clients">Client limit</label>
        <input
          id="connector-clients"
          class="s-field short"
          type="text"
          inputmode="numeric"
          title="1 to {page.maxClientsLimit}"
          bind:value={maxClients}
          readonly={busy}
          onblur={() => applyCount('maxClients', maxClients)}
          onkeydown={(e) => onEnter(e, () => applyCount('maxClients', maxClients))}
        />
      </div>
      <div class="row">
        <label class="s-title" for="connector-token">Access token</label>
        <span class="s-row">
          <input
            id="connector-token"
            class="s-field grow token"
            type={shown ? 'text' : 'password'}
            value={page.token}
            placeholder="Made when the connector first starts"
            readonly
            autocomplete="off"
            spellcheck="false"
          />
          <button type="button" class="s-btn" disabled={page.token === ''} aria-pressed={shown} onclick={() => (shown = !shown)}>{shown ? 'Hide' : 'Show'}</button>
          <button type="button" class="s-btn" disabled={page.token === ''} onclick={() => void copy(page?.token ?? '')}>Copy</button>
          <button type="button" class="s-btn" disabled={busy} onclick={() => void change({ field: 'rotateToken' })}>New token</button>
        </span>
      </div>
    </form>

    {#if copied !== ''}<p class="s-note" role="status">{copied}</p>{/if}
    {#if error}<p class="s-error" role="alert">{error}</p>{/if}
    <p class="s-note">Serves the master audio, mixed video and deck state over HTTP. Programs send the token with each request.</p>
    <p class="s-note">Changing the host, port, limit or token disconnects every client. The token is saved unencrypted in the settings file.</p>
  </div>
  {/key}
{:else if error}
  <p class="s-error" role="alert">{error}</p>
{:else}
  <p class="s-note">Loading connector settings…</p>
{/if}

<style>
  .row,
  dl {
    display: grid;
    grid-template-columns: 180px minmax(0, 1fr);
    align-items: center;
    gap: var(--om-gap);
  }

  /* The box's padding and border come off the label column, so values line up with the fields. */
  dl {
    grid-template-columns: calc(180px - var(--om-inner-gap) - 1px) minmax(0, 1fr);
    margin: 0;
    row-gap: var(--om-inner-gap);
  }

  dt {
    font-size: var(--om-type-label);
    color: var(--om-text-secondary);
  }

  dd {
    margin: 0;
    font-size: var(--om-type-label);
    color: var(--om-text-primary);
  }

  .readout {
    padding: var(--om-inner-gap);
    border: 1px solid var(--om-border);
    border-radius: var(--om-control-radius);
    background: var(--om-well);
  }

  .readout p {
    margin-top: var(--om-inner-gap);
  }

  /* Weight as well as colour: some themes have no colour for "on". */
  .state.live {
    color: var(--om-sync-on);
    font-weight: 700;
  }

  .short {
    justify-self: start;
    width: 10ch;
  }

  .grow {
    flex: 1;
  }

  .token {
    font-family: var(--om-font-mono);
  }

  /* An empty field must not read as filled in. */
  input::placeholder {
    color: var(--om-text-muted);
  }
</style>
