// nebulaMathProbe: does this JS engine's Math give the results the nebula's Rust port of V8's maths
// (crates/pigment-render/src/nebula/jsmath.rs) is pinned to? `renderNebula` writes the bytes
// Seedwall's JS draw writes where it does. Plain JS, no WASM: run it where Seedwall's draw runs
// (a Cloudflare Worker, a server) and compare.
//
// The inputs and the hash are the ones of the Rust test `maths_match_v8`
// (crates/pigment-render/src/nebula/tests.rs): every blob rotation angle (0 to 180 degrees in
// steps of 0.01, in radians), then 100 000 angles in [-1, 4) and 100 000 `rng() ** 14` from
// mulberry32 seed 2023, the 256 channel values of `luminance`'s `** 2.4`, and 50 000 hypot pairs;
// each function's results hashed with FNV-1a over their little-endian bytes.
//
// - "fdlibm": the hashes of fdlibm with every product rounded, as V8 builds it for x86-64 (Node,
//   Linux servers; what the WASM build uses).
// - "fdlibm-fma": fdlibm with fused multiply-adds, as V8 builds it for arm64 (Apple silicon).
// - Anything else: sin and cos (or pow, or hypot) differ from the port's somewhere: for instance a
//   V8 built with `v8_use_libm_trig_functions` (glibc's sin and cos; see jsmath.rs). `differs`
//   names which functions.

/** What nebulaMathProbe reports. */
export interface NebulaMathProbe {
  /** This engine's hashes, as 8 hex digits: sin, cos, pow, hypot. */
  hashes: { sin: string; cos: string; pow: string; hypot: string };
  /** The hashes the Rust port is pinned to. "fdlibm" is the WASM build's. */
  expected: { fdlibm: NebulaMathProbe["hashes"]; "fdlibm-fma": NebulaMathProbe["hashes"] };
  /** Which expected set this engine matches, or "none". */
  matches: "fdlibm" | "fdlibm-fma" | "none";
  /** The functions that differ from the WASM build's ("fdlibm") results. */
  differs: ("sin" | "cos" | "pow" | "hypot")[];
}

const EXPECTED: NebulaMathProbe["expected"] = {
  fdlibm: { sin: "04c43434", cos: "f93198df", pow: "fb663b3a", hypot: "8309f75f" },
  "fdlibm-fma": { sin: "2f2264cf", cos: "0c62b4d2", pow: "f603036a", hypot: "8309f75f" },
};

function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** FNV-1a over each value's little-endian bytes, as 8 hex digits. */
function fnv(values: number[]): string {
  const b = new DataView(new ArrayBuffer(8));
  let h = 0x811c9dc5;
  for (const v of values) {
    b.setFloat64(0, v, true);
    for (let i = 0; i < 8; i++) h = Math.imul(h ^ b.getUint8(i), 0x01000193) >>> 0;
  }
  return h.toString(16).padStart(8, "0");
}

/** Hashes this engine's Math.sin, cos, pow (`**`) and hypot and compares them with the port's (about 20 ms). */
export function nebulaMathProbe(): NebulaMathProbe {
  const rng = mulberry32(2023);
  const angles: number[] = [];
  for (let k = 0; k <= 18000; k++) angles.push(((k / 100) * Math.PI) / 180);
  for (let i = 0; i < 100_000; i++) angles.push(-1 + rng() * 5);
  const pows: number[] = [];
  for (let i = 0; i < 100_000; i++) pows.push(rng() ** 14);
  for (let c = 0; c < 256; c++) pows.push(((c / 255 + 0.055) / 1.055) ** 2.4);
  const hyp: number[] = [];
  for (let i = 0; i < 50_000; i++) hyp.push(Math.hypot((rng() - 0.5) * 4000, (rng() - 0.5) * 3000));
  const hashes = { sin: fnv(angles.map(Math.sin)), cos: fnv(angles.map(Math.cos)), pow: fnv(pows), hypot: fnv(hyp) };
  const same = (e: NebulaMathProbe["hashes"]) => (Object.keys(e) as (keyof typeof e)[]).every((k) => e[k] === hashes[k]);
  const matches = same(EXPECTED.fdlibm) ? "fdlibm" : same(EXPECTED["fdlibm-fma"]) ? "fdlibm-fma" : "none";
  const differs = (Object.keys(hashes) as (keyof typeof hashes)[]).filter((k) => hashes[k] !== EXPECTED.fdlibm[k]);
  return { hashes, expected: EXPECTED, matches, differs };
}
