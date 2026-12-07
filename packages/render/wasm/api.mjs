// Turns a loaded pigment-wasm module (web or node build) into the contract functions.
import { flattenExternals } from "./externals.mjs";

export function bindApi(wasm) {
  return {
    render(cmds, exact, externals = []) {
      const { rgba, meta } = flattenExternals(externals);
      return wasm.renderFlat(cmds, exact, rgba, meta);
    },
    renderPng(cmds, exact, externals = [], encode, alpha) {
      const { rgba, meta } = flattenExternals(externals);
      return wasm.renderPngFlat(cmds, exact, rgba, meta, encode, alpha);
    },
    encodePng(rgba, width, height, alpha, encode) {
      return wasm.encodePng(rgba, width, height, alpha, encode);
    },
  };
}
