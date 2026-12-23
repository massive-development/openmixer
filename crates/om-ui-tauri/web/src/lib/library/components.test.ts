import { render } from 'svelte/server';
import { expect, test } from 'vitest';
import type { Drag } from './dragger.svelte';
import History from './History.svelte';
import type { HistoryEntry, HistoryView } from './ipc';
import Sidebar from './Sidebar.svelte';
import TrackDetail from './TrackDetail.svelte';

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
      history: view({ total: 3, entries: [entry(1, 'Alpha'), entry(2, 'Bravo')] }),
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
});

test('History offers Newer on a later page and disables paging and Load while busy', () => {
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
