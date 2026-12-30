<script lang="ts">
  import { Refusals } from './refusals.svelte';
  import { onMount } from 'svelte';
  import { broadcastChange, broadcastSettings, type BroadcastChange, type BroadcastPage } from '../ipc';
  import './shared.css';

  type TextField = 'server' | 'mount' | 'username' | 'name' | 'description' | 'genre' | 'certificateFile';

  const TEXT_FIELDS: { field: TextField; label: string; hint: string }[] = [
    { field: 'server', label: 'Server', hint: 'https://host:8000' },
    { field: 'mount', label: 'Mount', hint: '/openmixer' },
    { field: 'username', label: 'User name', hint: 'source' },
    { field: 'name', label: 'Stream name', hint: 'OpenMixer DJ' },
    { field: 'description', label: 'Description', hint: 'Optional' },
    { field: 'genre', label: 'Genre', hint: 'Optional' },
    { field: 'certificateFile', label: 'Trusted certificate', hint: "Optional: full path of your own server's PEM file" },
  ];

  let page: BroadcastPage | null = $state(null);
  // The text fields as typed; each is applied on Enter or when it loses focus.
  let typed: Record<TextField, string> = $state({ server: '', mount: '', username: '', name: '', description: '', genre: '', certificateFile: '' });
  let password = $state('');
  let error: string | null = $state(null);
  let saved = $state(false);
  let busy = $state(false);
  const refusals = new Refusals();

  function show(p: BroadcastPage): void {
    page = p;
    typed = { server: p.server, mount: p.mount, username: p.username, name: p.name, description: p.description, genre: p.genre, certificateFile: p.certificateFile };
  }

  async function change(c: BroadcastChange): Promise<void> {
    busy = true;
    saved = false;
    try {
      show(await broadcastChange(c));
      error = null;
      saved = true;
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

  function apply(field: TextField): void {
    if (page && typed[field].trim() !== page[field]) void change({ field, value: typed[field] });
  }

  async function applyPassword(value: string): Promise<void> {
    await change({ field: 'password', value });
    if (error === null) password = '';
  }

  onMount(() => {
    broadcastSettings().then(show, (e: unknown) => (error = String(e)));
  });
</script>

{#if page}
  {#key refusals.count}
  <form class="s-stack" onsubmit={(e) => e.preventDefault()} aria-busy={busy}>
    {#each TEXT_FIELDS as f (f.field)}
      <label class="row">
        <span class="s-title">{f.label}</span>
        <input
          class="s-field"
          type="text"
          bind:value={typed[f.field]}
          placeholder={f.hint}
          readonly={busy}
          spellcheck="false"
          autocapitalize="off"
          onblur={() => apply(f.field)}
          onkeydown={(e) => e.key === 'Enter' && apply(f.field)}
        />
      </label>
    {/each}
    <div class="row">
      <label class="s-title" for="broadcast-password">Password</label>
      <span class="s-row">
        <input
          id="broadcast-password"
          class="s-field grow"
          type="password"
          bind:value={password}
          placeholder={page.hasPassword ? 'Saved; type to replace' : 'Not set'}
          readonly={busy}
          autocomplete="off"
          onblur={() => password !== '' && void applyPassword(password)}
          onkeydown={(e) => e.key === 'Enter' && password !== '' && void applyPassword(password)}
        />
        <button type="button" class="s-btn" disabled={busy || !page.hasPassword} onclick={() => void applyPassword('')}>Clear</button>
      </span>
    </div>
    <label class="row">
      <span class="s-title">Bitrate</span>
      <select class="s-field" value={page.bitrateKbps} disabled={busy} onchange={(e) => void change({ field: 'bitrateKbps', value: Number(e.currentTarget.value) })}>
        {#if !page.bitrates.includes(page.bitrateKbps)}<option value={page.bitrateKbps}>{page.bitrateKbps} kbit/s</option>{/if}
        {#each page.bitrates as kbps (kbps)}<option value={kbps}>{kbps} kbit/s</option>{/each}
      </select>
    </label>
    <p class="s-note">Ogg Opus to an Icecast server. A change applies to the next broadcast. The password is saved unencrypted in the settings file.</p>
    {#if error}
      <p class="s-error" role="alert">{error}</p>
    {:else if page.problem !== ''}
      <p class="s-note" role="status">Not ready to go live: {page.problem}.</p>
    {:else if saved}
      <p class="s-note" role="status">Saved. Press Go live in the top bar to broadcast.</p>
    {/if}
  </form>
  {/key}
{:else if error}
  <p class="s-error" role="alert">{error}</p>
{:else}
  <p class="s-note">Loading broadcast settings…</p>
{/if}

<style>
  .row {
    display: grid;
    grid-template-columns: 180px minmax(0, 1fr);
    align-items: center;
    gap: var(--om-gap);
  }

  .grow {
    flex: 1;
  }

  /* An empty field must not read as filled in. */
  input::placeholder {
    color: var(--om-text-muted);
  }
</style>
