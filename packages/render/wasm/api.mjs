// Turns a loaded pigment-wasm module (web or node build) into the contract functions.
import { flattenExternals } from "./externals.mjs";

// A quality name ("fast", "exact", "turbo"), or the older boolean `exact` (true is "exact").
const qualityName = (q) => (q === true ? "exact" : q === false || q === undefined ? "fast" : q);

export function bindApi(wasm) {
  return {
    render(cmds, quality, externals = []) {
      const { rgba, meta } = flattenExternals(externals);
      return wasm.renderFlat(cmds, qualityName(quality), rgba, meta);
    },
    renderPng(cmds, quality, externals = [], encode, alpha) {
      const { rgba, meta } = flattenExternals(externals);
      return wasm.renderPngFlat(cmds, qualityName(quality), rgba, meta, encode, alpha);
    },
    encodePng(rgba, width, height, alpha, encode) {
      return wasm.encodePng(rgba, width, height, alpha, encode);
    },
  };
}
