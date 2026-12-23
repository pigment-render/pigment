// What the CPU guard admits: planSvg (packages/render/src/svg.ts, the model in svg-cost-model.ts) on
// every Seedwall generator's defaults at 1200x630 and 1920x1080, in Turbo and Fast, with the
// Workers Free budget (10 ms, 0.7 headroom) and up to MAX_STRIPS strips (default 16). For each it
// prints the strips planned and the predicted Cloudflare ms of the costliest strip, or "budget"
// with the prediction at the most strips. With --measure it also renders the planned strips
// locally (the costliest of them, median of RUNS) and prints that time times the model's cfFactor,
// to check the plan against the clock.
//
//   npm run build -w @pigment/render && node bench/seedwall-guard.mjs [--measure]
// Env: SEEDWALL_DIR, MAX_STRIPS, RUNS (default 3).
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { register } from "tsx/esm/api";
import { median } from "./measure.mjs";

const here = (p) => fileURLToPath(new URL(p, import.meta.url));
const measure = process.argv.includes("--measure");
const MAX = Number(process.env.MAX_STRIPS ?? 16);
const RUNS = Number(process.env.RUNS ?? 3);
const SIZES = [[1200, 630], [1920, 1080]];
const QUALITIES = ["turbo", "fast"];

const { loadSvg, planSvg, renderSvgStripWith } = await import(pathToFileURL(here("../packages/render/dist/svg.js")).href);
const { COST_MODEL } = await import(pathToFileURL(here("../packages/render/dist/svg-cost-model.js")).href);
const seedwall = resolve(process.env.SEEDWALL_DIR ?? here("../../Seedwall"));
register();
const { GENERATORS } = await import(pathToFileURL(join(seedwall, "src/generators/index.ts")).href);
const { resolveParams, renderWallpaper } = await import(pathToFileURL(join(seedwall, "src/generators/render.ts")).href);

const api = await loadSvg();
const admitted = Object.fromEntries(QUALITIES.flatMap((q) => SIZES.map(([w, h]) => [`${q} ${w}x${h}`, 0])));
const lines = [];
for (const gen of GENERATORS) {
  const cells = [gen.id.padEnd(15)];
  for (const [w, h] of SIZES) {
    const svg = renderWallpaper(gen, resolveParams(gen, undefined), { w, h });
    for (const q of QUALITIES) {
      let cell;
      try {
        const p = planSvg(api, svg, { quality: q, maxStrips: MAX });
        admitted[`${q} ${w}x${h}`]++;
        cell = `${p.strips} @ ${p.predictedMs.toFixed(1)}`;
        if (measure) {
          let worst = 0;
          for (const rows of p.rows) {
            const t = [];
            for (let i = 0; i <= RUNS; i++) {
              const s = performance.now();
              renderSvgStripWith(api, svg, { quality: q, rows });
              if (i > 0) t.push(performance.now() - s);
            }
            worst = Math.max(worst, median(t));
          }
          cell += ` (${(worst * COST_MODEL.cfFactor).toFixed(1)})`;
        }
      } catch (e) {
        if (e?.code !== "budget") throw e;
        cell = `budget ${/predicted ([\d.]+)/.exec(e.message)?.[1] ?? "?"}`;
      }
      cells.push(`${q} ${w}x${h}: ${cell}`.padEnd(measure ? 34 : 28));
    }
  }
  lines.push(cells.join(" "));
}
console.log(`strips @ predicted Cloudflare ms of the costliest strip${measure ? " (measured local x cfFactor)" : ""}; budget ${(10 * 0.7).toFixed(1)} ms, up to ${MAX} strips`);
console.log(lines.join("\n"));
console.log(`admitted of ${GENERATORS.length}: ${Object.entries(admitted).map(([k, v]) => `${k} ${v}`).join(", ")}`);
