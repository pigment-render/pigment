// Turns a loaded pigment-wasm module (web or node build) into the contract functions.
import { flattenExternals } from "./externals.mjs";

// A quality name ("fast", "exact", "turbo"), or the older boolean `exact` (true is "exact").
const qualityName = (q) => (q === true ? "exact" : q === false || q === undefined ? "fast" : q);

/**
 * Before each call, an instance the glue marks `broken` (an earlier call trapped, or was stopped
 * mid-way, as when a Worker request is killed for CPU time) is renewed in place (`wasm.renew()`),
 * so the isolate's next request works. A glue without a module to renew from throws its own error.
 */
export function bindApi(wasm) {
  const live = () => {
    if (wasm.broken && wasm.renewable) wasm.renew();
    return wasm;
  };
  return {
    // The instance's generation (it changes when a broken instance is renewed, which this does
    // first, as every call does): for state kept per instance, such as prepareNebula's warm-ups.
    get generation() {
      return live().generation ?? 0;
    },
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
    // Strips (Task 11 round 23): see api.d.mts and src/strips.ts.
    renderRows(cmds, quality, externals = [], y0, y1) {
      rowsArg(y0, y1);
      const { rgba, meta } = flattenExternals(externals);
      return live().renderRowsFlat(cmds, qualityName(quality), rgba, meta, y0, y1);
    },
    renderPngStrip(cmds, quality, externals = [], encode, alpha, y0, y1) {
      rowsArg(y0, y1);
      const { rgba, meta } = flattenExternals(externals);
      return live().renderPngStripFlat(cmds, qualityName(quality), rgba, meta, encode, alpha, y0, y1);
    },
    stitchPng(strips) {
      return live().stitchPng(joinBytes(stripList(strips)));
    },
    stitchParts(strips) {
      const list = stripList(strips);
      // Only the headers go to WASM: check here that each strip holds the blocks its header counts.
      for (const s of list)
        if (new DataView(s.buffer, s.byteOffset, STRIP_HEADER).getUint32(36, true) !== s.length - STRIP_HEADER)
          throw new Error("strip: not a Pigment strip, or cut short");
      return { ...this.stitchHeads(list.map((s) => s.subarray(0, STRIP_HEADER))), bodies: list.map((s) => s.subarray(STRIP_HEADER)) };
    },
    stitchHeads(headers) {
      if (!Array.isArray(headers) || headers.length === 0) throw new Error("strips: give a non-empty array of strip headers");
      for (const h of headers)
        if (!(h instanceof Uint8Array) || h.length !== STRIP_HEADER) throw new Error(`strips: each header must be a Uint8Array of ${STRIP_HEADER} bytes`);
      const out = live().stitchParts(joinBytes(headers));
      const n = new DataView(out.buffer, out.byteOffset, out.byteLength).getUint32(0, true);
      return { head: out.subarray(4, 4 + n), tail: out.subarray(4 + n) };
    },
    // Seedwall's nebula built in Rust (track X1): see PigmentApi.nebula.
    nebula(params, preset, frame, out, quality, encode, alpha, rows) {
      // Mode 3, the strip of `rows` (round 24): checked as renderPngStrip's rows.
      if (out === 3) {
        if (!Array.isArray(rows) || rows.length !== 2) throw new Error("rows must be [y0, y1]");
        rowsArg(rows[0], rows[1]);
      }
      const [y0, y1] = out === 3 ? rows : [0, 0];
      return live().nebulaFlat(params, preset, frame, out, qualityName(quality), encode, alpha, y0, y1);
    },
    // SVG text to pixels with pigment-svg (stage 2): see PigmentApi.svg.
    svg(text, out, quality, encode, alpha, rows, strict = false) {
      if (out === 3) {
        if (!Array.isArray(rows) || rows.length !== 2) throw new Error("svg invalid: rows must be [y0, y1]");
        rowsArg(rows[0], rows[1]);
      }
      // Modes 5 and 6 take [most strips, row alignment] in `rows` (crates/pigment-wasm/src/lib.rs).
      if ((out === 5 || out === 6) && (!Array.isArray(rows) || rows.length !== 2)) throw new Error("svg invalid: strip costs take [most strips, alignment]");
      const [y0, y1] = out === 3 || out === 5 || out === 6 ? rows : [0, 0];
      const bytes = typeof text === "string" ? new TextEncoder().encode(text) : text;
      return live().svgFlat(bytes, out, qualityName(quality), encode, alpha, strict, y0, y1);
    },
    // A font for SVG text (the svg build): see PigmentApi.fontAdd.
    fontAdd(bytes) {
      return live().fontAdd(bytes);
    },
    fontsClear() {
      live().fontsClear();
    },
  };
}

// A strip's header length (crates/pigment-render/src/encode.rs, STRIP_HEADER).
const STRIP_HEADER = 40;

function rowsArg(y0, y1) {
  if (!Number.isInteger(y0) || !Number.isInteger(y1) || y0 < 0 || y1 > 0xffffffff || y0 >= y1)
    throw new Error(`rows must be integers with 0 <= y0 < y1, got ${y0}..${y1}`);
}

function stripList(strips) {
  if (!Array.isArray(strips) || strips.length === 0) throw new Error("strips: give a non-empty array of strips");
  for (const s of strips)
    if (!(s instanceof Uint8Array) || s.length < STRIP_HEADER) throw new Error("strips: each must be a Uint8Array strip from renderPngStrip");
  return strips;
}

function joinBytes(parts) {
  let n = 0;
  for (const p of parts) n += p.length;
  const out = new Uint8Array(n);
  let at = 0;
  for (const p of parts) { out.set(p, at); at += p.length; }
  return out;
}
