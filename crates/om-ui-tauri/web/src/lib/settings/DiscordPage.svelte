<script lang="ts">
  import { Refusals } from './refusals.svelte';
  import { onMount } from 'svelte';
  import { discordChange, discordSettings, discordStatus, type DiscordChange, type DiscordPage } from '../ipc';
  import { detailText, refusalText, stateText, tokenText } from './discord';
  import { singleFlight } from './video';
  import './shared.css';

  /** Status reads, once a second. */
  const STATUS_MS = 1000;
  /** Where a refusal is shown: next to the control that caused it. */
  type Place = 'switch' | 'token' | 'voice' | 'announce';
  const PLACES: Record<DiscordChange['field'], Place> = {
    enable: 'switch',
    consent: 'switch',
    saveToken: 'token',
    clearToken: 'token',
    voiceChannel: 'voice',
    announceChannel: 'announce',
  };

  let page: DiscordPage | null = $state(null);
  // Text as typed; applied on Enter or when the field loses focus. The token only on Save.
  let voice = $state('');
  let announce = $state('');
  let token = $state('');
  let copied = $state('');
  let error: { at: Place; text: string } | null = $state(null);
  let loadError = $state('');
  let busy = $state(false);
  const refusals = new Refusals();

  function show(p: DiscordPage): void {
    page = p;
    voice = p.voiceChannelId;
    announce = p.announceChannelId;
  }

  async function change(c: DiscordChange): Promise<void> {
    busy = true;
    copied = '';
    try {
      show(await discordChange(c));
      if (c.field === 'saveToken') token = '';
      error = null;
    } catch (e) {
      // The typed text stays, so a mistake can be corrected rather than typed again.
      error = { at: PLACES[c.field], text: refusalText(c.field, String(e)) };
      refusals.add();
    } finally {
      busy = false;
    }
  }

  async function flip(box: HTMLInputElement, field: 'enable' | 'consent'): Promise<void> {
    await change({ field, value: box.checked });
    // A refused switch must not stay ticked.
    if (page) box.checked = field === 'enable' ? page.enabled : page.consent;
  }

  function applyChannel(field: 'voiceChannel' | 'announceChannel', text: string): void {
    if (page && text.trim() !== page[`${field}Id`]) void change({ field, value: text });
  }

  function saveToken(): void {
    if (!busy && token.trim() !== '') void change({ field: 'saveToken', value: token });
  }

  function onEnter(event: KeyboardEvent, apply: () => void): void {
    if (event.key === 'Enter') apply();
  }

  async function copy(link: string): Promise<void> {
    try {
      if (!navigator.clipboard) throw new Error('no clipboard');
      await navigator.clipboard.writeText(link);
      copied = 'Invite link copied.';
    } catch {
      copied = 'Could not copy. Select the link and copy it.';
    }
  }

  const poll = singleFlight(async () => {
    if (document.hidden || busy || !page) return;
    try {
      const status = await discordStatus();
      // The keychain thread finishing can change the token, the invite link and the switch.
      if (page.status.busy && !status.busy) page = await discordSettings();
      // A controller can switch the bot while the page is open.
      else page = { ...page, enabled: status.enabled, status };
      loadError = '';
    } catch (e) {
      loadError = String(e);
    }
  });

  onMount(() => {
    discordSettings().then(show, (e: unknown) => (loadError = String(e)));
    const timer = setInterval(() => void poll(), STATUS_MS);
    return () => clearInterval(timer);
  });
</script>

{#snippet refusal(at: Place)}
  {#if error?.at === at}<p class="s-error" role="alert">{error.text}</p>{/if}
{/snippet}

{#if page}
  {#key refusals.count}
  <div class="s-stack">
    <label class="s-check">
      <input type="checkbox" checked={page.enabled} disabled={busy} onchange={(e) => void flip(e.currentTarget, 'enable')} />
      <span>Stream the mix into a Discord voice channel</span>
    </label>
    <label class="s-check">
      <input type="checkbox" checked={page.consent} disabled={busy} onchange={(e) => void flip(e.currentTarget, 'consent')} />
      <span>I have the right to stream this music</span>
    </label>
    <p class="s-note">
      You are responsible for the rights to the music you stream and for following Discord's terms. OpenMixer only provides the local connector and
      runs the bot with your own token.
    </p>
    {@render refusal('switch')}

    <section class="readout" aria-label="Discord bot status">
      <dl>
        <dt>Status</dt>
        <dd class="state" class:live={page.status.phase === 'streaming'} role="status">{stateText(page.status)}</dd>
        {#if detailText(page.status) !== ''}
          <dt>Detail</dt>
          <dd>{detailText(page.status)}</dd>
        {/if}
      </dl>
      {#if page.status.lastError !== ''}<p class="s-error" role="alert">{page.status.lastError}</p>{/if}
    </section>

    <section aria-labelledby="discord-setup">
      <h3 id="discord-setup" class="s-title">Setup, once</h3>
      <ol>
        <li>At discord.com/developers/applications: New Application, then Bot, then Reset Token. Copy the token.</li>
        <li>Paste it below and save. Open the invite link and pick your server.</li>
        <li>In Discord, turn on Developer Mode (Settings, Advanced), right-click your voice channel, then Copy Channel ID.</li>
        <li>Tick the box for the music and switch the bot on at the top of this page.</li>
        <li>Server managers can then use /join, /leave, /stream and /status in Discord.</li>
      </ol>
    </section>

    <form class="s-stack" onsubmit={(e) => e.preventDefault()} aria-busy={busy}>
      <div class="row">
        <label class="s-title" for="discord-token">Bot token</label>
        <div class="cell">
          <span class="s-row">
            <input
              id="discord-token"
              class="s-field grow mono"
              type="password"
              bind:value={token}
              readonly={busy}
              placeholder={page.tokenPresent ? 'Paste a new token to replace it' : 'Paste the token'}
              autocomplete="off"
              spellcheck="false"
              onkeydown={(e) => onEnter(e, saveToken)}
            />
            <button type="button" class="s-btn" disabled={busy || token.trim() === ''} onclick={saveToken}>Save</button>
            {#if page.tokenPresent}
              <button type="button" class="s-btn" disabled={busy} onclick={() => void change({ field: 'clearToken' })}>Clear</button>
            {/if}
          </span>
          {#if tokenText(page) !== ''}<p class="s-note" role="status">{tokenText(page)}</p>{/if}
          {@render refusal('token')}
        </div>
      </div>

      {#if page.inviteUrl !== null}
        <div class="row">
          <label class="s-title" for="discord-invite">Invite link</label>
          <div class="cell">
            <span class="s-row">
              <input id="discord-invite" class="s-field grow mono" type="text" value={page.inviteUrl} readonly spellcheck="false" />
              <button type="button" class="s-btn" onclick={() => void copy(page?.inviteUrl ?? '')}>Copy</button>
            </span>
            <p class="s-note" role="status">{copied !== '' ? copied : 'Lets the bot view the channel, connect, speak, send messages and register slash commands.'}</p>
          </div>
        </div>
      {/if}

      <div class="row">
        <label class="s-title" for="discord-voice">Voice channel ID</label>
        <div class="cell">
          <input
            id="discord-voice"
            class="s-field mono"
            type="text"
            inputmode="numeric"
            bind:value={voice}
            readonly={busy}
            autocomplete="off"
            spellcheck="false"
            onblur={() => applyChannel('voiceChannel', voice)}
            onkeydown={(e) => onEnter(e, () => applyChannel('voiceChannel', voice))}
          />
          <p class="s-note">Required. Right-click the voice channel, then Copy Channel ID. Used at start and by /join without a channel.</p>
          {@render refusal('voice')}
        </div>
      </div>

      <div class="row">
        <label class="s-title" for="discord-announce">Announce channel ID</label>
        <div class="cell">
          <input
            id="discord-announce"
            class="s-field mono"
            type="text"
            inputmode="numeric"
            bind:value={announce}
            readonly={busy}
            autocomplete="off"
            spellcheck="false"
            onblur={() => applyChannel('announceChannel', announce)}
            onkeydown={(e) => onEnter(e, () => applyChannel('announceChannel', announce))}
          />
          <p class="s-note">Optional. A text channel for set and "now playing" messages.</p>
          {@render refusal('announce')}
        </div>
      </div>
    </form>

    {#if loadError !== ''}<p class="s-error" role="alert">{loadError}</p>{/if}
  </div>
  {/key}
{:else if loadError !== ''}
  <p class="s-error" role="alert">{loadError}</p>
{:else}
  <p class="s-note">Loading Discord settings…</p>
{/if}

<style>
  .row,
  dl {
    display: grid;
    grid-template-columns: 180px minmax(0, 1fr);
    align-items: baseline;
    gap: var(--om-gap);
  }

  /* The box's padding and border come off the label column, so values line up with the fields. */
  dl {
    grid-template-columns: calc(180px - var(--om-inner-gap) - 1px) minmax(0, 1fr);
    margin: 0;
    row-gap: var(--om-inner-gap);
  }

  .cell {
    display: flex;
    flex-direction: column;
    gap: var(--om-density-space-1);
    min-width: 0;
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

  /* The developer portal address can be selected and copied. */
  ol {
    margin: var(--om-density-space-1) 0 0;
    padding-left: var(--om-gap);
    font-size: var(--om-type-label);
    color: var(--om-text-muted);
    -webkit-user-select: text;
    user-select: text;
  }

  .grow {
    flex: 1;
  }

  .mono {
    font-family: var(--om-font-mono);
  }

  /* An empty field must not read as filled in. */
  input::placeholder {
    color: var(--om-text-muted);
  }
</style>
