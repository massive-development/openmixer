<script lang="ts">
  import { open } from '@tauri-apps/plugin-dialog';
  import { onMount } from 'svelte';
  import Button from '../controls/Button.svelte';
  import { LibraryBrowser } from './browser.svelte';
  import { emptyText } from './empty';
  import type { Payload, Target } from './drag';
  import { Drag } from './dragger.svelte';
  import History from './History.svelte';
  import {
    libraryActivate,
    libraryAnalyse,
    libraryClearSearch,
    libraryCopy,
    libraryDeletePlaylist,
    libraryDropOnPlaylist,
    libraryDropOnRow,
    libraryDropPlaylist,
    libraryHistoryLoad,
    libraryHistoryMore,
    libraryHistoryNewer,
    libraryKey,
    libraryLoad,
    libraryLocateTrack,
    libraryName,
    libraryRemoveFromPlaylist,
    libraryRemoveTrack,
    librarySearch,
    librarySelectRow,
    librarySelectSidebar,
    librarySort,
    libraryStems,
    type NameAction,
    type SidebarLine,
  } from './ipc';
  import { clock, detailFits, prepSummary } from './rows';
  import { PageGuard } from './history';
  import { boxAfterNaming, SEARCH_DEBOUNCE_MS, SearchSession } from './search';
  import Sidebar from './Sidebar.svelte';
  import TrackDetail from './TrackDetail.svelte';
  import TrackTable from './TrackTable.svelte';

  const browser = new LibraryBrowser();
  const view = $derived(browser.view);
  let searching = $state(false);
  let paging = $state(false);
  const pageGuard = new PageGuard((busy) => {
    paging = busy;
  });

  // Typing is debounced here; the shell runs the query when asked and answers with its rows.
  const searchSession = new SearchSession(
    SEARCH_DEBOUNCE_MS,
    (text) => browser.run((w) => librarySearch(text, w)),
    () => browser.invalidate(),
    (busy) => {
      searching = busy;
    },
  );

  // A drop on a deck, playlist or row, or a playlist moved into a folder. Drops wait for the
  // search to settle, so a stale row index or playlist target cannot be used.
  const drag = new Drag((payload: Payload, target: Target) => {
    searchSession.whenIdle(() => {
      if (payload.kind === 'track') {
        if (target.kind === 'deck') void browser.run((w) => libraryLoad(target.deck, payload.trackId, w));
        else if (target.kind === 'playlist')
          void browser.run((w) => libraryDropOnPlaylist(target.id, payload.trackId, w));
        else if (target.kind === 'row') void browser.run((w) => libraryDropOnRow(payload.row, target.row, w));
      } else if (target.kind === 'folder') {
        void browser.run((w) => libraryDropPlaylist(payload.id, target.id, w));
      }
    });
  });

  let search: HTMLInputElement | undefined = $state();
  let root: HTMLElement | undefined = $state();
  let main: HTMLElement | undefined = $state();
  let mainWidth = $state(0);
  let follow: number | null = $state(null);
  // The table scrolls with a controller's browse knob as it does with the arrow keys.
  let browsedSeen = 0;
  $effect(() => {
    if (!view || view.browsed === browsedSeen) return;
    browsedSeen = view.browsed;
    follow = view.selected[0] ?? null;
  });
  // The box's own text while it is focused: it is what the user types, whatever the shell last said.
  let typed = $state('');
  let boxFocused = $state(false);
  let namingWasOpen = false;
  let savedSearch = '';

  const naming = $derived(view?.naming ?? null);
  const boxText = $derived(boxFocused ? typed : (naming?.text ?? view?.search ?? ''));
  const showDetail = $derived(detailFits(mainWidth));
  const selectedLine = $derived(view?.sidebar.find((line) => line.selected) ?? null);
  const empty = $derived(emptyText(selectedLine?.kind, view?.search ?? ''));

  onMount(() => {
    const stop = browser.start();
    return () => {
      stop();
      searchSession.dispose();
    };
  });

  // Measure the main column itself: the table columns and detail pane follow its width, not the window's.
  $effect(() => {
    if (!main) return;
    mainWidth = main.clientWidth;
    const resize = new ResizeObserver(() => {
      if (main) mainWidth = main.clientWidth;
    });
    resize.observe(main);
    return () => resize.disconnect();
  });

  // Naming a playlist takes the box: it shows the prompt and the text so far, and takes the
  // keyboard. When naming closes, the library query comes back and the card takes the keyboard.
  $effect(() => {
    const open = Boolean(naming);
    if (open && !namingWasOpen) {
      savedSearch = view?.search ?? '';
      searchSession.cancel();
    }
    if (!open && namingWasOpen) {
      const restored = boxAfterNaming(view?.search ?? savedSearch);
      typed = restored.typed;
      boxFocused = restored.focused;
      search?.blur();
      root?.focus();
    }
    namingWasOpen = open;
    if (naming && search && document.activeElement !== search) {
      typed = naming.text;
      search.focus();
    }
  });

  function type(text: string): void {
    typed = text;
    if (naming) {
      searchSession.cancel();
      void browser.run((w) => libraryName('text', text, w));
    } else {
      searchSession.type(text);
    }
  }

  function blur(): void {
    boxFocused = false;
    searchSession.blur();
  }

  function boxKey(event: KeyboardEvent): void {
    event.stopPropagation();
    if (event.key === 'Enter') {
      event.preventDefault();
      if (naming) void browser.run((w) => libraryName('submit', null, w));
      else searchSession.commit(typed);
    } else if (event.key === 'Escape') {
      event.preventDefault();
      searchSession.cancel();
      typed = '';
      if (naming) void browser.run((w) => libraryName('cancel', null, w));
      else void browser.run((w) => libraryClearSearch(w));
      root?.focus();
    }
  }

  function selectSidebar(line: SidebarLine): void {
    searchSession.whenIdle(() => {
      void browser.run((w) => librarySelectSidebar(line.kind, line.playlistId, line.path, w));
    });
  }

  async function copy(): Promise<void> {
    if (!searchSession.idle) return;
    const text = await libraryCopy().catch(() => '');
    if (text) await navigator.clipboard?.writeText(text).catch(() => undefined);
  }

  function analyse(): void {
    searchSession.whenIdle(() => void browser.run((w) => libraryAnalyse(w)));
  }

  function stems(cancel: boolean): void {
    searchSession.whenIdle(() => void browser.run((w) => libraryStems(cancel, w)));
  }

  function deletePlaylist(): void {
    searchSession.whenIdle(() => void browser.run((w) => libraryDeletePlaylist(w)));
  }

  function removeFromPlaylist(): void {
    searchSession.whenIdle(() => void browser.run((w) => libraryRemoveFromPlaylist(w)));
  }

  async function locateTrack(trackId: number): Promise<void> {
    try {
      const path = await open({ directory: false, multiple: false, title: 'Locate the missing file' });
      if (typeof path === 'string') {
        searchSession.whenIdle(() => void browser.run((w) => libraryLocateTrack(trackId, path, w)));
      }
    } catch (e) {
      console.error(e);
    }
  }

  function removeTrack(trackId: number): void {
    searchSession.whenIdle(() => void browser.run((w) => libraryRemoveTrack(trackId, w)));
  }

  function historyLoad(trackId: number): void {
    searchSession.whenIdle(() => void browser.run((w) => libraryHistoryLoad(trackId, w)));
  }

  function historyOlder(): void {
    if (!searchSession.idle) return;
    void pageGuard.run(() => browser.run((w) => libraryHistoryMore(w)));
  }

  function historyNewer(): void {
    if (!searchSession.idle) return;
    void pageGuard.run(() => browser.run((w) => libraryHistoryNewer(w)));
  }

  // Keys for the table while no control or text box has the keyboard.
  async function key(event: KeyboardEvent): Promise<void> {
    if (event.target instanceof HTMLElement && event.target.closest('input, textarea, select, button, [contenteditable="true"]')) return;
    if (view?.history || searching) return;
    if ((event.ctrlKey || event.metaKey) && event.key === 'c') {
      event.preventDefault();
      await copy();
      return;
    }
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const name = ({ ArrowUp: 'up', ArrowDown: 'down', Enter: 'enter', p: 'p', '/': '/' } as Record<string, string>)[event.key];
    if (!name) return;
    event.preventDefault();
    const outcome = await browser.runWith((w) => libraryKey(name, w));
    if (outcome === 'search') search?.focus();
    else if (outcome === 'moved') follow = browser.view?.selected[0] ?? null;
  }

  const name = (action: NameAction): void => {
    searchSession.whenIdle(() => void browser.run((w) => libraryName(action, null, w)));
  };
  const failed = $derived(browser.failure ?? browser.problem);
  const status = $derived(failed ?? view?.status ?? '');
  const analysis = $derived(view?.analysis ?? null);
  const queue = $derived(analysis ? prepSummary(analysis.queued, analysis.running, analysis.failed) : '');
  const selectedTrack = $derived(analysis?.track ?? null);
</script>

<!-- The card takes the keyboard for the table (arrows, Enter, p, /, Ctrl+C), as the window's library did. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
<section class="library" bind:this={root} tabindex="0" aria-label="Library" aria-busy={searching} onkeydown={key}>
  {#if browser.problem && !view}
    <p class="problem" role="status">Library could not open. Open Settings &gt; Library. ({browser.problem})</p>
  {:else if view}
    <Sidebar lines={view.sidebar} {drag} busy={searching} onselect={selectSidebar} />
    <div class="main" bind:this={main}>
      <div class="toolbar">
        {#if view.history && !naming}
          <h2 class="view-title">History</h2>
        {:else}
          <input
            class="search"
            type="search"
            bind:this={search}
            value={boxText}
            placeholder={naming?.prompt ?? view.placeholder}
            aria-label={naming?.prompt ?? 'Search the library'}
            onfocus={() => {
              typed = boxText;
              boxFocused = true;
            }}
            onblur={blur}
            oninput={(e) => type(e.currentTarget.value)}
            onkeydown={boxKey}
          />
        {/if}
        {#if !view.history}
          <Button disabled={searching} onpress={() => void copy()}>Copy</Button>
          <Button disabled={searching} onpress={analyse}>Analyse</Button>
          {#if view.stemsAvailable}
            <Button disabled={searching} onpress={() => stems(false)}>Split stems</Button>
            {#if view.stemsInFlight > 0}
              <Button disabled={searching} onpress={() => stems(true)}>Cancel stems</Button>
            {/if}
          {/if}
          <span class="rule" aria-hidden="true"></span>
        {/if}
        <Button disabled={searching} onpress={() => name('new-playlist')}>New</Button>
        <Button disabled={searching} onpress={() => name('rename')}>Rename</Button>
        <Button disabled={searching} onpress={() => name('new-folder')}>New folder</Button>
        <span class="spread"></span>
        <span class="rule" aria-hidden="true"></span>
        <Button disabled={searching} onpress={deletePlaylist}>Delete playlist</Button>
        <Button disabled={searching} onpress={removeFromPlaylist}>Remove from playlist</Button>
      </div>
      <div class="status" class:error={failed !== null || view.statusIsError}>
        <span class="line" role="status" title={status}>{status}</span>
        {#if queue}
          <span class="queue" title="The analysis queue">
            {queue}
            {#if analysis && analysis.running > 0}
              <span class="bar" role="progressbar" aria-label="Analysis progress" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.round(analysis.progress * 100)}>
                <span class="fill" style:width="{Math.round(analysis.progress * 100)}%"></span>
              </span>
            {/if}
          </span>
        {/if}
        {#if selectedTrack}
          <span class="track" aria-label="Selected track analysis">
            <span class="num">{selectedTrack.bpm ? `${selectedTrack.bpm.toFixed(1)} BPM` : '-- BPM'}</span>
            <span class="num">{selectedTrack.camelot || selectedTrack.key || '--'}</span>
            <span class="num">{clock(selectedTrack.durationSec)}</span>
            <span class="state" class:pending={!selectedTrack.analysed}>
              {selectedTrack.prep === 'running'
                ? 'Analysing'
                : selectedTrack.prep === 'queued'
                  ? 'Queued'
                  : selectedTrack.prep === 'failed'
                    ? 'Analysis failed'
                    : selectedTrack.analysed
                      ? 'Analysed'
                      : 'Not analysed'}
            </span>
          </span>
        {/if}
      </div>
      {#if view.notice}
        <p class="notice" role="status">{view.notice}</p>
      {/if}
      {#if view.history}
        <History
          history={view.history}
          {drag}
          busy={searching || paging}
          onload={historyLoad}
          onolder={historyOlder}
          onnewer={historyNewer}
        />
      {:else}
        <div class="content" class:has-detail={showDetail}>
          <TrackTable
            {view}
            {drag}
            empty={empty}
            busy={searching}
            {follow}
            onwindow={(first, count) => browser.show({ first, count })}
            onsort={(c) => searchSession.whenIdle(() => void browser.run((w) => librarySort(c, w)))}
            onselect={(row, extend) =>
              searchSession.whenIdle(() => void browser.run((w) => librarySelectRow(row, extend, w)))}
            onactivate={(row) =>
              searchSession.whenIdle(() => void browser.run((w) => libraryActivate(row, w)))}
          />
          {#if showDetail}
            <TrackDetail
              detail={view.detail}
              onlocate={() => view.detail && void locateTrack(view.detail.trackId)}
              onremove={() => view.detail && removeTrack(view.detail.trackId)}
            />
          {/if}
        </div>
      {/if}
    </div>
  {:else}
    <p class="problem" role="status">Opening the library…</p>
  {/if}
</section>

{#if drag.ghost}
  <div class="ghost" style:left="{drag.ghost.x + 12}px" style:top="{drag.ghost.y + 12}px">{drag.ghost.label}</div>
{/if}

<style>
  .notice {
    margin: 0;
    padding: var(--om-inner-gap) var(--om-gap);
    border-bottom: var(--om-border-width) solid var(--om-border);
    background: color-mix(in srgb, var(--om-warning) 14%, transparent);
    color: var(--om-text-primary);
  }

  .library {
    display: grid;
    grid-template-columns: var(--om-library-sidebar-width) minmax(0, 1fr);
    min-width: 0;
    min-height: 0;
    background: var(--om-surface);
    color: var(--om-text-primary);
    outline-offset: -2px;
  }

  .main {
    display: grid;
    grid-template-rows: auto auto minmax(0, 1fr);
    min-width: 0;
    min-height: 0;
    padding: var(--om-density-space-1) var(--om-density-space-2) 0;
  }

  .content {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    min-width: 0;
    min-height: 0;
    overflow: hidden;
  }

  .content.has-detail {
    grid-template-columns: minmax(0, 1fr) calc(var(--om-library-sidebar-width) * 1.2);
  }

  .toolbar {
    display: flex;
    align-items: center;
    gap: var(--om-density-space-1);
    min-height: var(--om-density-control-height);
  }

  .view-title {
    flex: 1 1 auto;
    margin: 0;
    overflow: hidden;
    color: var(--om-text-primary);
    font-family: var(--om-font-display);
    font-size: var(--om-type-body);
    font-weight: 700;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .search {
    flex: 4 1 var(--om-library-search-min-width);
    min-width: 0;
    height: var(--om-density-control-height);
    box-sizing: border-box;
    padding: 0 var(--om-inner-gap);
    border: var(--om-border-width) solid var(--om-border-strong);
    border-radius: var(--om-control-radius);
    background: var(--om-well);
    color: var(--om-text-primary);
    font: inherit;
    -webkit-user-select: text;
    user-select: text;
  }

  .search::placeholder {
    color: var(--om-text-muted);
  }

  .rule {
    flex: none;
    width: var(--om-border-width);
    height: 60%;
    margin: 0 var(--om-density-space-1);
    background: var(--om-border);
  }

  .spread {
    flex: 1 1 0;
  }

  .status {
    display: flex;
    align-items: center;
    gap: var(--om-gap);
    min-height: var(--om-density-control-height);
    overflow: hidden;
    color: var(--om-text-secondary);
    font-size: var(--om-type-label);
    white-space: nowrap;
  }

  /* An error states its reason in words at full text strength; never red. */
  .status.error {
    color: var(--om-text-primary);
  }

  .line {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .queue,
  .track {
    display: inline-flex;
    flex: none;
    align-items: center;
    gap: var(--om-inner-gap);
    color: var(--om-text-secondary);
  }

  .bar {
    display: inline-block;
    width: 64px;
    height: 4px;
    overflow: hidden;
    border-radius: 2px;
    background: var(--om-well);
  }

  .fill {
    display: block;
    height: 100%;
    background: var(--om-master);
  }

  .state.pending {
    color: var(--om-text-muted);
  }

  .problem {
    grid-column: 1 / -1;
    margin: 0;
    padding: var(--om-gap);
    color: var(--om-text-secondary);
  }

  .ghost {
    position: fixed;
    z-index: 10;
    padding: var(--om-density-space-1) var(--om-inner-gap);
    border: var(--om-border-width) solid var(--om-border-strong);
    border-radius: var(--om-control-radius);
    background: var(--om-popup);
    color: var(--om-text-primary);
    font-size: var(--om-type-label);
    pointer-events: none;
  }
</style>
