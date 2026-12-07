// The number rules both adapters share, so SvgCanvas and PigmentCanvas draw the same scene.
//
// - Geometry, opacities, blur, region and colour matrix values: Seedwall's `n()`, rounded to 2
//   decimals (Seedwall/src/generators/shared/svg.ts). SvgCanvas writes `n(v)`; PigmentCanvas uses
//   `q(v)`, the same number, so the PNG draws what the SVG says.
// - Transform matrices: written in full (`nm`), not rounded.
// - Noise base frequencies and seeds: written as given (Seedwall rounds its frequencies itself).

/** Seedwall's n(): round to 2 decimals, as a string. */
export const n = (v: number): string => String(Math.round(v * 100) / 100);

/** n() as a number. */
export const q = (v: number): number => Math.round(v * 100) / 100;

/** Transform matrix entries: written in full (2 decimals would move a rotated point far from the origin by whole pixels). */
export const nm = (v: number): string => String(v === 0 ? 0 : v);
