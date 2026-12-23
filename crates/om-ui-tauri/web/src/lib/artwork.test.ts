import { expect, test } from 'vitest';
import { ARTWORK_HEADER_LEN, artworkAlt, artworkMime, decodeArtwork } from './artwork';

function wire(generation: number, kind: number, width: number, height: number, data: Uint8Array): ArrayBuffer {
  const bytes = new Uint8Array(ARTWORK_HEADER_LEN + data.length);
  const view = new DataView(bytes.buffer);
  view.setBigUint64(0, BigInt(generation), true);
  view.setUint8(8, kind);
  view.setUint32(9, width, true);
  view.setUint32(13, height, true);
  bytes.set(data, ARTWORK_HEADER_LEN);
  return bytes.buffer;
}

const PNG = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3]);
const JPEG = new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 4, 5]);

test('a PNG cover reports its generation, size and bytes', () => {
  const decoded = decodeArtwork(wire(3, 1, 300, 200, PNG));
  expect(decoded).not.toBeNull();
  expect(decoded?.generation).toBe(3);
  expect(decoded?.kind).toBe('png');
  expect([decoded?.width, decoded?.height]).toEqual([300, 200]);
  expect(Array.from(decoded?.data ?? [])).toEqual(Array.from(PNG));
  expect(artworkMime('png')).toBe('image/png');
});

test('a JPEG cover is recognised, and none is a settled empty answer', () => {
  const jpeg = decodeArtwork(wire(4, 2, 8, 6, JPEG));
  expect(jpeg?.kind).toBe('jpeg');
  expect(artworkMime('jpeg')).toBe('image/jpeg');
  expect(decodeArtwork(wire(5, 0, 0, 0, new Uint8Array()))).toEqual({
    generation: 5,
    kind: 'none',
    width: 0,
    height: 0,
    data: new Uint8Array(0),
  });
});

test('short answers, unknown kinds and mismatched signatures are refused', () => {
  expect(decodeArtwork(new ArrayBuffer(ARTWORK_HEADER_LEN - 1))).toBeNull();
  expect(decodeArtwork(wire(1, 9, 4, 4, PNG))).toBeNull();
  expect(decodeArtwork(wire(1, 1, 4, 4, JPEG))).toBeNull();
  expect(decodeArtwork(wire(1, 2, 4, 4, PNG))).toBeNull();
  expect(decodeArtwork(wire(1, 1, 0, 4, PNG))).toBeNull();
  expect(decodeArtwork(wire(1, 1, 4, 4, new Uint8Array()))).toBeNull();
});

test('alt text names the track, and stands alone without a title', () => {
  expect(artworkAlt('Midnight Drive')).toBe('Cover art for Midnight Drive');
  expect(artworkAlt('  ')).toBe('Cover art');
});
