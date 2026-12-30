import { render } from 'svelte/server';
import { expect, test } from 'vitest';
import LaserBadge from './LaserBadge.svelte';
import { Header } from './header.svelte';

test('the badge says the laser is armed, names the disarm id and offers no way to arm', () => {
  const { body } = render(LaserBadge, { props: { header: new Header() } });
  expect(body).toContain('Laser armed');
  expect(body).toContain('data-control="laser.disarm"');
  expect(body).toContain('Disarm');
  expect(body.match(/<button/g)).toHaveLength(1);
});
