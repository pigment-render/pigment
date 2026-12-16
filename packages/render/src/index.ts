// @pigment/render: draw once through the Canvas contract, get SVG (renderToSvg) or PNG (renderToPng).
export * from "./canvas.js";
export { renderToPng, renderToSvg, type RenderPngOptions } from "./render.js";
export { prepare, type PrepareOptions } from "./prepare.js";
