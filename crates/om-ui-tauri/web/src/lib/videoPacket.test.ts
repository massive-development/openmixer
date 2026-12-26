import { describe, expect, it } from 'vitest';
import { decodeVideoPacket } from './videoPacket';

function packet(width: number, height: number, frame: number, pixels: number[]): ArrayBuffer {
  const bytes = new ArrayBuffer(16 + pixels.length);
  const view = new DataView(bytes);
  view.setUint32(0, width, true);
  view.setUint32(4, height, true);
  view.setBigUint64(8, BigInt(frame), true);
  new Uint8Array(bytes, 16).set(pixels);
  return bytes;
}

describe('video output packets', () => {
  it('reads the size, number and pixels', () => {
    const got = decodeVideoPacket(packet(2, 1, 9, [1, 2, 3, 255, 4, 5, 6, 255]));
    expect(got).toMatchObject({ width: 2, height: 1, frame: 9 });
    expect(Array.from(got?.pixels ?? [])).toEqual([1, 2, 3, 255, 4, 5, 6, 255]);
  });

  it('tells I420 planes from RGBA by their length', () => {
    expect(decodeVideoPacket(packet(2, 2, 3, [16, 16, 16, 16, 128, 128]))).toMatchObject({ planar: true, width: 2 });
    expect(decodeVideoPacket(packet(2, 1, 3, [0, 0, 0, 255, 0, 0, 0, 255]))).toMatchObject({ planar: false });
  });

  it('reads the empty picture that clears the window', () => {
    expect(decodeVideoPacket(packet(0, 0, 0, []))).toMatchObject({ width: 0, height: 0 });
  });

  it('ignores nothing new and truncated bytes', () => {
    expect(decodeVideoPacket(new ArrayBuffer(0))).toBeNull();
    expect(decodeVideoPacket(packet(2, 2, 1, [0, 0, 0, 255]))).toBeNull();
  });
});
