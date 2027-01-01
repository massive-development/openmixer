import { expect, test } from 'vitest';
import { watchContext } from './context';

test('a lost context is kept restorable and both changes are reported until stopped', () => {
  const canvas = new EventTarget();
  const log: string[] = [];
  const stop = watchContext(canvas, () => log.push('lost'), () => log.push('restored'));
  const loss = new Event('webglcontextlost', { cancelable: true });
  canvas.dispatchEvent(loss);
  canvas.dispatchEvent(new Event('webglcontextrestored'));
  stop();
  canvas.dispatchEvent(new Event('webglcontextrestored'));
  expect(loss.defaultPrevented).toBe(true);
  expect(log).toEqual(['lost', 'restored']);
});
