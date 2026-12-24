// What the CPU guard admits: planSvg (packages/render/src/svg.ts, the model in svg-cost-model.ts) on
// every Seedwall generator's defaults at 1200x630 and 1920x1080, in Turbo and Fast, with the
// Workers Free budget (10 ms, 0.7 headroom) and up to MAX_STRIPS strips (default 16). For each it
// prints the strips planned, the predicted Cloudflare ms of the costliest strip and of the parent's
// read of the SVG (r), or "budget" with the prediction at the most strips. With --measure it also
// renders the planned strips locally from the plan's commands (the costliest of them, median of
// RUNS) and reads the SVG, and prints those times times the model's cfFactor, to check the plan
// against the clock. With --per-generator each generator plans with its own margin
// (bench/out/seedwall-margins.json, written by seedwall-cost.mjs), as a host serving known
// generators would. Seedwall's fonts are registered, so Latin text is drawn and costed.
//
//   npm run build -w @pigment/render && node bench/seedwall-guard.mjs [--measure]
// Env: SEEDWALL_DIR, MAX_STRIPS, RUNS (default 3), STAT (median, or min: the fastest run).
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { register } from "tsx/esm/api";
import { median } from "./measure.mjs";

const here = (p) => fileURLToPath(new URL(p, import.meta.url));
const measure = process.argv.includes("--measure");
const perGenerator = process.argv.includes("--per-generator");
const MAX = Number(process.env.MAX_STRIPS ?? 16);
const RUNS = Number(process.env.RUNS ?? 3);
// STAT=min: the fastest run instead of the median, which load on a busy machine cannot inflate.
const stat = process.env.STAT === "min" ? (t) => Math.min(...t) : median;
const SIZES = [[1200, 630], [1920, 1080]];
const QUALITIES = ["turbo", "fast"];

const { loadSvg, planSvg, registerFontWith, renderSvgCommandsStrip, svgCommands } = await import(pathToFileURL(here("../packages/render/dist/svg.js")).href);
const { COST_MODEL } = await import(pathToFileURL(here("../packages/render/dist/svg-cost-model.js")).href);
const seedwall = resolve(process.env.SEEDWALL_DIR ?? here("../../Seedwall"));
register();
const { GENERATORS } = await import(pathToFileURL(join(seedwall, "src/generators/index.ts")).href);
const { resolveParams, renderWallpaper } = await import(pathToFileURL(join(seedwall, "src/generators/render.ts")).href);

const api = await loadSvg();
// Seedwall's fonts, as its server gives them to resvg (public/fonts, in directory order): Latin
// text is laid out and drawn; Devanagari is still unsupported.
const { readdirSync, readFileSync } = await import("node:fs");
const fontDir = join(seedwall, "public/fonts");
for (const f of readdirSync(fontDir).filter((f) => f.endsWith(".ttf")).sort()) registerFontWith(api, readFileSync(join(fontDir, f)));
const margins = perGenerator ? JSON.parse((await import("node:fs")).readFileSync(here("./out/seedwall-margins.json"), "utf8")) : undefined;
const admitted = Object.fromEntries(QUALITIES.flatMap((q) => SIZES.map(([w, h]) => [`${q} ${w}x${h}`, 0])));
const lines = [];
for (const gen of GENERATORS) {
  const cells = [gen.id.padEnd(15)];
  for (const [w, h] of SIZES) {
    const svg = renderWallpaper(gen, resolveParams(gen, undefined), { w, h });
    for (const q of QUALITIES) {
      let cell;
      try {
        const p = planSvg(api, svg, { quality: q, maxStrips: MAX, margin: margins?.[q]?.[gen.id] });
        admitted[`${q} ${w}x${h}`]++;
        cell = `${p.strips} @ ${p.predictedMs.toFixed(1)} r${p.predictedReadMs.toFixed(1)}`;
        if (measure) {
          let worst = 0;
          for (const rows of p.rows) {
            const t = [];
            for (let i = 0; i <= RUNS; i++) {
              const s = performance.now();
              renderSvgCommandsStrip(api, p.commands, { quality: q, rows });
              if (i > 0) t.push(performance.now() - s);
            }
            worst = Math.max(worst, stat(t));
          }
          const t = [];
          for (let i = 0; i <= RUNS; i++) {
            const s = performance.now();
            svgCommands(api, svg);
            if (i > 0) t.push(performance.now() - s);
          }
          cell += ` (${(worst * COST_MODEL.cfFactor).toFixed(1)} r${(stat(t) * COST_MODEL.cfFactor).toFixed(1)})`;
        }
      } catch (e) {
        if (e?.code !== "budget") throw e;
        cell = `budget ${/predicted ([\d.]+)/.exec(e.message)?.[1] ?? "?"}`;
      }
      cells.push(`${q} ${w}x${h}: ${cell}`.padEnd(measure ? 44 : 34));
    }
  }
  lines.push(cells.join(" "));
}
console.log(`strips @ predicted Cloudflare ms of the costliest strip${measure ? " (measured local x cfFactor)" : ""}; budget ${(10 * 0.7).toFixed(1)} ms, up to ${MAX} strips${perGenerator ? "; each generator's own margin" : ""}`);
console.log(lines.join("\n"));
console.log(`admitted of ${GENERATORS.length}: ${Object.entries(admitted).map(([k, v]) => `${k} ${v}`).join(", ")}`);
