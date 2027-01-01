/** The settings overlay pages, in the order its nav lists them; Audio is first. */
export interface SettingsPageChoice {
  id: string;
  label: string;
}

export const SETTINGS_PAGES: readonly SettingsPageChoice[] = [
  { id: 'audio', label: 'Audio' },
  { id: 'appearance', label: 'Appearance' },
  { id: 'library', label: 'Library' },
  { id: 'sync', label: 'Sync' },
  { id: 'automix', label: 'Automix' },
  { id: 'recording', label: 'Recording' },
  { id: 'broadcast', label: 'Broadcast' },
  { id: 'dvs', label: 'Turntables' },
  { id: 'video', label: 'Video' },
  { id: 'connector', label: 'Connector' },
  { id: 'discord', label: 'Discord' },
  { id: 'lighting', label: 'Lighting' },
  { id: 'timecode', label: 'Timecode' },
  { id: 'laser', label: 'Laser' },
  { id: 'dmx', label: 'DMX' },
  { id: 'osc', label: 'OSC' },
  { id: 'link', label: 'Link' },
  { id: 'midi', label: 'MIDI' },
  { id: 'mapping', label: 'Mapping' },
  { id: 'plugins', label: 'Plugins' },
  { id: 'stems', label: 'Stems' },
  { id: 'about', label: 'About' },
];

/** The page a `--settings[=TAB]` run opens: `id` when it names a page, else Audio. */
export function initialSettingsPage(id: string | null | undefined): string {
  return SETTINGS_PAGES.some((page) => page.id === id) ? (id as string) : 'audio';
}
