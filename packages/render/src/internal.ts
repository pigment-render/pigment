// @pigment/render/internal: the adapters and the loader, for benchmarks. Not a stable interface.
export { PigmentCanvas, type ExternalRequest } from "./pigment-canvas.js";
export { SvgCanvas } from "./svg-canvas.js";
export { loadPigment, type LoadOptions, type PigmentApi, type ExternalImage } from "./load.js";
// prepare's own public entry is "@pigment/render/prepare"; re-exported here for the benchmarks
// (bench/cloudflare's Worker feature-detects `internal.prepare`).
export { prepare, warmScene, type PrepareOptions } from "./prepare.js";
