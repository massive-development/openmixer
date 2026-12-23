<script lang="ts">
  import type { Drag } from './dragger.svelte';
  import type { SidebarLine } from './ipc';

  interface Props {
    lines: SidebarLine[];
    drag: Drag;
    onselect: (index: number) => void;
  }

  let { lines, drag, onselect }: Props = $props();
  let nav: HTMLElement | undefined = $state();

  // Headings group the tree; folders stay selectable and are drop targets for playlists.
  const isHeading = (line: SidebarLine): boolean => line.kind === 'playlists' || line.kind === 'watches';

  // A line that is a drop target: playlists take tracks, folders and the heading take playlists.
  function dropValue(line: SidebarLine): string | null {
    if (line.kind === 'playlist') return `playlist:${line.playlistId}`;
    if (line.kind === 'folder') return `folder:${line.playlistId}`;
    if (line.kind === 'playlists') return 'playlists';
    return null;
  }

  function press(event: PointerEvent, line: SidebarLine): void {
    if (line.kind !== 'playlist' && line.kind !== 'folder') return;
    drag.press(event, { kind: 'playlist', id: line.playlistId, label: line.label });
  }

  function click(line: SidebarLine): void {
    if (drag.justDragged()) return;
    onselect(line.index);
  }

  // Arrow keys move between sidebar rows instead of reaching the table's selection keys.
  function navKey(event: KeyboardEvent): void {
    const move = event.key === 'ArrowDown' || event.key === 'ArrowUp' || event.key === 'Home' || event.key === 'End';
    if (!move) return;
    event.preventDefault();
    event.stopPropagation();
    const buttons = nav ? Array.from(nav.querySelectorAll<HTMLButtonElement>('button.line')) : [];
    const at = buttons.indexOf(event.currentTarget as HTMLButtonElement);
    if (at < 0 || buttons.length === 0) return;
    let next = at;
    if (event.key === 'ArrowDown') next = Math.min(buttons.length - 1, at + 1);
    else if (event.key === 'ArrowUp') next = Math.max(0, at - 1);
    else if (event.key === 'Home') next = 0;
    else next = buttons.length - 1;
    buttons[next]?.focus();
  }
</script>

<nav class="tree" bind:this={nav} aria-label="Library and playlists">
  {#each lines as line (line.index)}
    {#if isHeading(line)}
      <div class="line heading" style:--depth={line.depth} data-drop={dropValue(line)}>
        <span class="label" title={line.label}>{line.label}</span>
      </div>
    {:else}
      <button
        type="button"
        class="line"
        class:selected={line.selected}
        class:folder={line.kind === 'folder'}
        style:--depth={line.depth}
        aria-current={line.selected ? 'true' : undefined}
        data-drop={dropValue(line)}
        onpointerdown={(e) => press(e, line)}
        onclick={() => click(line)}
        onkeydown={navKey}
      >
        <span class="label" title={line.label}>{line.label}</span>
      </button>
    {/if}
  {/each}
</nav>

<style>
  .tree {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    padding: var(--om-density-space-1);
    overflow: hidden auto;
    border-right: var(--om-border-width) solid var(--om-border);
    background: var(--om-surface-raised);
  }

  .line {
    position: relative;
    flex: none;
    display: block;
    width: 100%;
    box-sizing: border-box;
    min-height: var(--om-library-sidebar-row-height);
    padding: 0 var(--om-inner-gap) 0 calc(var(--om-gap) + var(--depth) * var(--om-density-space-3));
    border: 0;
    border-radius: var(--om-control-radius);
    background: none;
    color: var(--om-text-secondary);
    font: inherit;
    text-align: left;
    cursor: pointer;
  }

  .line:hover {
    background: var(--om-surface-hover);
  }

  .line.heading {
    display: flex;
    align-items: center;
    color: var(--om-text-muted);
    font-size: var(--om-type-label);
    text-transform: uppercase;
    cursor: default;
  }

  .line.heading:hover {
    background: none;
  }

  /* Each level reads as indented, with the folder row slightly brighter than a heading. */
  .line.folder {
    color: var(--om-text-primary);
  }

  /* Selection is a fill and a bar in the focus colour, so it does not rest on tone alone. */
  .line.selected {
    background: var(--om-surface-hover);
    color: var(--om-text-primary);
  }

  .line.selected::before {
    content: '';
    position: absolute;
    left: var(--om-inset-small);
    top: var(--om-inset-small);
    bottom: var(--om-inset-small);
    width: var(--om-density-space-1);
    border-radius: var(--om-control-radius);
    background: var(--om-focus-ring);
  }

  .label {
    display: block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  :global(.line[data-drop-hot]) {
    background: var(--om-drop-target);
  }
</style>
