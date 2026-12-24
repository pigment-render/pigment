// Pigment's own JS glue for pigment-wasm's raw exports (crates/pigment-wasm/src/raw.rs; no
// wasm-bindgen). scripts/build-wasm.sh joins this file with node.js (CommonJS) or web.js (ES
// module) into packages/render/wasm/{node,web,profile}/pigment_wasm.js.
//
// bind(exports) gives the functions packages/render/wasm/api.mjs calls: renderFlat, renderPngFlat,
// encodePng, the strip functions renderRowsFlat, renderPngStripFlat, stitchPng and stitchParts,
// nebulaFlat (pg_nebula: the nebula build only) and svgFlat (pg_svg: the svg build only; plus
// profileTake and profileStages in the profile build). Each call copies its
// inputs into linear memory (pg_alloc), calls the export, copies the output out, and frees it all.
// A nonzero status means the output is an error message: it is thrown as an Error. A call that
// does not return (a trap, or the runtime stopping it) marks the instance `broken`; `renew()`
// replaces it in place with a new instance of the same module.

const QUALITY = { fast: 0, exact: 1, turbo: 2 };
const ENCODE = { small: 0, speed: 1 };
const imports = { env: { performance_now: () => performance.now() } };
const utf8 = new TextDecoder();

// `module`, the compiled .wasm `x` came from, lets `renew` replace a broken instance in place.
function bind(x, module) {
  // Set for the length of each call into the instance and cleared only when the call returns. Still
  // set on entry means an earlier call never returned: it trapped, or the runtime stopped it mid-way
  // (a Worker killed for CPU time keeps its isolate and this flag). The instance's memory may then
  // be in any state (an allocation half made, the output slot held), so it is not used again:
  // `broken` tells api.mjs to call `renew`.
  let busy = false;
  // How many times the instance has been replaced (`renew`): state kept per instance outside it
  // (prepareNebula's warm-ups) keys on this.
  let generation = 0;
  const mem = () => new Uint8Array(x.memory.buffer);
  const out = () => {
    const p = x.pg_out_ptr() >>> 0;
    const o = mem().slice(p, p + (x.pg_out_len() >>> 0));
    x.pg_out_free();
    return o;
  };
  // An input as bytes: a Uint8Array as is, a Uint32Array as its little-endian bytes, another typed
  // array or a plain array converted value by value (as copying it into memory always did).
  // Anything else is refused here, before the instance is touched, so it stays usable.
  const bytesOf = (a, i) => {
    if (a instanceof Uint8Array) return a;
    if (a instanceof Uint32Array) return new Uint8Array(a.buffer, a.byteOffset, a.byteLength);
    if ((ArrayBuffer.isView(a) && !(a instanceof DataView)) || Array.isArray(a)) return Uint8Array.from(a);
    throw new TypeError(`input ${i} must be a Uint8Array or an array of bytes, got ${a === null ? "null" : Array.isArray(a) ? "an array" : typeof a}`);
  };
  // Copies each input into memory, calls f(ptr, len, ...per input, ...rest), frees the inputs,
  // and returns [status, output]. Status 1: the output is an error message, thrown here.
  const invoke = (f, inputs, ...rest) => {
    if (busy) throw new Error("Pigment: this WASM instance stopped mid-call earlier and cannot be used again");
    const bytes = inputs.map(bytesOf);
    busy = true;
    const held = [];
    // Anything thrown from here to the frees leaves `busy` set: the instance is not touched again.
    for (const a of bytes) {
      const p = x.pg_alloc(a.length) >>> 0;
      held.push(p, a.length);
      mem().set(a, p);
    }
    const status = f(...held, ...rest);
    const o = out();
    for (let i = 0; i < held.length; i += 2) x.pg_free(held[i], held[i + 1]);
    busy = false;
    if (status === 1) throw new Error(utf8.decode(o));
    return [status, o];
  };
  // As `invoke` for the exports whose only statuses are 0 (ok) and 1 (error): the output.
  const call = (f, inputs, ...rest) => {
    const [status, o] = invoke(f, inputs, ...rest);
    if (status !== 0) throw new Error(`Pigment: unexpected status ${status}`);
    return o;
  };
  const code = (table, v, what) => {
    const c = Object.hasOwn(table, v) ? table[v] : undefined;
    if (c === undefined) throw new Error(`${what}, got "${v}"`);
    return c;
  };
  const quality = (q) => code(QUALITY, q, 'quality must be "fast", "exact" or "turbo"');
  const encoding = (e) => code(ENCODE, e, 'encode must be "small" or "speed"');
  const meta32 = (m) => (m instanceof Uint32Array ? m : Uint32Array.from(m));
  const api = {
    renderFlat(cmds, q, extRgba, extMeta) {
      const qc = quality(q);
      const [c, a, b] = [cmds, extRgba, meta32(extMeta)];
      return call((cp, cl, ap, al, bp, bl) => x.pg_render(cp, cl, qc, ap, al, bp, bl), [c, a, b]);
    },
    renderPngFlat(cmds, q, extRgba, extMeta, encode, alpha) {
      const ec = encoding(encode);
      const qc = quality(q);
      // Scalars are coerced here, before `call` marks the instance busy: a value whose coercion
      // throws (a BigInt, a Symbol, a throwing valueOf) is a plain error, not a broken instance.
      const af = +alpha;
      const fn = (cp, cl, ap, al, bp, bl) => x.pg_render_png(cp, cl, qc, ap, al, bp, bl, ec, af);
      return call(fn, [cmds, extRgba, meta32(extMeta)]);
    },
    encodePng(rgba, width, height, alpha, encode) {
      const ec = encoding(encode);
      // As in renderPngFlat: coerced before the call.
      const w = +width, h = +height, af = +alpha;
      return call((p, l) => x.pg_encode_png(p, l, w, h, af, ec), [rgba]);
    },
    // Strips (Task 11 round 23): rows y0..y1 of a picture, a strip of its PNG, and the stitch.
    renderRowsFlat(cmds, q, extRgba, extMeta, y0, y1) {
      const qc = quality(q);
      const [a, b] = [+y0 >>> 0, +y1 >>> 0];
      const fn = (cp, cl, ap, al, bp, bl) => x.pg_render_rows(cp, cl, qc, ap, al, bp, bl, a, b);
      return call(fn, [cmds, extRgba, meta32(extMeta)]);
    },
    renderPngStripFlat(cmds, q, extRgba, extMeta, encode, alpha, y0, y1) {
      const ec = encoding(encode);
      const qc = quality(q);
      const [af, a, b] = [+alpha, +y0 >>> 0, +y1 >>> 0];
      const fn = (cp, cl, ap, al, bp, bl) => x.pg_render_png_strip(cp, cl, qc, ap, al, bp, bl, ec, af, a, b);
      return call(fn, [cmds, extRgba, meta32(extMeta)]);
    },
    stitchPng(all) {
      return call((p, l) => x.pg_stitch_png(p, l), [all]);
    },
    stitchParts(headers) {
      return call((p, l) => x.pg_stitch_parts(p, l), [headers]);
    },
  };
  // ---------- Seedwall's nebula, built in Rust (track X1) ----------
  // nebulaFlat(params, preset, frame, out, quality, encode, alpha, y0, y1): `params` and `preset`
  // are UTF-8 bytes (crates/pigment-render/src/nebula/mod.rs has the params' form), `frame` is
  // [width, height, crop x, crop y, crop width, crop height], `out` 0 scene, 1 PNG, 2 RGBA, 3 the
  // PNG strip of rows y0..y1 (round 24; the other modes ignore the rows).
  // Returns { scene, bytes }: the image, or with `scene` true the scene in the flat form of
  // crates/pigment-wasm/src/lib.rs `nebula_scene_bytes` (asked for, or because it has text).
  // The same protocol as `call`, with pg_nebula's third status (2: the scene).
  api.nebulaFlat = (params, preset, frame, outKind, q, encode, alpha, y0 = 0, y1 = 0) => {
    if (!x.pg_nebula) throw new Error("Pigment: this build has no nebula: load it with @pigment/render/nebula");
    const qc = quality(q);
    const ec = encoding(encode);
    // Coerced before the call, as in renderPngFlat.
    const f = Array.from(frame, (v) => +v);
    if (f.length !== 6) throw new Error("nebula: frame needs 6 numbers");
    // Rows are whole numbers 0 to 2^32 - 1, refused here otherwise (not coerced).
    const row = (v) => Number.isInteger(v) && v >= 0 && v <= 0xffffffff;
    if (!row(y0) || !row(y1)) throw new Error(`nebula: rows must be whole numbers from 0 to 2^32 - 1, got ${String(y0)}..${String(y1)}`);
    const ok = +outKind, af = +alpha, r0 = y0, r1 = y1;
    const fn = (pp, pl, sp, sl) => x.pg_nebula(pp, pl, sp, sl, f[0], f[1], f[2], f[3], f[4], f[5], ok, qc, ec, af, r0, r1);
    const [status, bytes] = invoke(fn, [params, preset]);
    return { scene: status === 2, bytes };
  };
  // ---------- Fonts for SVG text (the svg build) ----------
  // fontAdd(bytes): adds a font (a .ttf) that svgFlat lays text out with, kept for the instance's
  // life (and added again to a renewed instance). Returns { family, style, weight }. fontsClear()
  // removes them all.
  const fonts = [];
  api.fontAdd = (bytes) => {
    if (!x.pg_font) throw new Error("Pigment: this build has no SVG reader: load it with @pigment/render/svg");
    const b = bytesOf(bytes, 0).slice();
    const [family, style, weight] = utf8.decode(call((p, l) => x.pg_font(p, l), [b])).split("\t");
    fonts.push(b);
    return { family, style, weight: Number(weight) };
  };
  api.fontsClear = () => {
    if (!x.pg_fonts_clear) return;
    x.pg_fonts_clear();
    fonts.length = 0;
  };
  // ---------- SVG text to pixels (stage 2; the svg build) ----------
  // svgFlat(svg, out, quality, encode, alpha, strict, y0, y1): `svg` is the document's UTF-8
  // bytes, `out` 0 the command buffer, 1 PNG, 2 RGBA, 3 the PNG strip of rows y0..y1, 4 the cost
  // features (Float64Array), 5 the cost features of every strip of the splits into 1 to y0 strips
  // of y1-row multiples (Float64Array, one strip after another), 6 the command buffer (`bytes`) and
  // those strip costs (`costs`) from one read; the other modes ignore the rows. `strict` refuses unsupported
  // features. Returns { width, height, warnings, unsupported, bytes } (crates/pigment-wasm/src/
  // lib.rs `svg_flat`). Errors are thrown with the message's code ("svg invalid: ...").
  api.svgFlat = (svg, outKind, q, encode, alpha, strict = false, y0 = 0, y1 = 0) => {
    if (!x.pg_svg) throw new Error("Pigment: this build has no SVG reader: load it with @pigment/render/svg");
    const qc = quality(q);
    const ec = encoding(encode);
    const row = (v) => Number.isInteger(v) && v >= 0 && v <= 0xffffffff;
    if (!row(y0) || !row(y1)) throw new Error(`svg invalid: rows must be whole numbers from 0 to 2^32 - 1, got ${String(y0)}..${String(y1)}`);
    const ok = +outKind, af = +alpha, sf = +!!strict, r0 = y0, r1 = y1;
    const o = call((p, l) => x.pg_svg(p, l, ok, qc, ec, af, sf, r0, r1), [svg]);
    const dv = new DataView(o.buffer, o.byteOffset, o.byteLength);
    const lines = (at, n) => {
      const t = utf8.decode(o.subarray(at, at + n));
      return t ? t.split("\n") : [];
    };
    // Mode 6: the commands, then the strip costs.
    const both = (p) => {
      const c = new DataView(p.buffer, p.byteOffset, p.byteLength).getUint32(0, true);
      return { bytes: p.subarray(4, 4 + c), costs: new Float64Array(p.slice(4 + c).buffer) };
    };
    const n = dv.getUint32(8, true);
    const m = dv.getUint32(12 + n, true);
    const payload = o.subarray(16 + n + m);
    return {
      width: dv.getUint32(0, true),
      height: dv.getUint32(4, true),
      warnings: lines(12, n),
      unsupported: lines(16 + n, m),
      ...(ok === 6 ? both(payload) : { bytes: ok === 4 || ok === 5 ? new Float64Array(payload.slice().buffer) : payload }),
    };
  };
  Object.defineProperty(api, "generation", { get: () => generation });
  // True once a call has not returned (see `busy`).
  Object.defineProperty(api, "broken", { get: () => busy });
  // Whether `renew` can work: the glue was given the compiled module.
  Object.defineProperty(api, "renewable", { get: () => module !== undefined });
  // Replaces the instance in place with a new one of the same module: this object (cached by the
  // loaders and by callers) keeps working, and nothing refers to the old instance or its memory
  // any more, so the GC takes it. Synchronous, so a call that finds the instance broken can renew
  // on the spot (a compiled Module instantiates synchronously in Workers, Node and browsers).
  // If instantiating throws, the old one stays marked broken and the next call tries again.
  api.renew = () => {
    if (module === undefined) throw new Error("Pigment: this WASM instance stopped mid-call earlier and cannot be used again");
    x = new WebAssembly.Instance(module, imports).exports;
    busy = false;
    generation++;
    // The new instance has none of the fonts: add them again, in the same order.
    for (const f of fonts) call((p, l) => x.pg_font(p, l), [f]);
  };
  if (x.pg_profile_take) {
    api.profileTake = () => (x.pg_profile_take(), new Float64Array(out().buffer));
    api.profileStages = () => (x.pg_profile_stages(), utf8.decode(out()));
  }
  return api;
}
