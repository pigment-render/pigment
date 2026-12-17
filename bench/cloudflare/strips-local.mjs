// Local measurement for the strips Worker (Task 11 round 23, track X2): what each strip of one
// render costs on this machine, and the stitch, for nebula violet 1920x1080, Turbo, "speed".
//
//   node bench/cloudflare/strips-local.mjs             V8's default tiers (Liftoff, then TurboFan)
//   node bench/cloudflare/strips-local.mjs --liftoff   WASM on Liftoff only (re-runs itself with
//                                                      node --liftoff-only, as bench/perf.mjs does)
//   --n 2,4,6,8     strip counts (default 2,4,6,8)
//   --runs N        timed runs per strip after 2 warm-ups (default 9); strips are timed round-robin
//                   (strip 1, 2, ..., n, then again), so drift hits each the same
//   --json          also print one JSON line with every number
//   --rust          (round 24) the `child=rust` child instead: renderNebulaStrip from the nebula build
//                   (the scene built in Rust and the rows rendered in one WASM call), default
//                   --n 6,8,10,12. Per strip: the whole child, and its parts (the Rust scene build
//                   alone, and renderPngStrip of the Rust-built scene); every strip is checked
//                   byte for byte against renderPngStrip over the JS-built scene, and the stitched
//                   PNG against the full render.
//   --cold K        (round 24) K fresh processes each time the first, second and third
//                   renderNebulaStrip of the costliest n=8 strip, after prepareNebula() and without
//                   it (loadNebula only): what a child's first request in an isolate pays.
//   --prep JSON     with --cold: prepareNebula's options (default: none, its own default strip)
//
// For each n (rows from `splitRows`, multiples of 32): per strip, the median time of
// `renderPngStrip` from a prebuilt command buffer, and of the JS scene build (the same for every
// strip: each child builds the whole scene). Then the stitch: `stitchPng` (strips copied through
// WASM) and `stitchParts` (headers only) plus joining the parts in JS. It also checks, every
// time, that each strip's rows are the full render's bytes (`renderRows`) and that the stitched
// PNG inflates (Node zlib) to the full render's pixels. Predicted Cloudflare CPU per child =
// (build + strip) x 1.8 on Liftoff (round 22's calibration: Cloudflare about 1.8x slower than the M4).
// Needs scripts/build-wasm.sh and --profile, and `npm run build` in packages/render.
// Env: SEEDWALL_DIR, as for bench/run.mjs.
import { spawnSync } from "node:child_process";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { inflateSync } from "node:zlib";
import { register } from "tsx/esm/api";
import { median } from "../measure.mjs";

const argv = process.argv.slice(2);
const LIFTOFF_FLAG = "--liftoff-only";
const liftoff = process.execArgv.includes(LIFTOFF_FLAG);
if (argv.includes("--liftoff") && !liftoff) {
  const child = spawnSync(process.execPath, [...process.execArgv, LIFTOFF_FLAG, fileURLToPath(import.meta.url), ...argv.filter((a) => a !== "--liftoff")], { stdio: "inherit" });
  process.exit(child.status ?? 1);
}
const opt = (name, def) => { const i = argv.indexOf(name); return i >= 0 ? argv[i + 1] : def; };
const RUST = argv.includes("--rust");
const COLD = argv.includes("--cold") ? Number(opt("--cold", "5")) : 0;
const NS = opt("--n", RUST ? "6,8,10,12" : "2,4,6,8").split(",").map(Number);
const RUNS = Number(opt("--runs", "9"));
const WARM = 2;
const W = 1920, H = 1080, CF = 1.8;
const require = createRequire(import.meta.url);

register();
const STRIP_OPTS = { preset: "violet", width: W, height: H, quality: "turbo", encode: "speed" };

// One fresh process of --cold: time the first strips after prepareNebula (or after loadNebula only).
const coldChild = opt("--cold-child", undefined);
if (coldChild) {
  const now = () => performance.now();
  const t0 = now();
  let api;
  if (coldChild === "prepare") {
    const { prepareNebula } = await import("../../packages/render/dist/prepare.js");
    const prep = opt("--prep", undefined);
    prepareNebula(prep ? JSON.parse(prep) : undefined);
  }
  const { loadNebula, renderNebulaStripWith } = await import("../../packages/render/dist/nebula.js");
  api = await loadNebula();
  const setup = now() - t0;
  const rows = JSON.parse(opt("--rows", "[0,128]"));
  const t = [];
  for (let i = 0; i < 3; i++) { const a = now(); await renderNebulaStripWith(api, { ...STRIP_OPTS, rows }); t.push(now() - a); }
  console.log(JSON.stringify({ setup, strips: t }));
  process.exit(0);
}
const { PigmentCanvas, loadPigment } = await import("../../packages/render/dist/internal.js");
const { splitRows } = await import("../../packages/render/dist/strips.js");
const { bindApi } = await import("../../packages/render/wasm/api.mjs");
const { loadNebulaScenes } = await import("../scenes/nebula.ts");
const scene = (await loadNebulaScenes())?.scenes.find((s) => s.id === "nebula-violet");
if (!scene) { console.error("nebula violet could not be loaded (see bench/scenes/nebula.ts)"); process.exit(1); }
const api = await loadPigment();
const profWasm = require("../../packages/render/wasm/profile/pigment_wasm.js");
const prof = bindApi(profWasm);
const STAGES = profWasm.profileStages().split(",");

const build = () => { const c = new PigmentCanvas(W, H); scene.draw(c); return c.finish().cmds; };
const cmds = build();
const now = () => performance.now();
const f2 = (v) => v.toFixed(2);

// The reference: the full render, its pixels and PNG.
const fullRgba = api.render(cmds, "turbo", []);
const fullMs = (() => {
  const t = [];
  for (let i = 0; i < WARM + RUNS; i++) { const a = now(); api.renderPng(cmds, "turbo", [], "speed", false); if (i >= WARM) t.push(now() - a); }
  return median(t);
})();
const buildMs = (() => {
  const t = [];
  for (let i = 0; i < WARM + RUNS; i++) { const a = now(); build(); if (i >= WARM) t.push(now() - a); }
  return median(t);
})();

/** The PNG's IDAT inflated with Node's zlib, RGB, equals the RGB of the full render. */
function pngIsFull(png) {
  const dv = new DataView(png.buffer, png.byteOffset, png.byteLength);
  const idat = [];
  for (let at = 8; at < png.length;) {
    const len = dv.getUint32(at), type = String.fromCharCode(...png.subarray(at + 4, at + 8));
    if (type === "IDAT") idat.push(png.subarray(at + 8, at + 8 + len));
    at += 12 + len;
  }
  const raw = inflateSync(Buffer.concat(idat));
  const stride = 1 + W * 3;
  if (raw.length !== stride * H) return false;
  for (let y = 0; y < H; y++) {
    if (raw[y * stride] !== 0) return false;
    for (let x = 0; x < W; x++) for (let c = 0; c < 3; c++) if (raw[y * stride + 1 + x * 3 + c] !== fullRgba[(y * W + x) * 4 + c]) return false;
  }
  return true;
}

if (COLD) {
  // Fresh processes, alternating with and without prepareNebula.
  const rows = splitRows(H, 8);
  const want = { prepare: [], none: [] };
  for (let i = 0; i < COLD; i++) {
    for (const mode of ["prepare", "none"]) {
      // The costliest n=8 strip is in the middle (the sparkles); the second strip of 8 is used.
      const prep = opt("--prep", undefined);
      const r = spawnSync(process.execPath, [...process.execArgv, fileURLToPath(import.meta.url), "--cold-child", mode, "--rows", JSON.stringify(rows[3]), ...(prep ? ["--prep", prep] : [])], { encoding: "utf8" });
      if (r.status !== 0) { console.error(r.stderr); process.exit(1); }
      want[mode].push(JSON.parse(r.stdout.trim().split("\n").pop()));
    }
  }
  const f2c = (v) => v.toFixed(2);
  console.log(`first renderNebulaStrip in a fresh process (violet ${W}x${H}, rows ${rows[3].join("-")}), ${COLD} processes each; tier: ${liftoff ? "Liftoff only" : "V8 default"}`);
  for (const [mode, runs] of Object.entries(want)) {
    const k = (i) => f2c(median(runs.map((x) => x.strips[i])));
    console.log(`  ${mode === "prepare" ? "after prepareNebula()" : "loadNebula() only    "}: setup ${f2c(median(runs.map((x) => x.setup)))} ms; strip 1 ${k(0)}, strip 2 ${k(1)}, strip 3 ${k(2)} ms (medians)`);
  }
  if (argv.includes("--json")) console.log(JSON.stringify({ liftoff, cold: want }));
  process.exit(0);
}

if (RUST) {
  const { loadNebula, renderNebulaStripWith, nebulaScene } = await import("../../packages/render/dist/nebula.js");
  const neb = await loadNebula();
  const rustCmds = nebulaScene(neb, STRIP_OPTS).cmds;
  const sameScene = Buffer.from(rustCmds).equals(Buffer.from(cmds));
  const rustBuildMs = (() => {
    const t = [];
    for (let i = 0; i < WARM + RUNS; i++) { const a = now(); nebulaScene(neb, STRIP_OPTS); if (i >= WARM) t.push(now() - a); }
    return median(t);
  })();
  const out = [];
  console.log(`child=rust: renderNebulaStrip (nebula build) of nebula violet ${W}x${H}, Turbo, "speed"; WASM tier: ${liftoff ? "Liftoff only" : "V8 default (Liftoff, then TurboFan)"}`);
  console.log(`full renderPng ${f2(fullMs)} ms; Rust scene build (nebulaScene, copied out) ${f2(rustBuildMs)} ms, JS scene build ${f2(buildMs)} ms; Rust scene = Seedwall's JS scene: ${sameScene ? "yes" : "NO"} (median of ${RUNS})\n`);
  for (const n of NS) {
    const rows = splitRows(H, n);
    const child = rows.map(() => []), render = rows.map(() => []);
    let strips = [];
    for (let r = 0; r < WARM + RUNS; r++) {
      strips = [];
      for (const [i, [y0, y1]] of rows.entries()) {
        let a = now();
        const s = await renderNebulaStripWith(neb, { ...STRIP_OPTS, rows: [y0, y1] });
        if (r >= WARM) child[i].push(now() - a);
        a = now();
        neb.renderPngStrip(rustCmds, "turbo", [], "speed", false, y0, y1);
        if (r >= WARM) render[i].push(now() - a);
        strips.push(s);
      }
    }
    // Exact: each strip equals renderPngStrip over the JS-built scene; the stitched PNG is the full render.
    const exact = rows.every(([y0, y1], i) => Buffer.from(strips[i]).equals(Buffer.from(api.renderPngStrip(cmds, "turbo", [], "speed", false, y0, y1))));
    const pngOk = pngIsFull(api.stitchPng(strips));
    const med = child.map(median), rmed = render.map(median);
    const max = Math.max(...med), worst = med.indexOf(max);
    out.push({ n, rows, child_ms: med, render_ms: rmed, max_ms: max, worst_rows: rows[worst], exact, png_ok: pngOk });
    console.log(`n=${n}: rows ${rows.map(([a, b]) => `${a}-${b}`).join(" ")}`);
    console.log(`  child (renderNebulaStrip): ${med.map(f2).join(" ")}  max ${f2(max)} (rows ${rows[worst].join("-")})  sum ${f2(med.reduce((a, b) => a + b, 0))}`);
    console.log(`  of which renderPngStrip:   ${rmed.map(f2).join(" ")}  max ${f2(Math.max(...rmed))}`);
    console.log(`  predicted Cloudflare child: x${CF} ${f2(max * CF)} ms, x2.6 ${f2(max * 2.6)} ms`);
    console.log(`  strips = renderPngStrip over the JS-built scene: ${exact ? "yes" : "NO"}; stitched PNG inflates to the full render: ${pngOk ? "yes" : "NO"}`);
  }
  if (argv.includes("--json")) console.log(JSON.stringify({ liftoff, rust: true, full_ms: fullMs, rust_build_ms: rustBuildMs, js_build_ms: buildMs, same_scene: sameScene, results: out }));
  process.exit(out.every((r) => r.exact && r.png_ok) && sameScene ? 0 : 1);
}

const results = [];
console.log(`strips of nebula violet ${W}x${H}, Turbo, "speed"; WASM tier: ${liftoff ? "Liftoff only" : "V8 default (Liftoff, then TurboFan)"}`);
console.log(`full renderPng ${f2(fullMs)} ms, JS scene build ${f2(buildMs)} ms (median of ${RUNS})\n`);
for (const n of NS) {
  const rows = splitRows(H, n);
  // Exactness: each strip's rows are the full render's.
  const exact = rows.every(([y0, y1]) => {
    const got = api.renderRows(cmds, "turbo", [], y0, y1);
    const want = fullRgba.subarray(y0 * W * 4, y1 * W * 4);
    return got.length === want.length && got.every((v, i) => v === want[i]);
  });
  // Strip timings, round-robin.
  const times = rows.map(() => []);
  let strips = [];
  for (let r = 0; r < WARM + RUNS; r++) {
    strips = rows.map(([y0, y1], i) => {
      const a = now();
      const s = api.renderPngStrip(cmds, "turbo", [], "speed", false, y0, y1);
      if (r >= WARM) times[i].push(now() - a);
      return s;
    });
  }
  const med = times.map(median);
  // Stitch: through WASM (copies), and by parts (headers only) joined in JS.
  const st = [], sp = [];
  let png, parts;
  for (let r = 0; r < WARM + RUNS; r++) {
    let a = now(); png = api.stitchPng(strips); if (r >= WARM) st.push(now() - a);
    a = now();
    parts = api.stitchParts(strips);
    const joined = new Uint8Array(parts.head.length + parts.bodies.reduce((s, b) => s + b.length, 0) + parts.tail.length);
    let at = 0;
    for (const p of [parts.head, ...parts.bodies, parts.tail]) { joined.set(p, at); at += p.length; }
    if (r >= WARM) sp.push(now() - a);
    parts.joined = joined;
  }
  const pngOk = pngIsFull(png) && png.length === parts.joined.length && png.every((v, i) => v === parts.joined[i]);
  // Per-stage profile of the costliest strip.
  const worst = med.indexOf(Math.max(...med));
  const [wy0, wy1] = rows[worst];
  const stageRuns = [];
  for (let r = 0; r < WARM + RUNS; r++) {
    profWasm.profileTake();
    prof.renderPngStrip(cmds, "turbo", [], "speed", false, wy0, wy1);
    const s = profWasm.profileTake();
    if (r >= WARM) stageRuns.push([...s]);
  }
  const stages = Object.fromEntries(STAGES.map((name, k) => [name, median(stageRuns.map((s) => s[k]))]));
  const max = Math.max(...med);
  results.push({ n, rows, strip_ms: med, max_ms: max, build_ms: buildMs, stitch_wasm_ms: median(st), stitch_parts_ms: median(sp), exact, png_ok: pngOk, png_bytes: png.length, worst_stages: stages });
  console.log(`n=${n}: rows ${rows.map(([a, b]) => `${a}-${b}`).join(" ")}`);
  console.log(`  strip (render + encode, prebuilt): ${med.map(f2).join(" ")}  max ${f2(max)}  sum ${f2(med.reduce((a, b) => a + b, 0))}`);
  console.log(`  child = build + strip: max ${f2(buildMs + max)}  -> predicted Cloudflare (x${CF}): ${f2((buildMs + max) * CF)} ms (render only ${f2(max * CF)})`);
  console.log(`  stitch: stitchPng ${f2(median(st))} ms, stitchParts + JS join ${f2(median(sp))} ms; PNG ${png.length} bytes`);
  console.log(`  exact rows: ${exact ? "yes" : "NO"}; stitched PNG inflates to the full render: ${pngOk ? "yes" : "NO"}`);
  console.log(`  costliest strip (${wy0}-${wy1}) by stage: ${Object.entries(stages).filter(([, v]) => v >= 0.01).map(([k, v]) => `${k} ${f2(v)}`).join(", ")}`);
}
if (argv.includes("--json")) console.log(JSON.stringify({ liftoff, full_ms: fullMs, build_ms: buildMs, results }));
if (results.some((r) => !r.exact || !r.png_ok)) process.exit(1);
