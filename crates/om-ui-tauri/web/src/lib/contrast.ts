/** A parsed sRGB colour, 0..255 per channel. */
type Rgb = [number, number, number];

function parseHex(colour: string | null | undefined): Rgb | null {
  const text = colour?.trim();
  if (!text || !text.startsWith('#')) return null;
  const hex = text.slice(1);
  const full =
    hex.length === 3
      ? hex
          .split('')
          .map((c) => c + c)
          .join('')
      : hex;
  if (!/^[0-9a-f]{6}$/i.test(full)) return null;
  return [
    parseInt(full.slice(0, 2), 16),
    parseInt(full.slice(2, 4), 16),
    parseInt(full.slice(4, 6), 16),
  ];
}

function channel(value: number): number {
  const s = value / 255;
  return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
}

function luminance([r, g, b]: Rgb): number {
  return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b);
}

/** WCAG contrast ratio between two readable hex colours, or null when either cannot be read. */
export function contrastRatio(a: string, b: string): number | null {
  const ca = parseHex(a);
  const cb = parseHex(b);
  if (!ca || !cb) return null;
  const la = luminance(ca);
  const lb = luminance(cb);
  return (Math.max(la, lb) + 0.05) / (Math.min(la, lb) + 0.05);
}

/**
 * The candidate theme colour with more contrast on `background`; a missing or unreadable
 * background or candidate falls back to the other candidate, or null when neither is usable.
 */
export function readableInk(
  background: string | null | undefined,
  first: string | null | undefined,
  second: string | null | undefined,
): string | null {
  const a = first?.trim() || null;
  const b = second?.trim() || null;
  if (!a) return b;
  if (!b) return a;
  const ratioA = contrastRatio(background ?? '', a);
  const ratioB = contrastRatio(background ?? '', b);
  if (ratioA === null || ratioB === null) return a;
  return ratioA >= ratioB ? a : b;
}
