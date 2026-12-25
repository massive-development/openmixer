import { expect, test, vi } from 'vitest';

const invoke = vi.hoisted(() => vi.fn(() => Promise.resolve()));
vi.mock('@tauri-apps/api/core', async (original) => ({ ...(await original<object>()), invoke }));

import { automixChooseNext, automixQueue } from '../ipc';

test('the queue commands carry the names and arguments Rust registers', async () => {
  await automixQueue();
  await automixChooseNext(7);
  await automixChooseNext(null);
  expect(invoke.mock.calls).toEqual([
    ['automix_queue'],
    ['automix_choose_next', { trackId: 7 }],
    ['automix_choose_next', { trackId: null }],
  ]);
});
