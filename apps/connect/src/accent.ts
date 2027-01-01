// A colour of one's own in place of the accent of the look: on the buttons, on one's own
// messages and on links.

/** The colours offered beside the free choice. */
export const ACCENTS = ['#1F6FEB', '#0B7A5C', '#C2410C', '#BE185D', '#7A4FE0', '#FFD21F'] as const;

export const isColour = (value: string | null): value is string => value !== null && /^#[0-9a-f]{6}$/i.test(value);

/** Black or white, whichever is easier to read on the colour. */
export function onColour(colour: string): '#000000' | '#FFFFFF' {
  const [red = 0, green = 0, blue = 0] = [1, 3, 5].map((at) => {
    const channel = parseInt(colour.slice(at, at + 2), 16) / 255;
    return channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  });
  // Where the contrast with black and with white is the same.
  return 0.2126 * red + 0.7152 * green + 0.0722 * blue > 0.179 ? '#000000' : '#FFFFFF';
}

/**
 * Mixing with the colour of the text keeps links readable in a light and in a dark
 * theme alike: the one darkens the colour, the other lightens it.
 */
export function applyAccent(root: HTMLElement, accent: string | null): void {
  const properties: [string, string | null][] = [
    ['--accent', accent],
    ['--on-accent', accent && onColour(accent)],
    ['--count', accent],
    ['--on-count', accent && onColour(accent)],
    ['--accent-hover', accent && `color-mix(in srgb, ${accent} 85%, var(--ink))`],
    ['--accent-ink', accent && `color-mix(in srgb, ${accent} 55%, var(--ink))`],
  ];
  for (const [name, value] of properties) {
    if (value === null) root.style.removeProperty(name);
    else root.style.setProperty(name, value);
  }
}
