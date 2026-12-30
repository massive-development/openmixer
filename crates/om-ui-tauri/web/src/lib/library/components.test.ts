import { render } from 'svelte/server';
import { expect, test } from 'vitest';
import type { Drag } from './dragger.svelte';
import History from './History.svelte';
import type { HistoryEntry, HistoryView, LibraryView, Row } from './ipc';
import Sidebar from './Sidebar.svelte';
import TrackDetail from './TrackDetail.svelte';
import TrackTable from './TrackTable.svelte';

const drag = { press: () => {}, justDragged: () => false } as unknown as Drag;
const noop = (): void => {};

const entry = (id: number, title: string): HistoryEntry => ({
  playId: id,
  trackId: id,
  playedMs: new Date(2026, 11, 23, 10, 42).getTime(),
  deck: 0,
  title,
  artist: 'Tester',
  bpm: 124,
  key: 'Am',
  camelot: '8A',
  durationSec: 65,
  onDeck: null,
  error: null,
});

const view = (overrides: Partial<HistoryView> = {}): HistoryView => ({
  limit: 100,
  offset: 0,
  total: 0,
  entries: [],
  error: null,
  ...overrides,
});

test('History renders its empty state and no table', () => {
  const { body } = render(History, {
    props: { history: view(), drag, onload: noop, onolder: noop, onnewer: noop },
  });
  expect(body).toContain('No recent plays');
  expect(body).toContain('No plays recorded yet');
  expect(body).not.toContain('role="table"');
});

test('History renders a table with cell roles, row Load buttons and no row tab stops', () => {
  const { body } = render(History, {
    props: {
      history: view({ limit: 2, total: 3, entries: [entry(1, 'Alpha'), entry(2, 'Bravo')] }),
      drag,
      onload: noop,
      onolder: noop,
      onnewer: noop,
    },
  });
  expect(body).toContain('role="table"');
  expect(body).toContain('role="cell"');
  expect(body).not.toContain('gridcell');
  expect(body).not.toContain('tabindex="0"');
  expect(body).toContain('Load Alpha by Tester to deck');
  expect(body).toContain('Load Bravo by Tester to deck');
  expect(body).toContain('Older');
  expect(body).toContain('Showing 1-2 of 3 plays');
  expect(body.match(/Showing 1-2 of 3 plays/g) ?? []).toHaveLength(1);
  expect(body).toContain('Page 1 of 2');
  expect(body).toContain('aria-rowindex="1"');
  expect(body).toContain('aria-rowindex="2"');
  expect(body).toContain('aria-rowcount="3"');
});

test('History offers Newer on a later page with offset row indices and disables paging and Load while busy', () => {
  const { body } = render(History, {
    props: {
      history: view({
        offset: 100,
        total: 205,
        entries: [entry(101, 'Charlie'), entry(102, 'Delta')],
      }),
      drag,
      busy: true,
      onload: noop,
      onolder: noop,
      onnewer: noop,
    },
  });
  expect(body).toContain('Newer');
  expect(body).toContain('Older');
  expect(body).toContain('Showing 101-102 of 205 plays');
  expect(body).toContain('Page 2 of 3');
  expect(body).toContain('aria-rowindex="101"');
  expect(body).toContain('aria-rowindex="102"');
  expect(body).toContain('aria-rowcount="205"');
  expect(body).toContain('aria-busy="true"');
  expect(body.match(/Showing 101-102 of 205 plays/g) ?? []).toHaveLength(1);
  const disabled = body.match(/disabled/g) ?? [];
  expect(disabled.length).toBeGreaterThanOrEqual(4);
});

test('History shows a read error instead of the empty state', () => {
  const { body } = render(History, {
    props: { history: view({ error: 'table unreadable' }), drag, onload: noop, onolder: noop, onnewer: noop },
  });
  expect(body).toContain('role="alert"');
  expect(body).toContain("Couldn't read play history: table unreadable");
  expect(body).not.toContain('No plays recorded yet');
});

test('TrackDetail renders the empty hint or the selected track metadata', () => {
  const empty = render(TrackDetail, { props: { detail: null } }).body;
  expect(empty).toContain('Select a track to see its details.');

  const detail = render(TrackDetail, {
    props: {
      detail: {
        trackId: 5,
        title: 'Kick Drum',
        artist: 'Sine Collective',
        album: 'Tools',
        genre: 'Techno',
        year: 2024,
        durationSec: 125,
        bpm: 124,
        key: 'Am',
        camelot: '8A',
        rating: 3,
        playCount: 7,
        dateAddedMs: new Date(2026, 11, 20, 9, 0).getTime(),
        lastPlayedMs: new Date(2026, 11, 22, 18, 5).getTime(),
        comment: 'Peak time',
        path: '/music/kick.wav',
        missing: false,
      },
    },
  }).body;
  expect(detail).toContain('Kick Drum');
  expect(detail).toContain('Sine Collective');
  expect(detail).toContain('3 of 5 stars');
  expect(detail).toContain('124.0');
  expect(detail).toContain('8A');
  expect(detail).toContain('2:05');
  expect(detail).toContain('Peak time');

  const missing = render(TrackDetail, {
    props: {
      detail: {
        trackId: 6,
        title: 'Gone',
        artist: '',
        album: '',
        genre: '',
        year: 0,
        durationSec: 0,
        bpm: null,
        key: '',
        camelot: '',
        rating: 0,
        playCount: 0,
        dateAddedMs: 0,
        lastPlayedMs: null,
        comment: '',
        path: '/music/gone.wav',
        missing: true,
      },
    },
  }).body;
  expect(missing).toContain('The file is missing from this location.');
  expect(missing).toContain('Locate…');
  expect(missing).toContain('Remove');
});

test('Sidebar renders headings from selectable and folders as buttons', () => {
  const { body } = render(Sidebar, {
    props: {
      lines: [
        {
          index: 0,
          depth: 0,
          kind: 'playlists',
          label: 'Playlists',
          playlistId: 0,
          path: '',
          selected: false,
          selectable: false,
        },
        {
          index: 1,
          depth: 1,
          kind: 'folder',
          label: 'Sets',
          playlistId: 3,
          path: '',
          selected: true,
          selectable: true,
        },
      ],
      drag,
      onselect: noop,
    },
  });
  expect(body).toContain('Playlists');
  expect(body).toContain('<button');
  expect(body).toContain('aria-current="true"');
  expect(body).toContain('data-drop="folder:3"');
});

test('Sidebar disables selectable lines while a search is busy', () => {
  const { body } = render(Sidebar, {
    props: {
      lines: [
        {
          index: 0,
          depth: 0,
          kind: 'all',
          label: 'All tracks',
          playlistId: 0,
          path: '',
          selected: false,
          selectable: true,
        },
      ],
      drag,
      busy: true,
      onselect: noop,
    },
  });
  expect(body).toContain('disabled');
});

const row = (index: number): Row => ({
  row: index,
  trackId: index + 1,
  cells: [`Track ${index + 1}`, 'Tester', '124.0', '8A', '2:00', '***--', ''],
  compatible: false,
  mix: 'none',
  selected: false,
  onDeck: null,
  error: null,
  preparing: null,
  colourArgb: null,
  missing: false,
});

const tableView = (overrides: Partial<LibraryView> = {}): LibraryView => ({
  sidebar: [],
  columns: [
    { id: 1, title: 'Title', sortable: true, width: 0, numeric: false, minWindowW: 0 },
    { id: 2, title: 'Artist', sortable: true, width: 0, numeric: false, minWindowW: 0 },
  ],
  search: '',
  placeholder: 'Search',
  naming: null,
  status: '1 track',
  statusIsError: false,
  notice: null,
  rowCount: 1,
  selected: [],
  browsed: 0,
  sort: null,
  stemsAvailable: false,
  stemsInFlight: 0,
  first: 0,
  rows: [row(0)],
  analysis: { queued: 0, running: 0, failed: 0, progress: 0, track: null },
  history: null,
  detail: null,
  ...overrides,
});

test('TrackTable disables sortable headers while a search is busy', () => {
  const { body } = render(TrackTable, {
    props: {
      view: tableView(),
      drag,
      busy: true,
      onwindow: noop,
      onsort: noop,
      onselect: noop,
      onactivate: noop,
      follow: null,
    },
  });
  expect(body).toContain('aria-busy="true"');
  expect(body).toMatch(/<button[^>]*disabled[^>]*>Title/);
  expect(body).toMatch(/<button[^>]*disabled[^>]*>Artist/);
});


test('a missing row is marked in the table', () => {
  const view = tableView();
  view.rows = [{ ...row(0), missing: true }];
  const { body } = render(TrackTable, { props: { view, drag, onwindow: noop, onsort: noop, onselect: noop, onactivate: noop, follow: null } });
  expect(body).toContain('Missing');
  expect(body).toContain('class="row');
});
