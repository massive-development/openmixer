/** The output window's frame packet, as `video_packet` in Rust packs it. */

const HEADER = 16;

export interface VideoPacket {
  /** 0 with `height` 0 when there is no picture. */
  width: number;
  height: number;
  frame: number;
  pixels: Uint8ClampedArray<ArrayBuffer>;
}

/** The packet, or `null` when there is nothing new or the bytes do not add up. */
export function decodeVideoPacket(bytes: ArrayBuffer): VideoPacket | null {
  if (bytes.byteLength < HEADER) return null;
  const view = new DataView(bytes);
  const width = view.getUint32(0, true);
  const height = view.getUint32(4, true);
  const frame = Number(view.getBigUint64(8, true));
  if (bytes.byteLength - HEADER !== width * height * 4) return null;
  return { width, height, frame, pixels: new Uint8ClampedArray(bytes, HEADER) };
}
