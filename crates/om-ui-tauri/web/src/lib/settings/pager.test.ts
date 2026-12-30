import { expect, test } from 'vitest';
import type { View } from './devices';
import { Pager } from './pager.svelte';

const view = (page: number, notice: View<number>['notice'] = null): View<number> => ({ page, notice });

test('only a refused edit counts, whether it throws or answers with an error notice', async () => {
  const pager = new Pager<number>(() => Promise.resolve(view(1)));
  await pager.send(() => Promise.resolve(view(2)));
  await pager.send(() => Promise.reject(new Error('read failed')), false);
  expect(pager.refusals.count).toBe(0);
  await pager.send(() => Promise.reject(new Error('refused')));
  await pager.send(() => Promise.resolve(view(2, { text: 'refused', error: true })));
  await pager.send(() => Promise.resolve(view(3, { text: 'saved', error: false })));
  expect(pager.refusals.count).toBe(2);
});
