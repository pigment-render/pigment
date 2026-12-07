// Colour strings of the contract: "#rgb" or "#rrggbb".

const HEX = /^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$/;

/** Throws unless `c` is "#rgb" or "#rrggbb". Returns it unchanged. */
export function checkColor(c: string): string {
  if (typeof c !== "string" || !HEX.test(c)) throw new Error(`colour must be "#rgb" or "#rrggbb", got ${JSON.stringify(c)}`);
  return c;
}

/** "#rgb" / "#rrggbb" to straight RGBA channels 0..1 (channel / 255), alpha `alpha`. */
export function parseColor(c: string, alpha: number): [number, number, number, number] {
  checkColor(c);
  const h = c.length === 4 ? [...c.slice(1)].map((d) => d + d).join("") : c.slice(1);
  return [parseInt(h.slice(0, 2), 16) / 255, parseInt(h.slice(2, 4), 16) / 255, parseInt(h.slice(4, 6), 16) / 255, alpha];
}
