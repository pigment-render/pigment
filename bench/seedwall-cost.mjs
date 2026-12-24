// Fits the CPU guard's cost model (packages/render/src/svg-cost-model.ts) on Seedwall's
// generators: every generator's defaults and first two presets at 1920x1080 and 1200x630, and its
// defaults at 1179x2556, rendered through the svg build in 1, 4 and 16 strips (Fast and Turbo).
// For each render it times the first, middle and last strip (all of them, up to three) and takes
// each one's own cost features (`pigment_render::cost::strip_features`: its rows, the guard rows,
// and the reach of the blurs and noise it makes), then fits
//   strip ms = weights . strip features
// with non-negative least squares, on every scene (blur and noise included), and a margin so the
// prediction covers 95% of the measured strips. The model's own fit is printed (median and worst
// ratio of measured to predicted), on all scenes, on the blur and noise scenes, and on held-out
// generators.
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
const MOST = Math.max(...KS);
/** The features of the strips measured: `{ "k/i": [...] }` for strip i of k (strip_features). */
function stripFeatures(bytes, h) {
  const v = wasm.svgFlat(bytes, 5, "fast", "speed", false, false, MOST, 32).bytes;
  const out = {};
  let at = 0;
  for (let k = 1; k <= MOST; k++) {
    const n = splitRows(h, k).length;
    if (KS.includes(k)) for (let i = 0; i < n; i++) out[`${k}/${i}`] = Array.from(v.subarray((at + i) * featureCount, (at + i + 1) * featureCount));
    at += n;
  }
  if (at * featureCount !== v.length) throw new Error("strip features do not match splitRows");
  return out;
}
/** Strip indices measured of a split into k: the first, middle and last. */
const sampled = (n) => [...new Set([0, n >> 1, n - 1])];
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
    s.stripFeatures = stripFeatures(bytes, s.h);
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
        const rec = { id: gen.id, preset: preset ?? "", w, h, features, stripFeatures: stripFeatures(bytes, h), strips: {} };
        for (const q of QUALITIES)
          for (const k of KS) {
            const all = splitRows(h, k);
            const sample = sampled(all.length).map((i) => all[i]);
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
const NAMES = ["one", "draws", "segments", "groups", "canvas_mp", "drawn_mp", "group_mp", "blur_full_mp", "blur_grid_mp", "noise_mp", "noise_grid_mp", "grain_mp", "fill_segments", "stroke_segments"];
if (data.featureCount !== NAMES.length) throw new Error(`the build has ${data.featureCount} cost features, this script knows ${NAMES.length}`);
if (!data.scenes.every((s) => s.stripFeatures)) throw new Error("the data has no strip features: run with --refeature");
const EFFECTS = ["blur_full_mp", "blur_grid_mp", "noise_mp", "noise_grid_mp", "grain_mp"];
const effects = (s) => EFFECTS.some((n) => s.features[NAMES.indexOf(n)] > 0);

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
 * columns scaled to unit norm and a tiny ridge.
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

/** Every measured strip of `scenes` in quality q: { s, k, ms, f }. */
function points(scenes, q) {
  const out = [];
  for (const s of scenes)
    for (const k of KS) {
      const n = s.counts[k];
      sampled(n).forEach((i, j) => out.push({ s, k, ms: s.strips[`${q}/${k}`][j], f: s.stripFeatures[`${k}/${i}`] }));
    }
  return out;
}

/** The weights for quality q over `scenes`. */
function fit(scenes, q) {
  const X = [], y = [];
  for (const p of points(scenes, q)) {
    // Rows weighted by 1 / time: the fit minimises relative error, so a 2 ms strip counts as
    // much as a 200 ms one (the guard cares about both).
    const wt = 1 / Math.max(p.ms, 1);
    X.push(p.f.map((v) => v * wt));
    y.push(p.ms * wt);
  }
  const w = nnls(X, y);
  return Object.fromEntries(NAMES.map((n, i) => [n, w[i]]).filter(([, v]) => v > 0));
}

const dot = (w, f) => Object.entries(w).reduce((t, [k, v]) => t + v * f[NAMES.indexOf(k)], 0);
/** Measured over predicted, per measured strip. */
const ratios = (weights, scenes, q) => points(scenes, q).map((p) => ({ ...p, r: p.ms / Math.max(dot(weights, p.f), 1e-3) }));
const q95 = (rs) => {
  const sorted = rs.filter((x) => x.ms >= 1).map((x) => x.r).sort((a, b) => a - b);
  return sorted[Math.floor(0.95 * (sorted.length - 1))] ?? 1;
};

const scenes = data.scenes;
const model = { names: NAMES, cfFactor: CF_FACTOR, fitted: data.date.slice(0, 10), scenes: scenes.length };
const report = [`${scenes.length} scenes, ${scenes.filter(effects).length} with blur or noise`];
for (const q of QUALITIES) {
  const weights = fit(scenes, q);
  const rs = ratios(weights, scenes, q);
  // The margin covers 95% of the measured strips slower than 1 ms (below that, timer noise
  // dominates). Not all: one run per strip on a busy machine, so a single slow run would set it.
  // A strip the model still underestimates runs past the limit, and the host falls back as for
  // any other failure.
  const margin = +Math.max(1, q95(rs)).toFixed(3);
  const rr = rs.filter((x) => x.ms >= 1);
  const fx = rr.filter((x) => effects(x.s));
  // Held out: fit without one generator, predict it; the worst ratio per generator.
  const ids = [...new Set(scenes.map((s) => s.id))];
  const held = ids.map((id) => {
    const w = fit(scenes.filter((s) => s.id !== id), q);
    const r = ratios(w, scenes.filter((s) => s.id === id), q).filter((x) => x.ms >= 1);
    return { id, worst: r.length ? Math.max(...r.map((x) => x.r)) : 1 };
  });
  report.push(`${q}: ${rs.length} strips; measured/predicted median ${median(rr.map((x) => x.r)).toFixed(2)}, worst ${Math.max(...rr.map((x) => x.r)).toFixed(2)} -> margin ${margin} (95th percentile)`);
  report.push(`  blur and noise scenes: median ${median(fx.map((x) => x.r)).toFixed(2)}, 95th percentile ${q95(fx).toFixed(2)}, worst ${Math.max(...fx.map((x) => x.r)).toFixed(2)}`);
  report.push(`  held-out generators, worst ratio over 2: ${held.filter((h) => h.worst > 2).map((h) => `${h.id} ${h.worst.toFixed(2)}`).join(", ") || "none"}`);
  model[q] = { weights, margin };
}
console.log(report.join("\n"));
const round = (o) => Object.fromEntries(Object.entries(o).map(([k, v]) => [k, +v.toPrecision(4)]));
for (const q of QUALITIES) model[q].weights = round(model[q].weights);
writeFileSync(
  MODEL,
  `// Generated by bench/seedwall-cost.mjs (${model.fitted}, ${model.scenes} scenes): the CPU guard's model. Do not edit.\n` +
    `// Local ms of a strip = weights . its features (pigment_render::cost::strip_features) x margin; Cloudflare ms = local x cfFactor.\n` +
    `// Fit report:\n${report.map((l) => `//   ${l}`).join("\n")}\n` +
    `export interface CostWeights { weights: Record<string, number>; margin: number }\n` +
    `export const COST_MODEL: { names: readonly string[]; cfFactor: number; fitted: string; scenes: number; turbo: CostWeights; fast: CostWeights } = ${JSON.stringify(model, null, 2)};\n`,
);
console.error(`wrote ${MODEL}`);
