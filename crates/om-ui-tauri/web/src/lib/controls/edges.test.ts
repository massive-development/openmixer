import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';

// The resting edge of a control is the only cue to where it is, so it takes the 3:1 token.
const CONTROLS: [string, string][] = [
  ['./Button.svelte', '.btn'],
  ['./Fader.svelte', '.slot'],
  ['../deck/DeckPanel.svelte', '.tab'],
  ['../deck/StemsPanel.svelte', '.btn'],
  ['../sampler/SamplerStrip.svelte', '.pad'],
  ['../header/RecordButton.svelte', '.record'],
  ['../library/Library.svelte', '.search'],
  ['../settings/shared.css', '.s-btn'],
  ['../settings/shared.css', '.s-field'],
  ['../settings/QueuePanel.svelte', 'button'],
];

test.each(CONTROLS)('%s %s has a strong edge', (file, selector) => {
  const css = new TextDecoder().decode(readFileSync(new URL(file, import.meta.url)));
  const lines = css.split('\n').map((l) => l.trim()).join('\n');
  const rules = lines.split(`\n${selector} {`).slice(1).map((rule) => rule.split('}')[0]).join('');
  expect(rules).toContain('var(--om-border-strong)');
  expect(rules).not.toContain('var(--om-border)');
});
