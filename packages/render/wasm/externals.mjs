// Adapts `{ rgba, x, y, w, h }[]` to the flat form the WASM exports take
// (renderFlat / renderPngFlat): concatenated RGBA plus [x, y, w, h] per slot.
export function flattenExternals(externals = []) {
  let total = 0;
  for (const e of externals) total += e.rgba.length;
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
