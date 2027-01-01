import { describe, expect, it } from 'vitest';
import { initialSettingsPage, SETTINGS_PAGES } from './pages';

describe('settings pages', () => {
  it('opens the requested tab and falls back to Audio', () => {
    expect(initialSettingsPage('midi')).toBe('midi');
    expect(initialSettingsPage('stems')).toBe('stems');
    expect(initialSettingsPage('video')).toBe('video');
    expect(initialSettingsPage('lighting')).toBe('lighting');
    expect(initialSettingsPage('about')).toBe('about');
    expect(initialSettingsPage('nope')).toBe('audio');
    expect(initialSettingsPage(null)).toBe('audio');
    expect(initialSettingsPage(undefined)).toBe('audio');
  });

  it('lists Audio first and every accepted tab once', () => {
    expect(SETTINGS_PAGES[0].id).toBe('audio');
    expect(new Set(SETTINGS_PAGES.map((p) => p.id)).size).toBe(SETTINGS_PAGES.length);
    for (const id of ['audio', 'appearance', 'library', 'sync', 'automix', 'recording', 'broadcast', 'dvs', 'video', 'connector', 'discord', 'lighting', 'timecode', 'laser', 'dmx', 'osc', 'link', 'midi', 'mapping', 'plugins', 'stems', 'about']) {
      expect(initialSettingsPage(id)).toBe(id);
    }
  });
});
