import type { SidebarKind } from './ipc';

/** What an empty table says: a search with no matches is not the same as nothing to list. */
export function emptyText(kind: SidebarKind | undefined, search: string): string {
  if (kind === 'folder') return 'Folders hold playlists; choose a playlist to see its tracks.';
  if (search.trim() !== '') return `No tracks match “${search.trim()}”`;
  switch (kind) {
    case 'playlist':
      return 'This playlist is empty.';
    case 'prep':
      return 'The prep queue is empty.';
    case 'watch':
    case 'watches':
      return 'No tracks found in the watch folders yet.';
    default:
      return 'Your library is empty. Add a music folder in Settings → Library.';
  }
}
