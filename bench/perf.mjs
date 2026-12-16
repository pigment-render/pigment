// Task 11's performance loop: nebula violet 1920x1080 through Pigment WASM Turbo (the mode Seedwall
// ships for nebula, since round 4), drawn and encoded as PNG (`encode: "speed"`), median of 9 runs
// after 2 warm-ups. Fast's total and fidelity are printed alongside (not gated).
//
//   node bench/perf.mjs                  per-stage table, total, fidelity against resvg-js
//   node bench/perf.mjs --gate           also exits 0 only when total <= 5.0 ms AND the bar holds
//   node bench/perf.mjs --row "1" "PNG"  also prints a docs/perf-log.md row for that round and change
//   node bench/perf.mjs --liftoff        the same measurement with V8's WASM baseline compiler only:
//                                        re-runs itself in a child node with `--liftoff-only`
//                                        (TurboFan never compiles WASM), the tier Cloudflare's
//                                        Workers appear to run Pigment in (round 21). Combines with
//                                        the flags above.
//   node bench/perf.mjs --scene wasm     the command buffer built in WASM (renderNebula, round 23;
//                                        the nebula build, wasm/nebula/, for everything measured)
//                                        instead of Seedwall's draw through PigmentCanvas; the total
//                                        is then one WASM call (build + render + encode). Also prints
//                                        the build alone, JS against WASM: cold (the first build in
//                                        this process) and warm (alternating, median of 15 each),
//                                        and checks the two builds give the same bytes.
//
// Total = building the command buffer in JS (PigmentCanvas, as the benchmark's draw time counts
// it) + `renderPng` (decode, draw, encode, copy out), on the production build (scripts/build-wasm.sh).
// The stage table comes from the `profile` build (scripts/build-wasm.sh --profile), whose spans
// add a little time of their own; "boundary" is that call's wall time not inside any stage
// (Pigment's own JS glue, the copy of the PNG out to JS).
// Env: SEEDWALL_DIR, as for bench/run.mjs.
import { spawnSync } from "node:child_process";
import { readdirSync, statSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { inflateSync } from "node:zlib";
import { register } from "tsx/esm/api";
import { meetsBar, BAR } from "./check.mjs";
import { fidelity, median, time } from "./measure.mjs";

const argv = process.argv.slice(2);
// `--liftoff`: re-run this script in a child node whose WASM never tiers up. `--liftoff-only` is
// the V8 flag that does it (Node 22's V8); `--liftoff --no-wasm-tier-up` does not, as dynamic
// tiering still tiers hot functions up.
const LIFTOFF_FLAG = "--liftoff-only";
const liftoff = process.execArgv.includes(LIFTOFF_FLAG);
if (argv.includes("--liftoff") && !liftoff) {
  const child = spawnSync(process.execPath, [...process.execArgv, LIFTOFF_FLAG, fileURLToPath(import.meta.url), ...argv.filter((a) => a !== "--liftoff")], { stdio: "inherit" });
  process.exit(child.status ?? 1);
}
const gate = argv.includes("--gate");
const sceneAt = argv.indexOf("--scene");
const SCENE = sceneAt >= 0 ? argv[sceneAt + 1] : "js";
if (SCENE !== "js" && SCENE !== "wasm") { console.error(`--scene must be js or wasm, got ${SCENE}`); process.exit(1); }
const rowAt = argv.indexOf("--row");
const RUNS = { warmups: 2, runs: 9 };
const W = 1920, H = 1080, GATE_MS = 5.0;
// The measured (and gated) quality; Fast is timed alongside.
const QUALITY = "turbo";
const here = (p) => fileURLToPath(new URL(p, import.meta.url));
const require = createRequire(import.meta.url);

// ---------- builds ----------
const newestSource = Math.max(...["../crates/pigment-render/src", "../crates/pigment-render/src/simd", "../crates/pigment-wasm/src"]
  .flatMap((d) => readdirSync(here(d)).filter((f) => f.endsWith(".rs")).map((f) => statSync(here(`${d}/${f}`)).mtimeMs)));
for (const [name, file, how] of [["production", "../packages/render/wasm/node/pigment_wasm_bg.wasm", "bash scripts/build-wasm.sh"], ["profile", "../packages/render/wasm/profile/pigment_wasm_bg.wasm", "bash scripts/build-wasm.sh --profile"]]) {
  let m;
  try { m = statSync(here(file)).mtimeMs; } catch { console.error(`the ${name} WASM build is missing: run ${how}`); process.exit(1); }
  if (m < newestSource) console.error(`warning: the ${name} WASM build is older than the Rust sources: run ${how}`);
}

register();
const { PigmentCanvas, SvgCanvas, loadPigment } = await import("../packages/render/dist/internal.js");
// `--scene wasm`: the nebula build (@pigment/render/nebula, wasm/nebula/), the default build's
// renderer plus the nebula generator; it renders everything below in that mode.
const { loadNebula, nebulaScene } = await import("../packages/render/dist/nebula.js");
const { bindApi } = await import("../packages/render/wasm/api.mjs");
const { Resvg } = require("@resvg/resvg-js");
const { loadNebulaScenes } = await import("./scenes/nebula.ts");
const scene = (await loadNebulaScenes())?.scenes.find((s) => s.id === "nebula-violet");
if (!scene) { console.error("nebula violet could not be loaded (see bench/scenes/nebula.ts)"); process.exit(1); }

const api = SCENE === "wasm" ? await loadNebula() : await loadPigment();
const profWasm = require("../packages/render/wasm/profile/pigment_wasm.js");
const prof = bindApi(profWasm);
const STAGES = profWasm.profileStages().split(",");

const jsBuild = () => { const c = new PigmentCanvas(W, H); scene.draw(c); return c.finish().cmds; };
// ---------- the build alone, JS against WASM (--scene wasm) ----------
// Cold first: the first build of each in this process (for WASM: its first call of the nebula
// code, compiled lazily by Liftoff), before anything below warms either up.
const NEB = { preset: "violet", width: W, height: H };
let buildCmp;
if (SCENE === "wasm") {
  const once = (fn) => { const s = performance.now(); const r = fn(); return { ms: performance.now() - s, r }; };
  const coldWasm = once(() => nebulaScene(api, NEB).cmds);
  const coldJs = once(jsBuild);
  const sameBytes = Buffer.compare(Buffer.from(coldWasm.r), Buffer.from(coldJs.r)) === 0;
  const tj = [], tw = [];
  for (let i = 0; i < 2 + 15; i++) {
    const a = once(jsBuild).ms, b = once(() => nebulaScene(api, NEB).cmds).ms;
    if (i >= 2) { tj.push(a); tw.push(b); }
  }
  buildCmp = { coldJs: coldJs.ms, coldWasm: coldWasm.ms, js: median(tj), wasm: median(tw), sameBytes, bytes: coldJs.r.length };
}
const BUILD_STAGE = SCENE === "wasm" ? "build (WASM)" : "build (JS)";
const build = SCENE === "wasm" ? () => nebulaScene(api, NEB).cmds : jsBuild;
const VIOLET = new TextEncoder().encode("violet");
/** The whole request in one WASM call: build, render, encode (renderNebula without text). */
const nebulaPng = (q) => api.nebula(new Uint8Array(0), VIOLET, [W, H, 0, 0, W, H], 1, q, "speed", false).bytes;

// ---------- per stage (profile build) ----------
profWasm.profileTake();
const samples = [];
for (let i = 0; i < RUNS.warmups + RUNS.runs; i++) {
  const t0 = performance.now();
  const cmds = build();
  const t1 = performance.now();
  profWasm.profileTake();
  prof.renderPng(cmds, QUALITY, [], "speed", false);
  const t2 = performance.now();
  const st = profWasm.profileTake();
  const inside = st.reduce((a, b) => a + b, 0);
  if (i >= RUNS.warmups) samples.push({ build: t1 - t0, stages: [...st], boundary: t2 - t1 - inside, call: t2 - t1 });
}
const stageMs = Object.fromEntries([
  [BUILD_STAGE, median(samples.map((s) => s.build))],
  ...STAGES.map((n, k) => [n, median(samples.map((s) => s.stages[k]))]),
  ["boundary", median(samples.map((s) => s.boundary))],
]);

// ---------- total (production build) ----------
const total = SCENE === "wasm" ? time(() => nebulaPng(QUALITY), RUNS) : time(() => api.renderPng(build(), QUALITY, [], "speed", false), RUNS);
const callOnly = (() => { const cmds = build(); return time(() => api.renderPng(cmds, QUALITY, [], "speed", false), RUNS).ms; })();
const png = total.last;
const fastTotal = SCENE === "wasm" ? time(() => nebulaPng("fast"), RUNS) : time(() => api.renderPng(build(), "fast", [], "speed", false), RUNS);

// ---------- fidelity against resvg-js, and the PNG against the pixels ----------
const cmds = build();
const pixels = api.render(cmds, QUALITY, []);
const svg = (() => { const c = new SvgCanvas(W, H); scene.draw(c); return c.toSvg(); })();
const ref = new Uint8Array(new Resvg(svg, { font: { loadSystemFonts: false } }).render().pixels);
const fid = fidelity(pixels, ref);
const fastFid = fidelity(api.render(cmds, "fast", []), ref);
const pass = meetsBar(fid);
const pngOk = pngMatches(png, pixels);

/** The PNG (RGB 8-bit, filter type 0 on every row) inflated with Node's zlib equals the RGB of `rgba`. */
function pngMatches(bytes, rgba) {
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const idat = [];
  for (let at = 8; at < bytes.length;) {
    const len = dv.getUint32(at), type = String.fromCharCode(...bytes.subarray(at + 4, at + 8));
    if (type === "IDAT") idat.push(bytes.subarray(at + 8, at + 8 + len));
    at += 12 + len;
  }
  const raw = inflateSync(Buffer.concat(idat));
  const stride = 1 + W * 3;
  if (raw.length !== stride * H) return false;
  for (let y = 0; y < H; y++) {
    if (raw[y * stride] !== 0) return false;
    for (let x = 0; x < W; x++) for (let c = 0; c < 3; c++) if (raw[y * stride + 1 + x * 3 + c] !== rgba[(y * W + x) * 4 + c]) return false;
  }
  return true;
}

// ---------- report ----------
const f2 = (v) => v.toFixed(2);
const NAME = { fast: "Fast", exact: "Exact", turbo: "Turbo" }[QUALITY];
console.log(`nebula violet ${W}x${H}, Pigment WASM ${NAME}, encode "speed", median of ${RUNS.runs} after ${RUNS.warmups} warm-ups (ms)`);
console.log(`scene built in: ${SCENE === "wasm" ? "WASM (renderNebula)" : "JS (Seedwall's draw through PigmentCanvas)"}`);
console.log(`WASM tier: ${liftoff ? `Liftoff only (node ${LIFTOFF_FLAG})` : "V8 default (Liftoff, then TurboFan for hot functions)"}`);
console.log("\nper stage (profile build):");
for (const [n, v] of Object.entries(stageMs)) console.log(`  ${n.padEnd(12)} ${f2(v).padStart(8)}`);
const stageSum = Object.values(stageMs).reduce((a, b) => a + b, 0);
console.log(`  ${"sum".padEnd(12)} ${f2(stageSum).padStart(8)}   (profile build, wall per call ${f2(median(samples.map((s) => s.build + s.call)))})`);
console.log(`\ntotal (production build): ${f2(total.ms)} ms  (renderPng alone ${f2(callOnly)} ms; ${BUILD_STAGE} ${f2(stageMs[BUILD_STAGE])} ms)`);
if (buildCmp) {
  const b = buildCmp;
  console.log(`build alone, ${b.bytes} command bytes, the same from JS and WASM: ${b.sameBytes ? "yes" : "NO"}`);
  console.log(`  cold (first in this process): JS ${f2(b.coldJs)} ms, WASM ${f2(b.coldWasm)} ms`);
  console.log(`  warm (alternating, median of 15): JS ${f2(b.js)} ms, WASM ${f2(b.wasm)} ms`);
}
console.log(`PNG: ${png.length} bytes, decodes with Node zlib to the drawn pixels: ${pngOk ? "yes" : "NO"}`);
const showFid = (f) => `PSNR ${f2(f.psnr)} dB, ${(f.within2 * 100).toFixed(3)}% within ±2, ${(f.within4 * 100).toFixed(3)}% within ±4, max error ${f.maxErr}: ${meetsBar(f) ? "meets" : "MISSES"} the bar`;
console.log(`fidelity vs resvg-js: ${showFid(fid)} (PSNR >= ${BAR.psnr}, ${BAR.within2 * 100}% / ${BAR.within4 * 100}%, max ${BAR.maxErr})`);
console.log(`\nalongside, Fast (not gated): total ${f2(fastTotal.ms)} ms, ${fastTotal.last.length} PNG bytes; fidelity vs resvg-js: ${showFid(fastFid)}`);

if (rowAt >= 0) {
  const [round = "?", change = "?"] = argv.slice(rowAt + 1, rowAt + 3);
  const stages = Object.entries(stageMs).filter(([, v]) => v >= 0.005).map(([n, v]) => `${n} ${f2(v)}`).join(", ");
  console.log(`\n| ${round} | ${change} | ${stages} | ${f2(total.ms)} | ${f2(fid.psnr)} | ${(fid.within2 * 100).toFixed(3)} | ${(fid.within4 * 100).toFixed(3)} | ${fid.maxErr} | ${png.length} |`);
}

const ok = total.ms <= GATE_MS && pass && pngOk;
console.log(`\ngate (${NAME}): ${f2(total.ms)} ms <= ${GATE_MS} ms and the bar: ${ok ? "PASS" : "FAIL"}`);
if (gate) process.exit(ok ? 0 : 1);
if (!pngOk || (buildCmp && !buildCmp.sameBytes)) process.exit(1);
