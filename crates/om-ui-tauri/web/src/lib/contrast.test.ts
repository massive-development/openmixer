import { expect, test } from 'vitest';
import { contrastRatio, readableInk } from './contrast';

test('contrastRatio follows the WCAG ratio for black and white', () => {
  expect(contrastRatio('#000000', '#ffffff')).toBeCloseTo(21);
  expect(contrastRatio('#ffffff', '#000000')).toBeCloseTo(21);
  expect(contrastRatio('#121211', '#121211')).toBeCloseTo(1);
  expect(contrastRatio('#fff', '#000')).toBeCloseTo(21);
  expect(contrastRatio('red', '#fff')).toBeNull();
});

test('readableInk picks the theme candidate that reads on the cue colour', () => {
  expect(readableInk('#ffd23f', '#121211', '#ebe8e1')).toBe('#121211');
  expect(readableInk('#000000', '#121211', '#ebe8e1')).toBe('#ebe8e1');
  expect(readableInk('#000080', '#121211', '#ebe8e1')).toBe('#ebe8e1');
  expect(readableInk('#ffffff', '#141310', '#ebe8e1')).toBe('#141310');
  expect(readableInk('#007aff', '#121211', '#ebe8e1')).toBe('#121211');
  expect(readableInk(null, '#121211', '#ebe8e1')).toBe('#121211');
  expect(readableInk('#ffd23f', null, '#ebe8e1')).toBe('#ebe8e1');
  expect(readableInk('#ffd23f', null, null)).toBeNull();
  expect(readableInk('#not-a-colour', '#fff', '#000')).toBe('#fff');
});
