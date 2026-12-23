/**
 * The `artwork` command's binary answer: generation (u64 LE), kind (0 none, 1 PNG, 2 JPEG),
 * width and height (u32 LE), then the image bytes unchanged.
 */

export const ARTWORK_HEADER_LEN = 17;

export type ArtworkKind = 'none' | 'png' | 'jpeg';

export interface ArtworkWire {
  generation: number;
  kind: ArtworkKind;
  width: number;
  height: number;
  data: Uint8Array<ArrayBuffer>;
}

/** An `artwork` answer; null when it is too short, has an unknown kind or bad header bytes. */
export function decodeArtwork(buf: ArrayBuffer): ArtworkWire | null {
  if (buf.byteLength < ARTWORK_HEADER_LEN) return null;
  const view = new DataView(buf);
  const generation = Number(view.getBigUint64(0, true));
  const code = view.getUint8(8);
  const width = view.getUint32(9, true);
  const height = view.getUint32(13, true);
  const data = new Uint8Array(buf, ARTWORK_HEADER_LEN);
  if (code === 0) {
    return { generation, kind: 'none', width: 0, height: 0, data: new Uint8Array(new ArrayBuffer(0)) };
  }
  if (code !== 1 && code !== 2) return null;
  if (width <= 0 || height <= 0 || data.length === 0) return null;
  if (code === 1 && !(data[0] === 0x89 && data[1] === 0x50 && data[2] === 0x4e && data[3] === 0x47)) return null;
  if (code === 2 && !(data[0] === 0xff && data[1] === 0xd8)) return null;
  return { generation, kind: code === 1 ? 'png' : 'jpeg', width, height, data };
}

/** The image MIME type for the two formats a cover can be. */
export function artworkMime(kind: Exclude<ArtworkKind, 'none'>): string {
  return kind === 'png' ? 'image/png' : 'image/jpeg';
}

/** The alt text of a cover; just "Cover art" when the track has no title yet. */
export function artworkAlt(title: string): string {
  const name = title.trim();
  return name ? `Cover art for ${name}` : 'Cover art';
}
