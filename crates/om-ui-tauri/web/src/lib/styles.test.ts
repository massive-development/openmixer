import { readdirSync, readFileSync } from 'node:fs';
import { expect, test } from 'vitest';

const src = new URL('..', import.meta.url);
const read = (file: string) => readFileSync(new URL(file, src), 'utf8');
const styleFiles = readdirSync(src, { recursive: true, encoding: 'utf8' }).filter((f) => /\.(css|svelte)$/.test(f));

test('the accent of native inputs is set once, at the root, from the theme', () => {
  const rules = styleFiles.flatMap((file) =>
    [...read(file).matchAll(/accent-color:\s*([^;]+);/g)].map((m) => [file, m[1]]),
  );
  expect(rules).toEqual([['app.css', 'var(--om-accent-0)']]);
  expect(read('app.css')).toMatch(/:root\s*\{[^}]*accent-color/);
});

test('the deck stems status wraps instead of being cut', () => {
  const rule = /\n {2}\.status \{[^}]*\}/.exec(read('lib/deck/StemsPanel.svelte'))?.[0];
  expect(rule).toBeDefined();
  expect(rule).not.toMatch(/nowrap|ellipsis|overflow:\s*hidden/);
});
