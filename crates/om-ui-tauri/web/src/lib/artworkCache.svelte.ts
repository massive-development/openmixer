import { artworkMime, decodeArtwork } from './artwork';
import { artwork, onArtworkChanged } from './ipc';

/** A loaded cover, shown from an object URL that stays alive while the cover is subscribed. */
export interface ArtworkImage {
  url: string;
  width: number;
  height: number;
}

/** `artwork-changed` track id meaning every active cover may be stale and should reload. */
export const ARTWORK_RESYNC_TRACK_ID = 0;

interface Slot {
  /** The generation already applied; 0 while the first answer is pending. */
  generation: number;
  loading: boolean;
  reload: boolean;
  /** Mounted components showing this track's cover. */
  refs: number;
}

/**
 * Covers by track id, shared by the deck headers and the library table. One request per track
 * goes to the shell; `artwork-changed` brings the result, and a cover is released (and its object
 * URL revoked) when no component shows it.
 */
export class ArtworkCache {
  /** Raw: replaced whole so Svelte components see the change. Null means "settled with no cover". */
  images: Record<number, ArtworkImage | null> = $state.raw({});
  private slots = new Map<number, Slot>();
  private resyncGeneration = 0;

  /** Starts following the shell's artwork results; resolves with the unlisten call. */
  async start(): Promise<() => void> {
    return onArtworkChanged(({ trackId, generation }) => this.onChanged(trackId, generation));
  }

  /** A component starts showing `trackId`; asks the shell once for its cover. */
  acquire(trackId: number): void {
    if (!Number.isSafeInteger(trackId) || trackId <= 0) return;
    let slot = this.slots.get(trackId);
    if (!slot) {
      slot = { generation: 0, loading: false, reload: false, refs: 0 };
      this.slots.set(trackId, slot);
      void this.load(trackId);
    }
    slot.refs += 1;
  }

  /** A component stops showing `trackId`; the last one drops the cover and its object URL. */
  release(trackId: number): void {
    const slot = this.slots.get(trackId);
    if (!slot) return;
    slot.refs -= 1;
    if (slot.refs > 0) return;
    this.slots.delete(trackId);
    this.revoke(trackId);
    if (Object.hasOwn(this.images, trackId)) {
      const next = { ...this.images };
      delete next[trackId];
      this.images = next;
    }
  }

  /** Revokes the object URL of the cover shown for `trackId`, if there is one. */
  private revoke(trackId: number): void {
    const previous = this.images[trackId];
    if (previous) URL.revokeObjectURL(previous.url);
  }

  private onChanged(trackId: number, generation: number): void {
    if (trackId === ARTWORK_RESYNC_TRACK_ID) {
      if (generation <= this.resyncGeneration) return;
      this.resyncGeneration = generation;
      this.reloadAll();
      return;
    }
    const slot = this.slots.get(trackId);
    if (!slot || generation <= slot.generation) return;
    if (slot.loading) {
      slot.reload = true;
      return;
    }
    void this.load(trackId);
  }

  /** A rescan invalidated covers; ask the shell for fresh copies of everything subscribed. */
  private reloadAll(): void {
    for (const [trackId, slot] of this.slots) {
      if (slot.loading) {
        slot.reload = true;
      } else {
        void this.load(trackId);
      }
    }
  }

  private async load(trackId: number): Promise<void> {
    const slot = this.slots.get(trackId);
    if (!slot || slot.loading) return;
    slot.loading = true;
    try {
      const decoded = decodeArtwork(await artwork(trackId));
      if (this.slots.get(trackId) !== slot || !decoded) return;
      if (decoded.generation <= slot.generation) return;
      slot.generation = decoded.generation;
      if (decoded.kind === 'none') {
        this.revoke(trackId);
        this.images = { ...this.images, [trackId]: null };
        return;
      }
      const url = URL.createObjectURL(new Blob([decoded.data], { type: artworkMime(decoded.kind) }));
      this.revoke(trackId);
      this.images = {
        ...this.images,
        [trackId]: { url, width: decoded.width, height: decoded.height },
      };
    } catch (error) {
      console.error(`openmixer: artwork ${trackId}`, error);
    } finally {
      if (this.slots.get(trackId) === slot) {
        slot.loading = false;
        if (slot.reload) {
          slot.reload = false;
          void this.load(trackId);
        }
      }
    }
  }
}

/** The one cache the decks and the library share. */
export const artworks = new ArtworkCache();
