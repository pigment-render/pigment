// Colour strings of the contract: "#rgb" or "#rrggbb".

const HEX = /^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$/;

/** Throws unless `c` is "#rgb" or "#rrggbb". Returns it unchanged. */
export function checkColor(c: string): string {
  if (typeof c !== "string" || !HEX.test(c)) throw new Error(`colour must be "#rgb" or "#rrggbb", got ${JSON.stringify(c)}`);
  return c;
}

/** Colours parsed before, by string. A scene repeats a few colours over thousands of shapes. */
const parsed = new Map<string, readonly [number, number, number]>();
/** The most colours `parsed` keeps: past it, it starts over. */
const PARSED_MAX = 256;

/** "#rgb" / "#rrggbb" to its channels 0..1 (channel / 255), shared: do not change it. Throws for any other string. */
export function parseRgb(c: string): readonly [number, number, number] {
  let rgb = parsed.get(c);
  if (rgb === undefined) {
    // Only a valid colour gets in.
    checkColor(c);
    const h = c.length === 4 ? [...c.slice(1)].map((d) => d + d).join("") : c.slice(1);
    rgb = [parseInt(h.slice(0, 2), 16) / 255, parseInt(h.slice(2, 4), 16) / 255, parseInt(h.slice(4, 6), 16) / 255];
    if (parsed.size >= PARSED_MAX) parsed.clear();
    parsed.set(c, rgb);
  }
  return rgb;
}

/** "#rgb" / "#rrggbb" to straight RGBA channels 0..1 (channel / 255), alpha `alpha`. */
export function parseColor(c: string, alpha: number): [number, number, number, number] {
  const rgb = parseRgb(c);
  return [rgb[0], rgb[1], rgb[2], alpha];
}
