import { afterAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { ARTWORK_HEADER_LEN } from './artwork';

vi.mock('./ipc', () => ({ artwork: vi.fn(), onArtworkChanged: vi.fn() }));

const { artwork, onArtworkChanged } = await import('./ipc');
const { ArtworkCache } = await import('./artworkCache.svelte');

interface Deferred {
  promise: Promise<ArrayBuffer>;
  resolve: (value: ArrayBuffer) => void;
  reject: (reason: unknown) => void;
}

function deferred(): Deferred {
  let resolve!: (value: ArrayBuffer) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<ArrayBuffer>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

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

const PNG = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 1, 2, 3]);
const EMPTY = new Uint8Array(0);
const flush = (): Promise<void> => new Promise((resolve) => setTimeout(resolve, 0));

const artworkMock = vi.mocked(artwork);
const changedMock = vi.mocked(onArtworkChanged);
const createUrl = vi.fn((_source: Blob | MediaSource) => 'blob:test');
const revokeUrl = vi.fn((_url: string) => {});
const createSpy = vi.spyOn(URL, 'createObjectURL').mockImplementation(createUrl);
const revokeSpy = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(revokeUrl);

let emit: ((change: { trackId: number; generation: number }) => void) | null = null;
let nextUrl = 0;

interface Call {
  trackId: number;
  answer: Deferred;
}

function mockRequests(): Call[] {
  const calls: Call[] = [];
  artworkMock.mockImplementation((trackId: number) => {
    const answer = deferred();
    calls.push({ trackId, answer });
    return answer.promise;
  });
  return calls;
}

async function cache() {
  const instance = new ArtworkCache();
  await instance.start();
  return instance;
}

beforeEach(() => {
  artworkMock.mockReset();
  changedMock.mockReset();
  createUrl.mockReset();
  createUrl.mockImplementation(() => `blob:test-${++nextUrl}`);
  revokeUrl.mockReset();
  nextUrl = 0;
  emit = null;
  changedMock.mockImplementation(async (cb) => {
    emit = cb;
    return () => {};
  });
});

afterAll(() => {
  createSpy.mockRestore();
  revokeSpy.mockRestore();
});

describe('ArtworkCache lifecycle', () => {
  it('requests a track once while any viewer holds it and revokes its URL with the last release', async () => {
    const covers = await cache();
    const calls = mockRequests();
    covers.acquire(7);
    expect(artworkMock).toHaveBeenCalledTimes(1);
    expect(calls.map((call) => call.trackId)).toEqual([7]);

    covers.acquire(7);
    expect(artworkMock).toHaveBeenCalledTimes(1);
    calls[0].answer.resolve(wire(1, 1, 4, 4, PNG));
    await flush();
    expect(covers.images[7]).toMatchObject({ url: 'blob:test-1', width: 4, height: 4 });

    covers.release(7);
    expect(revokeUrl).not.toHaveBeenCalled();
    expect(covers.images[7]?.url).toBe('blob:test-1');

    covers.release(7);
    expect(revokeUrl).toHaveBeenCalledWith('blob:test-1');
    expect(Object.hasOwn(covers.images, 7)).toBe(false);
  });

  it('drops a released request answer and loads again when the track is reacquired', async () => {
    const covers = await cache();
    const calls = mockRequests();
    covers.acquire(8);
    covers.release(8);
    calls[0].answer.resolve(wire(1, 1, 4, 4, PNG));
    await flush();
    expect(createUrl).not.toHaveBeenCalled();
    expect(Object.hasOwn(covers.images, 8)).toBe(false);

    covers.acquire(8);
    expect(artworkMock).toHaveBeenCalledTimes(2);
    calls[1].answer.resolve(wire(1, 1, 4, 4, PNG));
    await flush();
    expect(covers.images[8]?.url).toBe('blob:test-1');

    covers.release(8);
    covers.acquire(8);
    expect(artworkMock).toHaveBeenCalledTimes(3);
    calls[2].answer.resolve(wire(2, 1, 4, 4, PNG));
    await flush();
    expect(revokeUrl).toHaveBeenCalledWith('blob:test-1');
    expect(covers.images[8]?.url).toBe('blob:test-2');
  });

  it('ignores an old answer that arrives after a release and reacquire', async () => {
    const covers = await cache();
    const calls = mockRequests();
    covers.acquire(12);
    covers.release(12);
    covers.acquire(12);
    expect(artworkMock).toHaveBeenCalledTimes(2);

    calls[1].answer.resolve(wire(1, 1, 4, 4, PNG));
    await flush();
    expect(covers.images[12]?.url).toBe('blob:test-1');

    calls[0].answer.resolve(wire(5, 1, 4, 4, PNG));
    await flush();
    expect(covers.images[12]?.url).toBe('blob:test-1');
    expect(createUrl).toHaveBeenCalledTimes(1);
  });

  it('reloads on artwork-changed and revokes the old URL when the cover changes or becomes none', async () => {
    const covers = await cache();
    const calls = mockRequests();
    covers.acquire(9);
    calls[0].answer.resolve(wire(1, 1, 4, 4, PNG));
    await flush();
    expect(covers.images[9]?.url).toBe('blob:test-1');

    emit?.({ trackId: 9, generation: 2 });
    expect(calls).toHaveLength(2);
    calls[1].answer.resolve(wire(2, 1, 5, 5, PNG));
    await flush();
    expect(revokeUrl).toHaveBeenCalledWith('blob:test-1');
    expect(covers.images[9]).toMatchObject({ url: 'blob:test-2', width: 5, height: 5 });

    emit?.({ trackId: 9, generation: 3 });
    expect(calls).toHaveLength(3);
    calls[2].answer.resolve(wire(3, 0, 0, 0, EMPTY));
    await flush();
    expect(revokeUrl).toHaveBeenCalledWith('blob:test-2');
    expect(Object.hasOwn(covers.images, 9)).toBe(true);
    expect(covers.images[9]).toBeNull();
  });

  it('ignores stale answers and same or older artwork-changed events', async () => {
    const covers = await cache();
    const calls = mockRequests();
    covers.acquire(10);
    calls[0].answer.resolve(wire(3, 1, 4, 4, PNG));
    await flush();
    const shown = covers.images[10]?.url;

    emit?.({ trackId: 10, generation: 3 });
    emit?.({ trackId: 10, generation: 2 });
    emit?.({ trackId: 99, generation: 9 });
    expect(calls).toHaveLength(1);

    emit?.({ trackId: 10, generation: 4 });
    expect(calls).toHaveLength(2);
    calls[1].answer.resolve(wire(3, 1, 4, 4, PNG));
    await flush();
    expect(covers.images[10]?.url).toBe(shown);
    expect(createUrl).toHaveBeenCalledTimes(1);
    expect(revokeUrl).not.toHaveBeenCalled();
  });

  it('waits for a pending answer and reloads once when an event arrives during the load', async () => {
    const covers = await cache();
    const calls = mockRequests();
    covers.acquire(11);
    emit?.({ trackId: 11, generation: 2 });
    expect(calls).toHaveLength(1);

    calls[0].answer.resolve(wire(0, 0, 0, 0, EMPTY));
    await flush();
    expect(calls).toHaveLength(2);
    calls[1].answer.resolve(wire(2, 1, 4, 4, PNG));
    await flush();
    expect(covers.images[11]?.url).toBe('blob:test-1');
  });

  it('settles a missing cover as null without creating a URL', async () => {
    const covers = await cache();
    const calls = mockRequests();
    covers.acquire(13);
    calls[0].answer.resolve(wire(1, 0, 0, 0, EMPTY));
    await flush();
    expect(Object.hasOwn(covers.images, 13)).toBe(true);
    expect(covers.images[13]).toBeNull();
    expect(createUrl).not.toHaveBeenCalled();
    expect(revokeUrl).not.toHaveBeenCalled();
  });

  it('keeps the shown cover when a reload returns generation 0, then revokes it when the cover is gone', async () => {
    const covers = await cache();
    const calls = mockRequests();
    covers.acquire(14);
    calls[0].answer.resolve(wire(1, 1, 4, 4, PNG));
    await flush();
    expect(covers.images[14]?.url).toBe('blob:test-1');

    // A rescan invalidated the cover; the shell dropped it and answered 0 while it reloads.
    emit?.({ trackId: 14, generation: 2 });
    expect(calls).toHaveLength(2);
    calls[1].answer.resolve(wire(0, 0, 0, 0, EMPTY));
    await flush();
    expect(covers.images[14]?.url).toBe('blob:test-1');
    expect(revokeUrl).not.toHaveBeenCalled();

    // The reload settled with no cover: the old URL is revoked and the placeholder returns.
    emit?.({ trackId: 14, generation: 3 });
    expect(calls).toHaveLength(3);
    calls[2].answer.resolve(wire(3, 0, 0, 0, EMPTY));
    await flush();
    expect(revokeUrl).toHaveBeenCalledWith('blob:test-1');
    expect(Object.hasOwn(covers.images, 14)).toBe(true);
    expect(covers.images[14]).toBeNull();
  });

  it('reloads every subscribed cover on a coalesced resync event', async () => {
    const covers = await cache();
    const calls = mockRequests();
    covers.acquire(15);
    covers.acquire(16);
    calls[0].answer.resolve(wire(1, 1, 4, 4, PNG));
    calls[1].answer.resolve(wire(2, 1, 4, 4, PNG));
    await flush();

    emit?.({ trackId: 0, generation: 10 });
    expect(calls).toHaveLength(4);
    expect(calls.slice(2).map((call) => call.trackId)).toEqual([15, 16]);
    calls[2].answer.resolve(wire(11, 1, 5, 5, PNG));
    calls[3].answer.resolve(wire(12, 1, 6, 6, PNG));
    await flush();
    expect(covers.images[15]).toMatchObject({ width: 5, height: 5 });
    expect(covers.images[16]).toMatchObject({ width: 6, height: 6 });

    emit?.({ trackId: 0, generation: 10 });
    expect(calls).toHaveLength(4);
  });
});
