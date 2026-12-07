// The number rules both adapters share, so SvgCanvas and PigmentCanvas draw the same scene.
//
// - Geometry, opacities, blur, region and colour matrix values: Seedwall's `n()`, rounded to 2
//   decimals (Seedwall/src/generators/shared/svg.ts). SvgCanvas writes `n(v)`; PigmentCanvas uses
//   `q(v)`, the same number, so the PNG draws what the SVG says.
// - Transform matrices: written in full (`nm`), not rounded.
// - Noise base frequencies: 6 decimals (`qf`), Seedwall's own rounding of its frequencies. Seeds as given.

/** Seedwall's n(): round to 2 decimals, as a string. */
export const n = (v: number): string => String(Math.round(v * 100) / 100);

/** n() as a number. */
export const q = (v: number): number => Math.round(v * 100) / 100;

/** Noise base frequency: rounded to 6 decimals, as Seedwall rounds them (R4). */
export const qf = (v: number): number => Math.round(v * 1e6) / 1e6;

/** A solid paint's final opacity: n(paint) x n(draw), rounded by n(). Both adapters use this number. */
export const solidOpacity = (paint: number | undefined, draw: number | undefined): number => q(q(paint ?? 1) * q(draw ?? 1));

/** Transform matrix entries: written in full (2 decimals would move a rotated point far from the origin by whole pixels). */
export const nm = (v: number): string => String(v === 0 ? 0 : v);
