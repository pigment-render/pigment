// Adapts `{ rgba, x, y, w, h }[]` to the flat form the WASM exports take
// (renderFlat / renderPngFlat): concatenated RGBA plus [x, y, w, h] per slot.
const isUint = (n) => Number.isInteger(n) && n >= 0 && n <= 0xffffffff;

export function flattenExternals(externals = []) {
  let total = 0;
  externals.forEach((e, i) => {
    if (!(e.rgba instanceof Uint8Array)) throw new Error(`external ${i}: rgba must be a Uint8Array`);
    for (const k of ["x", "y", "w", "h"]) {
      if (!isUint(e[k])) throw new Error(`external ${i}: ${k} must be a non-negative integer`);
    }
    if (e.rgba.length !== e.w * e.h * 4) {
      throw new Error(`external ${i}: rgba length ${e.rgba.length} is not w * h * 4`);
    }
    total += e.rgba.length;
  });
  const rgba = new Uint8Array(total);
  const meta = new Uint32Array(externals.length * 4);
  let at = 0;
  externals.forEach((e, i) => {
    rgba.set(e.rgba, at);
    at += e.rgba.length;
    meta.set([e.x, e.y, e.w, e.h], i * 4);
  });
  return { rgba, meta };
}
