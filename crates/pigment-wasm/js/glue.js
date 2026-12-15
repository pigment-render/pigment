// Pigment's own JS glue for pigment-wasm's raw exports (crates/pigment-wasm/src/raw.rs; no
// wasm-bindgen). scripts/build-wasm.sh joins this file with node.js (CommonJS) or web.js (ES
// module) into packages/render/wasm/{node,web,profile}/pigment_wasm.js.
//
// bind(exports) gives the functions packages/render/wasm/api.mjs calls: renderFlat, renderPngFlat
// and encodePng (plus profileTake and profileStages in the profile build). Each call copies its
// inputs into linear memory (pg_alloc), calls the export, copies the output out, and frees it all.
// A nonzero status means the output is an error message: it is thrown as an Error. A call that
// does not return (a trap, or the runtime stopping it) marks the instance `broken`; `fresh(module)`
// binds a new one.

const QUALITY = { fast: 0, exact: 1, turbo: 2 };
const ENCODE = { small: 0, speed: 1 };
const imports = { env: { performance_now: () => performance.now() } };
const utf8 = new TextDecoder();

function bind(x) {
  // Set for the length of each call into the instance and cleared only when the call returns. Still
  // set on entry means an earlier call never returned: it trapped, or the runtime stopped it mid-way
  // (a Worker killed for CPU time keeps its isolate and this flag). The instance's memory may then
  // be in any state (an allocation half made, the output slot held), so it is not used again:
  // `broken` tells api.mjs to swap in a fresh instance (`fresh`).
  let busy = false;
  const mem = () => new Uint8Array(x.memory.buffer);
  const out = () => {
    const p = x.pg_out_ptr() >>> 0;
    const o = mem().slice(p, p + (x.pg_out_len() >>> 0));
    x.pg_out_free();
    return o;
  };
  // Copies each input (bytes, or a Uint32Array as its little-endian bytes) into memory, calls
  // f(ptr, len, ...per input, ...rest), frees the inputs, and returns the output or throws it.
  const call = (f, inputs, ...rest) => {
    if (busy) throw new Error("Pigment: this WASM instance stopped mid-call earlier and cannot be used again");
    busy = true;
    const held = [];
    // Anything thrown from here to the frees leaves `busy` set: the instance is not touched again.
    for (let a of inputs) {
      if (a instanceof Uint32Array) a = new Uint8Array(a.buffer, a.byteOffset, a.byteLength);
      const p = x.pg_alloc(a.length) >>> 0;
      held.push(p, a.length);
      mem().set(a, p);
    }
    const status = f(...held, ...rest);
    const o = out();
    for (let i = 0; i < held.length; i += 2) x.pg_free(held[i], held[i + 1]);
    busy = false;
    if (status) throw new Error(utf8.decode(o));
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
      const fn = (cp, cl, ap, al, bp, bl) => x.pg_render_png(cp, cl, qc, ap, al, bp, bl, ec, +alpha);
      return call(fn, [cmds, extRgba, meta32(extMeta)]);
    },
    encodePng(rgba, width, height, alpha, encode) {
      const ec = encoding(encode);
      return call((p, l) => x.pg_encode_png(p, l, +width, +height, +alpha, ec), [rgba]);
    },
  };
  // True once a call has not returned (see `busy`): use `fresh` instead.
  Object.defineProperty(api, "broken", { get: () => busy });
  // A new instance of `module` (the compiled .wasm), bound the same way. Synchronous, so a call that
  // finds this one broken can replace it on the spot (a compiled Module instantiates synchronously
  // in Workers, Node and browsers).
  api.fresh = (module) => bind(new WebAssembly.Instance(module, imports).exports);
  if (x.pg_profile_take) {
    api.profileTake = () => (x.pg_profile_take(), new Float64Array(out().buffer));
    api.profileStages = () => (x.pg_profile_stages(), utf8.decode(out()));
  }
  return api;
}
