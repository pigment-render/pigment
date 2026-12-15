// Turns a loaded pigment-wasm module (web or node build) into the contract functions.
import { flattenExternals } from "./externals.mjs";

// A quality name ("fast", "exact", "turbo"), or the older boolean `exact` (true is "exact").
const qualityName = (q) => (q === true ? "exact" : q === false || q === undefined ? "fast" : q);

/**
 * `renew` (optional) returns a fresh bound instance. Before each call, an instance the glue marks
 * `broken` (an earlier call trapped, or was stopped mid-way, as when a Worker request is killed for
 * CPU time) is replaced with `renew()`, so the isolate's next request works. Without `renew`, the
 * glue's own error says the instance cannot be used again.
 */
export function bindApi(wasm, renew) {
  const live = () => {
    if (wasm.broken && renew) wasm = renew();
    return wasm;
  };
  return {
    render(cmds, quality, externals = []) {
      const { rgba, meta } = flattenExternals(externals);
      return live().renderFlat(cmds, qualityName(quality), rgba, meta);
    },
    renderPng(cmds, quality, externals = [], encode, alpha) {
      const { rgba, meta } = flattenExternals(externals);
      return live().renderPngFlat(cmds, qualityName(quality), rgba, meta, encode, alpha);
    },
    encodePng(rgba, width, height, alpha, encode) {
      return live().encodePng(rgba, width, height, alpha, encode);
    },
  };
}
