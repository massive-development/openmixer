import { describe, expect, it } from 'vitest';
import { deviceChoices, DVS_MODES, exportName, exportSeconds, modeNote, speedText, stateText, vinylTime } from './dvs';

describe('dvs page wording', () => {
  it('explains every mode and nothing else', () => {
    expect(DVS_MODES.map((m) => m.id)).toEqual(['absolute', 'relative', 'internal', 'thru']);
    for (const m of DVS_MODES) expect(modeNote(m.id)).not.toBe('');
    expect(modeNote('warp')).toBe('');
  });

  it('puts off and no input before the decoder state', () => {
    expect(stateText({ enabled: false, inputDevice: '', state: 'noSignal' })).toBe('Off');
    expect(stateText({ enabled: true, inputDevice: '', state: 'noSignal' })).toBe('No input');
    expect(stateText({ enabled: true, inputDevice: 'Phono', state: 'locked' })).toBe('Locked');
  });

  it('formats vinyl time and signed speed', () => {
    expect(vinylTime(845.34)).toBe('14:05.3');
    expect(vinylTime(59.97)).toBe('1:00.0');
    expect(vinylTime(-3)).toBe('0:00.0');
    expect(vinylTime(Number.NaN)).toBe('0:00.0');
    expect(speedText(1)).toBe('+100.0 %');
    expect(speedText(-0.5)).toBe('−50.0 %');
    expect(speedText(-0.00001)).toBe('0.0 %');
  });

  it('accepts only export lengths the app takes, and names the file after them', () => {
    expect(exportSeconds('15', 30, 3600)).toBe(900);
    expect(exportSeconds('0.5', 30, 3600)).toBe(30);
    for (const bad of ['', ' ', '0', '61', 'ten', '-5']) expect(exportSeconds(bad, 30, 3600)).toBeNull();
    expect(exportName(900, 44100)).toBe('openmixer-timecode-15min-44.1k.wav');
    expect(exportName(90, 48000)).toBe('openmixer-timecode-1.5min-48k.wav');
  });

  it('keeps a stored device that is not connected', () => {
    expect(deviceChoices(['A'], '').map((c) => c.value)).toEqual(['', 'A']);
    expect(deviceChoices(['A'], 'A')).toHaveLength(2);
    expect(deviceChoices([], 'Phono')[1]).toEqual({ value: 'Phono', label: 'Phono (not connected)' });
  });
});
