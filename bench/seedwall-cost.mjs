// Fits the CPU guard's cost model (packages/render/src/svg-cost-model.ts) on Seedwall's
// generators: every generator's defaults and first two presets at 1920x1080 and 1200x630, and its
// defaults at 1179x2556, rendered through the svg build in 1, 4 and 16 strips (Fast and Turbo).
// For each render it records the cost features (`pigment_render::cost`) and the time of the
// first, middle and last strip (all of them, up to three), then fits
//   mean strip ms = fixed . features + (divided . pixel features) / strips
// with non-negative least squares, and from the worst strips the unevenness and a margin so the
// prediction covers every measured strip. The model's own fit is printed (median and worst ratio
// of measured to predicted), on all scenes and on held-out generators.
//
//   node bench/seedwall-cost.mjs            # measures, fits, writes svg-cost-model.ts
//   node bench/seedwall-cost.mjs --refit    # fits again from bench/out/seedwall-cost.json
//   node bench/seedwall-cost.mjs --refeature  # recomputes the features with this build, keeps the times
// Env: SEEDWALL_DIR, GENERATORS (comma list), RUNS (default 1 timed run after 1 warm-up; the median when more).
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { register } from "tsx/esm/api";
import { median } from "./measure.mjs";

const args = new Set(process.argv.slice(2));
const here = (p) => fileURLToPath(new URL(p, import.meta.url));
const OUT = here("./out/seedwall-cost.json");
const MODEL = here("../packages/render/src/svg-cost-model.ts");
const RUNS = Number(process.env.RUNS ?? 1);
const SIZES = [[1920, 1080], [1200, 630], [1179, 2556]];
const KS = [1, 4, 16];
const QUALITIES = ["turbo", "fast"];
// Cloudflare CPU per local ms: stage 1's nebula strips (bench/cloudflare runs wxoi4b and
// 7wjy0h) ran about 2.7 times this Mac. Milestone 7 measures it per generator on Cloudflare.
const CF_FACTOR = 2.7;

const require = createRequire(import.meta.url);
const wasm = require(here("../packages/render/wasm/svg/node/pigment_wasm.js"));
const { splitRows } = await import("../packages/render/dist/strips.js");

const enc = new TextEncoder();
const featureCount = wasm.svgFlat(enc.encode('<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>'), 4, "fast", "speed", false).bytes.length;
async function seedwallApi() {
  const seedwall = resolve(process.env.SEEDWALL_DIR ?? here("../../Seedwall"));
  register();
  const { GENERATORS } = await import(pathToFileURL(join(seedwall, "src/generators/index.ts")).href);
  const { resolveParams, renderWallpaper } = await import(pathToFileURL(join(seedwall, "src/generators/render.ts")).href);
  return { GENERATORS, resolveParams, renderWallpaper };
}

let data;
if (args.has("--refit")) data = JSON.parse(readFileSync(OUT, "utf8"));
else if (args.has("--refeature")) {
  data = JSON.parse(readFileSync(OUT, "utf8"));
  const { GENERATORS, resolveParams, renderWallpaper } = await seedwallApi();
  for (const s of data.scenes) {
    const gen = GENERATORS.find((g) => g.id === s.id);
    const bytes = enc.encode(renderWallpaper(gen, resolveParams(gen, s.preset || undefined), { w: s.w, h: s.h }));
    s.features = Array.from(wasm.svgFlat(bytes, 4, "fast", "speed", false).bytes);
  }
  data.featureCount = featureCount;
  writeFileSync(OUT, JSON.stringify(data) + "\n");
} else {
  const { GENERATORS, resolveParams, renderWallpaper } = await seedwallApi();
  let gens = GENERATORS;
  if (process.env.GENERATORS) gens = gens.filter((g) => process.env.GENERATORS.split(",").includes(g.id));
  const scenes = [];
  for (const gen of gens)
    for (const preset of [undefined, ...gen.presets.slice(0, 2).map((p) => p.id)])
      for (const [w, h] of SIZES.filter(([w]) => preset === undefined || w !== 1179)) {
        const bytes = enc.encode(renderWallpaper(gen, resolveParams(gen, preset), { w, h }));
        const features = Array.from(wasm.svgFlat(bytes, 4, "fast", "speed", false).bytes);
        const rec = { id: gen.id, preset: preset ?? "", w, h, features, strips: {} };
        for (const q of QUALITIES)
          for (const k of KS) {
            const all = splitRows(h, k);
            const sample = [...new Set([0, all.length >> 1, all.length - 1])].map((i) => all[i]);
            const times = sample.map(([y0, y1]) => {
              const t = [];
              for (let i = 0; i <= RUNS; i++) {
                const s = performance.now();
                wasm.svgFlat(bytes, 3, q, "speed", false, false, y0, y1);
                if (i > 0) t.push(performance.now() - s);
              }
              return +median(t).toFixed(3);
            });
            rec.strips[`${q}/${k}`] = times;
            rec.counts = { ...rec.counts, [k]: all.length };
          }
        scenes.push(rec);
        console.error(`${gen.id} ${preset ?? "(defaults)"} ${w}x${h}: turbo 1 strip ${rec.strips["turbo/1"][0]} ms, 16 strips worst ${Math.max(...rec.strips["turbo/16"])} ms`);
      }
  data = { date: new Date().toISOString(), runs: RUNS, featureCount, scenes };
  mkdirSync(here("./out"), { recursive: true });
  writeFileSync(OUT, JSON.stringify(data) + "\n");
}

// pigment_render::cost::NAMES, in order (checked against the build's feature count).
const NAMES = ["one", "draws", "segments", "groups", "canvas_mp", "drawn_mp", "group_mp", "blur_full_mp", "blur_grid_mp", "noise_mp", "noise_grid_mp", "grain_mp"];
if (data.featureCount !== NAMES.length) throw new Error(`the build has ${data.featureCount} cost features, this script knows ${NAMES.length}`);
const PIXEL = NAMES.slice(4);
// Blurs and noise do not fit a linear model yet: the same blur features cost 13 ms in nebula and
// 110 ms in spirograph (milestone 3 is the blur work). The model is fitted on the scenes without
// them, and planSvg rejects a scene with any of them (code "budget", "not predictable") rather
// than guess.
const UNMODELED = ["blur_full_mp", "blur_grid_mp", "noise_mp", "noise_grid_mp", "grain_mp"];
const plain = (s) => UNMODELED.every((n) => s.features[NAMES.indexOf(n)] === 0);

/** Solves the square system A x = b (Gaussian elimination with partial pivoting). */
function solve(A, b) {
  const n = b.length;
  const M = A.map((r, i) => [...r, b[i]]);
  for (let c = 0; c < n; c++) {
    let p = c;
    for (let r = c + 1; r < n; r++) if (Math.abs(M[r][c]) > Math.abs(M[p][c])) p = r;
    [M[c], M[p]] = [M[p], M[c]];
    const d = M[c][c] || 1e-12;
    for (let r = 0; r < n; r++) {
      if (r === c) continue;
      const f = M[r][c] / d;
      if (f) for (let k = c; k <= n; k++) M[r][k] -= f * M[c][k];
    }
  }
  return M.map((r, i) => r[n] / (r[i] || 1e-12));
}

/**
 * Non-negative least squares, Lawson and Hanson's active-set method, on the normal equations with
 * columns scaled to unit norm and a tiny ridge (the fixed and divided copies of a pixel feature
 * are nearly collinear).
 */
function nnls(X, y) {
  const n = X[0].length;
  const norm = Array.from({ length: n }, (_, j) => Math.sqrt(X.reduce((t, r) => t + r[j] * r[j], 0)) || 1);
  const A = X.map((r) => r.map((v, j) => v / norm[j]));
  const G = Array.from({ length: n }, (_, i) => Array.from({ length: n }, (_, j) => A.reduce((t, r) => t + r[i] * r[j], 0) + (i === j ? 1e-9 : 0)));
  const b = Array.from({ length: n }, (_, j) => A.reduce((t, r, i) => t + r[j] * y[i], 0));
  const grad = (x) => b.map((bj, j) => bj - G[j].reduce((t, g, k) => t + g * x[k], 0));
  const lsq = (P) => {
    const z = solve(P.map((i) => P.map((j) => G[i][j])), P.map((i) => b[i]));
    const out = new Array(n).fill(0);
    P.forEach((i, k) => (out[i] = z[k]));
    return out;
  };
  let x = new Array(n).fill(0);
  const P = new Set();
  for (let outer = 0; outer < 10 * n; outer++) {
    const w = grad(x);
    let j = -1;
    for (let k = 0; k < n; k++) if (!P.has(k) && w[k] > 1e-10 && (j < 0 || w[k] > w[j])) j = k;
    if (j < 0) break;
    P.add(j);
    for (let inner = 0; inner < 10 * n; inner++) {
      const z = lsq([...P]);
      if ([...P].every((i) => z[i] > 0)) {
        x = z;
        break;
      }
      let alpha = Infinity;
      for (const i of P) if (z[i] <= 0) alpha = Math.min(alpha, x[i] / (x[i] - z[i]));
      x = x.map((v, i) => v + alpha * (z[i] - v));
      for (const i of [...P]) if (x[i] <= 1e-12) {
        P.delete(i);
        x[i] = 0;
      }
    }
  }
  return x.map((v, j) => v / norm[j]);
}

/** One fit for quality q over `scenes`: weights, unevenness and margin. */
function fit(scenes, q) {
  const X = [], y = [];
  for (const s of scenes)
    for (const k of KS) {
      const t = s.strips[`${q}/${k}`];
      const n = s.counts[k];
      const mean = t.reduce((a, b) => a + b, 0) / t.length;
      // Fixed: every feature once per strip. Divided: the pixel features, over the strips.
      // Rows weighted by 1 / time: the fit minimises relative error, so a 2 ms scene counts as
      // much as a 200 ms one (the guard cares about both).
      const wt = 1 / Math.max(mean, 0.5);
      X.push([...s.features, ...PIXEL.map((p) => s.features[NAMES.indexOf(p)] / n)].map((v) => v * wt));
      y.push(mean * wt);
    }
  const w = nnls(X, y);
  const fixed = Object.fromEntries(NAMES.map((n, i) => [n, w[i]]).filter(([, v]) => v > 0));
  const divided = Object.fromEntries(PIXEL.map((n, i) => [n, w[NAMES.length + i]]).filter(([, v]) => v > 0));
  return { fixed, divided };
}

const dot = (w, s) => Object.entries(w).reduce((t, [k, v]) => t + v * s.features[NAMES.indexOf(k)], 0);
/** Measured worst strip over predicted, per scene and strip count (unevenness 1, margin 1). */
function ratios(model, scenes, q, unevenness = 1) {
  const out = [];
  for (const s of scenes)
    for (const k of KS) {
      const t = s.strips[`${q}/${k}`];
      const n = s.counts[k];
      const f = dot(model.fixed, s), d = dot(model.divided, s);
      const pred = f + (d / n) * (n > 1 ? unevenness : 1);
      out.push({ r: Math.max(...t) / Math.max(pred, 1e-3), s, k, worst: Math.max(...t), pred });
    }
  return out;
}

const scenes = data.scenes.filter(plain);
const model = { names: NAMES, unmodeled: UNMODELED, cfFactor: CF_FACTOR, fitted: data.date.slice(0, 10), scenes: scenes.length };
const report = [`${scenes.length} of ${data.scenes.length} scenes without blur or noise`];
for (const q of QUALITIES) {
  const m = fit(scenes, q);
  // Unevenness: the median, over multi-strip renders, of how much the worst strip's pixel work
  // exceeds an even share.
  const uneven = [];
  for (const s of scenes)
    for (const k of KS.filter((k) => k > 1)) {
      const t = s.strips[`${q}/${k}`];
      const f = dot(m.fixed, s), d = dot(m.divided, s) / s.counts[k];
      if (d > 0.05) uneven.push(Math.max(1, (Math.max(...t) - f) / d));
    }
  m.unevenness = uneven.length ? +median(uneven).toFixed(3) : 1;
  const rs = ratios(m, scenes, q, m.unevenness);
  // The margin covers 95% of the measured strips slower than 1 ms (below that, timer noise
  // dominates). Not all: one run per strip on a busy machine, so a single slow run would set it
  // (minimal-type at 1200x630 once took 12.6 ms, at 1920x1080 1.5). A strip the model still
  // underestimates runs past the limit, and the host falls back as for any other failure.
  const sorted = rs.filter((x) => x.worst >= 1).map((x) => x.r).sort((a, b) => a - b);
  m.margin = +Math.max(1, sorted[Math.floor(0.95 * (sorted.length - 1))] ?? 1).toFixed(3);
  // Held out: fit without one generator, predict it; the worst ratio per generator.
  const ids = [...new Set(scenes.map((s) => s.id))];
  const held = ids.map((id) => {
    const mm = fit(scenes.filter((s) => s.id !== id), q);
    const r = ratios(mm, scenes.filter((s) => s.id === id), q, m.unevenness).filter((x) => x.worst >= 1);
    return { id, worst: r.length ? Math.max(...r.map((x) => x.r)) : 1 };
  });
  const rr = rs.filter((x) => x.worst >= 1).map((x) => x.r);
  report.push(`${q}: ${rs.length} renders; measured/predicted median ${median(rr).toFixed(2)}, worst ${Math.max(...rr).toFixed(2)} -> margin ${m.margin} (95th percentile), unevenness ${m.unevenness}`);
  report.push(`  held-out generators, worst ratio over 1.5: ${held.filter((h) => h.worst > 1.5).map((h) => `${h.id} ${h.worst.toFixed(2)}`).join(", ") || "none"}`);
  model[q] = m;
}
console.log(report.join("\n"));
const round = (o) => Object.fromEntries(Object.entries(o).map(([k, v]) => [k, +v.toPrecision(4)]));
for (const q of QUALITIES) {
  model[q].fixed = round(model[q].fixed);
  model[q].divided = round(model[q].divided);
}
writeFileSync(
  MODEL,
  `// Generated by bench/seedwall-cost.mjs (${model.fitted}, ${model.scenes} scenes without blur or noise): the CPU guard's model. Do not edit.\n` +
    `// Local ms of the costliest strip of k = (fixed . features + divided . features / k x unevenness) x margin; Cloudflare ms = local x cfFactor.\n` +
    `// Fit report:\n${report.map((l) => `//   ${l}`).join("\n")}\n` +
    `export interface CostWeights { fixed: Record<string, number>; divided: Record<string, number>; unevenness: number; margin: number }\n` +
    `export const COST_MODEL: { names: readonly string[]; unmodeled: readonly string[]; cfFactor: number; fitted: string; scenes: number; turbo: CostWeights; fast: CostWeights } = ${JSON.stringify(model, null, 2)};\n`,
);
console.error(`wrote ${MODEL}`);
