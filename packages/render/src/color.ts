// Colour strings of the contract: "#rgb" or "#rrggbb".
//
// Parsed by character code, without a regular expression: a fresh request runs this cold, and a
// regex is compiled on its first use.

/** The value of hex digit `c` (a char code), or -1 for anything else: the class [0-9a-fA-F]. */
function hexDigit(c: number): number {
  if (c >= 48 && c <= 57) return c - 48;
  if (c >= 97 && c <= 102) return c - 87;
  if (c >= 65 && c <= 70) return c - 55;
  return -1;
}

/** "#" then 3 or 6 hex digits, nothing else (the old /^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$/). */
function isHex(c: unknown): c is string {
  if (typeof c !== "string" || (c.length !== 4 && c.length !== 7) || c.charCodeAt(0) !== 35) return false;
  for (let i = 1; i < c.length; i++) if (hexDigit(c.charCodeAt(i)) < 0) return false;
  return true;
}

/** Throws unless `c` is "#rgb" or "#rrggbb". Returns it unchanged. */
export function checkColor(c: string): string {
  if (!isHex(c)) throw new Error(`colour must be "#rgb" or "#rrggbb", got ${JSON.stringify(c)}`);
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
    // A channel is its two digits (or one digit twice, for "#rgb") as a byte.
    const ch = (i: number): number => (c.length === 4 ? hexDigit(c.charCodeAt(i + 1)) * 17 : hexDigit(c.charCodeAt(2 * i + 1)) * 16 + hexDigit(c.charCodeAt(2 * i + 2)));
    rgb = [ch(0) / 255, ch(1) / 255, ch(2) / 255];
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
