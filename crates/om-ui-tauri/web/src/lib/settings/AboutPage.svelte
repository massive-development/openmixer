<script lang="ts">
  import { onMount } from 'svelte';
  import { aboutInfo, type AboutInfo } from '../ipc';
  import './shared.css';

  let info = $state<AboutInfo | null>(null);
  let error: string | null = $state(null);

  onMount(() => {
    aboutInfo().then(
      (next) => (info = next),
      (e: unknown) => (error = String(e)),
    );
  });
</script>

{#if info}
  <div class="s-stack about">
    <section>
      <h3 class="s-title">OpenMixer DJ</h3>
      <p class="version">Version {info.version}</p>
      <p class="s-note">Open, original DJ software. Licensed under {info.license}.</p>
    </section>
    <dl class="facts">
      <dt>Source code</dt>
      <dd><a href={info.sourceUrl} target="_blank" rel="noopener noreferrer">{info.sourceUrl}</a></dd>
      <dt>Licence texts</dt>
      <dd>LICENSE, NOTICE, THIRD-PARTY-NOTICES.txt and the font licences ship under licenses/ with the installed app.</dd>
      <dt>Model weights</dt>
      <dd>Stem model weights are never bundled; they are downloaded only after you accept their licence.</dd>
    </dl>
    <section class="notices">
      <h3 class="s-title">Third-party notices</h3>
      <pre aria-label="Third-party notices">{info.notices}</pre>
    </section>
  </div>
{:else if error}
  <p class="s-error" role="alert">{error}</p>
{:else}
  <p class="s-note">Loading about information…</p>
{/if}

<style>
  .about {
    min-height: 0;
  }

  .version {
    margin: 0;
    font-size: var(--om-type-headline);
    color: var(--om-text-primary);
    font-variant-numeric: tabular-nums;
  }

  .facts {
    display: grid;
    grid-template-columns: 140px minmax(0, 1fr);
    gap: var(--om-density-space-1) var(--om-gap);
    margin: 0;
    font-size: var(--om-type-label);
  }

  dt {
    color: var(--om-text-secondary);
  }

  dd {
    margin: 0;
    color: var(--om-text-secondary);
    overflow-wrap: anywhere;
  }

  a {
    color: var(--om-text-primary);
    text-decoration: underline;
    text-underline-offset: 0.15em;
  }

  a:focus-visible {
    outline: none;
    box-shadow: var(--om-focus-ring);
  }

  .notices {
    display: flex;
    flex-direction: column;
    gap: var(--om-density-space-1);
    min-height: 0;
  }

  pre {
    margin: 0;
    padding: var(--om-inner-gap);
    max-height: 260px;
    overflow: auto;
    border: 1px solid var(--om-border);
    border-radius: var(--om-control-radius);
    background: var(--om-well);
    color: var(--om-text-secondary);
    font-family: var(--om-font-mono);
    font-size: var(--om-type-caption);
    line-height: 1.4;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    user-select: text;
  }
</style>
