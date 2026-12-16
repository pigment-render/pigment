// @pigment/render: draw once through the Canvas contract, get SVG (renderToSvg) or PNG (renderToPng).
export * from "./canvas.js";
export { renderToPng, renderToSvg, type RenderPngOptions } from "./render.js";
// Seedwall's nebula built in WASM, no Canvas calls (track X1).
export { renderNebula, type NebulaOptions, type NebulaParamValue } from "./nebula.js";
