// @pigment/render: draw once through the Canvas contract, get SVG (renderToSvg) or PNG (renderToPng).
export * from "./canvas.js";
export { renderToPng, renderToSvg, type RenderPngOptions } from "./render.js";
// One picture in strips (separate calls, say separate Worker invocations), stitched into one PNG.
export { renderStripPng, stitchStrips, stitchStripParts, stitchStripHeads, splitRows, readStripHeader, STRIP_HEADER, type RenderStripOptions, type StripHeader } from "./strips.js";
