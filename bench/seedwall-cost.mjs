// Fits the CPU guard's cost model (packages/render/src/svg-cost-model.ts) on Seedwall's
// generators (with Seedwall's fonts registered): every generator's defaults and first two presets at 1920x1080 and 1200x630, and its
// defaults at 1179x2556, read once into commands by the svg build and rendered from them in 1, 4
// and 16 strips (Fast and Turbo), as planSvg's strips are. It times the read, and for each render
// the first, middle and last strip (all of them, up to three), and takes
// each one's own cost features (`pigment_render::cost::strip_features`: its rows, the guard rows,
// and the reach of the blurs and noise it makes), then fits
//   strip ms = weights . strip features
// as an expectile regression (non-negative, leaning over the times), on every scene (blur and noise included), and a margin so the
// prediction covers 95% of the measured strips. The model's own fit is printed (median and worst
// ratio of measured to predicted), on all scenes, on the blur and noise scenes, and on held-out
// generators. The read is fitted apart: ms = one + svg_kb x KB of SVG + commands_kb x KB of commands
// + draws x the draws it makes (the reader's work per element, which bytes alone miss).
//
//   node bench/seedwall-cost.mjs            # measures, fits, writes svg-cost-model.ts
//   node bench/seedwall-cost.mjs --refit    # fits again from bench/out/seedwall-cost.json
//   node bench/seedwall-cost.mjs --refeature  # recomputes the features with this build, keeps the times
//   GENERATORS=a,b RUNS=5 STAT=min node bench/seedwall-cost.mjs --merge
//                                           # measures only those generators, keeps the rest's times
// Env: SEEDWALL_DIR, GENERATORS (comma list), RUNS (default 1 timed run after 1 warm-up; the median when
// more), STAT (median, or min: the fastest run, which load on a busy machine cannot inflate).
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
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
const stat = process.env.STAT === "min" ? (t) => Math.min(...t) : median;
const SIZES = [[1920, 1080], [1200, 630], [1179, 2556]];
const KS = [1, 4, 16];
const QUALITIES = ["turbo", "fast"];
// Cloudflare CPU per local ms: stage 1's nebula strips (bench/cloudflare runs wxoi4b and
// 7wjy0h) ran about 2.7 times this Mac. Milestone 7 measures it per generator on Cloudflare.
const CF_FACTOR = 2.7;

const require = createRequire(import.meta.url);
const wasm = require(here("../packages/render/wasm/svg/node/pigment_wasm.js"));
const { bindApi } = await import("../packages/render/wasm/api.mjs");
const api = bindApi(wasm);
const { splitRows } = await import("../packages/render/dist/strips.js");

const enc = new TextEncoder();
const featureCount = wasm.svgFlat(enc.encode('<svg xmlns="http://www.w3.org/2000/svg" width="1" height="1"/>'), 4, "fast", "speed", false).bytes.length;
const MOST = Math.max(...KS);
/** The features of the strips measured: `{ "k/i": [...] }` for strip i of k (strip_features). */
function stripFeatures(bytes, h, q) {
  const v = wasm.svgFlat(bytes, 5, q, "speed", false, false, MOST, 32).bytes;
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
  // Seedwall's fonts (public/fonts, in directory order), so Latin text is read and drawn and its
  // glyph outlines are in the scenes the model is fitted on.
  const fontDir = join(seedwall, "public/fonts");
  for (const f of readdirSync(fontDir).filter((f) => f.endsWith(".ttf")).sort()) wasm.fontAdd(readFileSync(join(fontDir, f)));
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
    s.svgBytes = bytes.length;
    s.commandBytes = wasm.svgFlat(bytes, 0, "fast", "speed", false).bytes.length;
    s.stripFeatures = Object.fromEntries(QUALITIES.map((q) => [q, stripFeatures(bytes, s.h, q)]));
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
        const cmds = wasm.svgFlat(bytes, 0, "fast", "speed", false).bytes;
        const timed = (f) => {
          const t = [];
          for (let i = 0; i <= Math.max(RUNS, 2); i++) {
            const s = performance.now();
            f();
            if (i > 0) t.push(performance.now() - s);
          }
          return +stat(t).toFixed(3);
        };
        const read = timed(() => wasm.svgFlat(bytes, 0, "fast", "speed", false));
        const rec = { id: gen.id, preset: preset ?? "", w, h, features, stripFeatures: Object.fromEntries(QUALITIES.map((q) => [q, stripFeatures(bytes, h, q)])), svgBytes: bytes.length, commandBytes: cmds.length, read, strips: {} };
        for (const q of QUALITIES)
          for (const k of KS) {
            const all = splitRows(h, k);
            const sample = sampled(all.length).map((i) => all[i]);
            const times = sample.map(([y0, y1]) => {
              const t = [];
              for (let i = 0; i <= RUNS; i++) {
                const s = performance.now();
                api.renderPngStrip(cmds, q, [], "speed", false, y0, y1);
                if (i > 0) t.push(performance.now() - s);
              }
              return +stat(t).toFixed(3);
            });
            rec.strips[`${q}/${k}`] = times;
            rec.counts = { ...rec.counts, [k]: all.length };
          }
        scenes.push(rec);
        console.error(`${gen.id} ${preset ?? "(defaults)"} ${w}x${h}: read ${read} ms, turbo 1 strip ${rec.strips["turbo/1"][0]} ms, 16 strips worst ${Math.max(...rec.strips["turbo/16"])} ms`);
      }
  if (args.has("--merge")) {
    // Only the generators measured now are replaced; the rest keep their times (their features
    // recomputed with this build).
    const old = JSON.parse(readFileSync(OUT, "utf8"));
    const now = new Set(scenes.map((s) => s.id));
    for (const s of old.scenes.filter((s) => !now.has(s.id))) {
      const gen = GENERATORS.find((g) => g.id === s.id);
      const bytes = enc.encode(renderWallpaper(gen, resolveParams(gen, s.preset || undefined), { w: s.w, h: s.h }));
      s.features = Array.from(wasm.svgFlat(bytes, 4, "fast", "speed", false).bytes);
      s.stripFeatures = Object.fromEntries(QUALITIES.map((q) => [q, stripFeatures(bytes, s.h, q)]));
      scenes.push(s);
    }
  }
  data = { date: new Date().toISOString(), runs: RUNS, featureCount, scenes };
  mkdirSync(here("./out"), { recursive: true });
  writeFileSync(OUT, JSON.stringify(data) + "\n");
}

// pigment_render::cost::NAMES, in order (checked against the build's feature count).
const NAMES = ["one", "draws", "segments", "groups", "canvas_mp", "drawn_mp", "group_mp", "blur_full_mp", "blur_grid_mp", "noise_mp", "noise_grid_mp", "grain_mp", "fill_segments", "stroke_segments", "hairline_segments"];
if (data.featureCount !== NAMES.length) throw new Error(`the build has ${data.featureCount} cost features, this script knows ${NAMES.length}`);
if (!data.scenes.every((s) => s.stripFeatures?.turbo)) throw new Error("the data has no strip features per quality: run with --refeature");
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
      sampled(n).forEach((i, j) => out.push({ s, k, ms: s.strips[`${q}/${k}`][j], f: s.stripFeatures[q][`${k}/${i}`] }));
    }
  return out;
}

/** How far the fit leans over the measured times: an expectile (see `fit`). */
const TAU = 0.9;

/**
 * The weights for quality q over `scenes`: an expectile regression, solved by reweighted
 * non-negative least squares. Each strip weighs 1 / its time (relative error, so a 2 ms strip
 * counts as much as a 200 ms one), times sqrt(TAU) where the fit is under its time and
 * sqrt(1 - TAU) where it is over: the fit leans over the times, so the margin that covers 95% of
 * the strips is smaller, and the guard admits strips nearer the budget (a plain least-squares fit
 * needed 3.5 and overstated a typical strip 2.6 times; this one about 2 and 2).
 */
function fit(scenes, q) {
  const P = points(scenes, q);
  const solveWith = (lean) => {
    const X = [], y = [];
    for (const p of P) {
      const wt = lean(p) / Math.max(p.ms, 1);
      X.push(p.f.map((v) => v * wt));
      y.push(p.ms * wt);
    }
    return nnls(X, y);
  };
  let w = solveWith(() => 1);
  for (let i = 0; i < 30; i++) {
    const prev = w;
    w = solveWith((p) => Math.sqrt(p.ms > p.f.reduce((t, v, j) => t + v * prev[j], 0) ? TAU : 1 - TAU));
  }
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
    const train = scenes.filter((s) => s.id !== id);
    const w = fit(train, q);
    const m = Math.max(1, q95(ratios(w, train, q)));
    const r = ratios(w, scenes.filter((s) => s.id === id), q).filter((x) => x.ms >= 1);
    return { id, worst: r.length ? Math.max(...r.map((x) => x.r / m)) : 0, n: r.length, over: r.filter((x) => x.r > m).length };
  });
  report.push(`${q}: ${rs.length} strips; measured/predicted median ${median(rr.map((x) => x.r)).toFixed(2)}, worst ${Math.max(...rr.map((x) => x.r)).toFixed(2)} -> margin ${margin} (95th percentile)`);
  report.push(`  blur and noise scenes: median ${median(fx.map((x) => x.r)).toFixed(2)}, 95th percentile ${q95(fx).toFixed(2)}, worst ${Math.max(...fx.map((x) => x.r)).toFixed(2)}`);
  const n = held.reduce((t, h) => t + h.n, 0), over = held.reduce((t, h) => t + h.over, 0);
  report.push(`  held out (fit without the generator, its margin): ${over} of ${n} strips over the prediction (${((100 * over) / n).toFixed(1)}%); over 1.5x: ${held.filter((h) => h.worst > 1.5).map((h) => `${h.id} ${h.worst.toFixed(2)}`).join(", ") || "none"}`);
  model[q] = { weights, margin };
}
{
  // The read: non-negative least squares on [1, KB of SVG, KB of commands, draws], relative error.
  const X = [], y = [];
  const row = (s) => [1, s.svgBytes / 1024, s.commandBytes / 1024, s.features[NAMES.indexOf("draws")]];
  for (const s of scenes) {
    const wt = 1 / Math.max(s.read, 0.1);
    X.push(row(s).map((v) => v * wt));
    y.push(s.read * wt);
  }
  const [one, svg_kb, commands_kb, draws] = nnls(X, y);
  const pr = (s) => one + svg_kb * row(s)[1] + commands_kb * row(s)[2] + draws * row(s)[3];
  const rs = scenes.filter((s) => s.read >= 0.3).map((s) => s.read / pr(s)).sort((a, b) => a - b);
  const margin = +Math.max(1, rs[Math.floor(0.95 * (rs.length - 1))] ?? 1).toFixed(3);
  report.push(`read: ${scenes.length} scenes, ${Math.max(...scenes.map((s) => s.read)).toFixed(1)} ms the slowest; measured/predicted median ${median(rs).toFixed(2)}, worst ${Math.max(...rs).toFixed(2)} -> margin ${margin}`);
  model.read = { one: +one.toPrecision(4), svg_kb: +svg_kb.toPrecision(4), commands_kb: +commands_kb.toPrecision(4), draws: +draws.toPrecision(4), margin };
}
// Each generator's own margin over the model: the 95th percentile of its strips' measured over
// predicted (its presets and sizes, strips of 1 ms or more, else all), times 1.25 for what the
// measured scenes do not cover (other seeds and params). For a host that serves known generators
// (planSvg's `margin`).
const perGenerator = {};
for (const q of QUALITIES) {
  perGenerator[q] = {};
  for (const id of [...new Set(scenes.map((s) => s.id))]) {
    const rs = ratios(model[q].weights, scenes.filter((s) => s.id === id), q);
    const big = rs.filter((x) => x.ms >= 1);
    const r = (big.length ? big : rs).map((x) => x.r).sort((a, b) => a - b);
    perGenerator[q][id] = +(1.25 * r[Math.floor(0.95 * (r.length - 1))]).toFixed(3);
  }
}
writeFileSync(here("./out/seedwall-margins.json"), JSON.stringify({ fitted: model.fitted, ...perGenerator }, null, 1) + "\n");
console.log(report.join("\n"));
const round = (o) => Object.fromEntries(Object.entries(o).map(([k, v]) => [k, +v.toPrecision(4)]));
for (const q of QUALITIES) model[q].weights = round(model[q].weights);
writeFileSync(
  MODEL,
  `// Generated by bench/seedwall-cost.mjs (${model.fitted}, ${model.scenes} scenes): the CPU guard's model. Do not edit.\n` +
    `// Local ms of a strip rendered from commands = weights . its features (pigment_render::cost::strip_features) x margin;\n` +
    `// local ms of reading the SVG = read.one + read.svg_kb x KB + read.commands_kb x KB of commands + read.draws x draws, x read.margin. Cloudflare ms = local x cfFactor.\n` +
    `// Fit report:\n${report.map((l) => `//   ${l}`).join("\n")}\n` +
    `export interface CostWeights { weights: Record<string, number>; margin: number }\n` +
    `export interface ReadWeights { one: number; svg_kb: number; commands_kb: number; draws: number; margin: number }\n` +
    `export const COST_MODEL: { names: readonly string[]; cfFactor: number; fitted: string; scenes: number; turbo: CostWeights; fast: CostWeights; read: ReadWeights } = ${JSON.stringify(model, null, 2)};\n`,
);
console.error(`wrote ${MODEL}`);
