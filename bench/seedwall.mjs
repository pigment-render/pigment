// Stage 2's per-generator benchmark: every Seedwall generator's default SVG (its `render` with the
// schema defaults, seed included), read and rendered by Pigment's svg WASM build
// (`@pigment/render/svg`: pigment-svg plus the renderer), against resvg as Seedwall's server ran it
// (resvg-js with Seedwall's fonts, src/lib/server/rasterize.ts). At 1920x1080 and at the 1200x630
// share-card size. Per generator and size it records:
//   - pigment-svg's warnings (the features it skipped),
//   - Pigment's local times: read only (SVG to commands), and read + render + PNG ("speed") in Fast
//     and in Turbo; resvg-js native's time for the same PNG, with fonts,
//   - PSNR (and the rest of the stage 1 bar) of Pigment Fast and Turbo against resvg with
//     Seedwall's fonts (the real reference: text included), and against resvg with no fonts (text
//     drawn by neither side, so what is left is the reader and renderer).
//
//   node bench/seedwall.mjs                 # writes bench/out/seedwall.json and prints the table
//   node bench/seedwall.mjs --write-plan    # also puts the table into docs/plans/stage-2.md
//   GENERATORS=nebula,aurora RUNS=3 node bench/seedwall.mjs
//   node bench/seedwall.mjs --from-json --write-plan   # no measuring: the table from bench/out/seedwall.json
//
// Env: SEEDWALL_DIR (default ../Seedwall beside this repo), GENERATORS (comma list of ids),
// RUNS (timed runs per measurement, default 5, after 1 warm-up). Needs scripts/build-wasm.sh.
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { cpus } from "node:os";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { register } from "tsx/esm/api";
import { fidelity, median } from "./measure.mjs";

const args = new Set(process.argv.slice(2));
const here = (p) => fileURLToPath(new URL(p, import.meta.url));
const OUT = here("./out/seedwall.json");
const PLAN = here("../docs/plans/stage-2.md");
const RUNS = Number(process.env.RUNS ?? 5);
const SIZES = [{ name: "1080p", w: 1920, h: 1080 }, { name: "card", w: 1200, h: 630 }];
const seedwall = resolve(process.env.SEEDWALL_DIR ?? here("../../Seedwall"));
if (!existsSync(join(seedwall, "src/generators/index.ts"))) throw new Error(`no Seedwall at ${seedwall} (set SEEDWALL_DIR)`);

register();
const require = createRequire(import.meta.url);
const { Resvg } = require("@resvg/resvg-js");
const svgGlue = here("../packages/render/wasm/svg/node/pigment_wasm.js");
if (!existsSync(svgGlue)) throw new Error("the svg WASM build is missing: run scripts/build-wasm.sh");
const wasm = require(svgGlue);

const { GENERATORS } = await import(pathToFileURL(join(seedwall, "src/generators/index.ts")).href);
const { defaultParams, renderWallpaper } = await import(pathToFileURL(join(seedwall, "src/generators/render.ts")).href);
let gens = GENERATORS;
if (process.env.GENERATORS) gens = gens.filter((g) => process.env.GENERATORS.split(",").includes(g.id));

const fontDir = join(seedwall, "public/fonts");
const fontFiles = readdirSync(fontDir).filter((f) => f.endsWith(".ttf")).map((f) => join(fontDir, f));
// Seedwall's rasterize.ts options; `fonts: false` leaves text undrawn (no font to draw it with).
const resvg = (svg, fonts) =>
  new Resvg(svg, {
    font: fonts ? { fontFiles, loadSystemFonts: false, defaultFontFamily: "Inter" } : { loadSystemFonts: false },
    fitTo: { mode: "original" },
    shapeRendering: 2,
    textRendering: 1,
  }).render();

const enc = new TextEncoder();
const timeMs = (fn) => {
  fn();
  const t = [];
  for (let i = 0; i < RUNS; i++) {
    const s = performance.now();
    fn();
    t.push(performance.now() - s);
  }
  return median(t);
};
const bar = (f) => f.psnr >= 45 && f.within2 >= 0.95 && f.within4 >= 0.995 && f.maxErr <= 16;
const fid = (got, want) => {
  const f = fidelity(got, want);
  return { psnr: +f.psnr.toFixed(2), within2: +f.within2.toFixed(5), within4: +f.within4.toFixed(5), maxErr: f.maxErr, bar: bar(f) };
};

let result;
if (args.has("--from-json")) {
  result = JSON.parse(readFileSync(OUT, "utf8"));
} else {
const rows = [];
for (const gen of gens) {
  const params = defaultParams(gen);
  for (const size of SIZES) {
    const svg = renderWallpaper(gen, params, { w: size.w, h: size.h });
    const bytes = enc.encode(svg);
    const row = { id: gen.id, size: size.name, w: size.w, h: size.h, svgBytes: bytes.length, hasText: /<text[\s>]/.test(svg) };
    try {
      const cmds = wasm.svgFlat(bytes, 0, "fast", "speed", false);
      row.warnings = cmds.warnings;
      row.cmdBytes = cmds.bytes.length;
      row.readMs = +timeMs(() => wasm.svgFlat(bytes, 0, "fast", "speed", false)).toFixed(2);
      row.fastMs = +timeMs(() => wasm.svgFlat(bytes, 1, "fast", "speed", false)).toFixed(2);
      row.turboMs = +timeMs(() => wasm.svgFlat(bytes, 1, "turbo", "speed", false)).toFixed(2);
      const fast = wasm.svgFlat(bytes, 2, "fast", "speed", false).bytes;
      const turbo = wasm.svgFlat(bytes, 2, "turbo", "speed", false).bytes;
      const withText = new Uint8Array(resvg(svg, true).pixels);
      const noText = new Uint8Array(resvg(svg, false).pixels);
      row.resvgMs = +timeMs(() => resvg(svg, true).asPng()).toFixed(1);
      row.fast = { vsResvg: fid(fast, withText), vsNoText: fid(fast, noText) };
      row.turbo = { vsResvg: fid(turbo, withText), vsNoText: fid(turbo, noText) };
    } catch (e) {
      row.error = e instanceof Error ? e.message : String(e);
    }
    rows.push(row);
    const f = row.fast;
    console.error(`${gen.id} ${size.name}: ${row.error ?? `fast ${row.fastMs} ms, turbo ${row.turboMs} ms, resvg ${row.resvgMs} ms, PSNR ${f.vsResvg.psnr} / no text ${f.vsNoText.psnr} dB, ${row.warnings.length} warnings`}`);
  }
}

const git = (dir) => { try { return execFileSync("git", ["-C", dir, "rev-parse", "--short", "HEAD"], { encoding: "utf8" }).trim(); } catch { return "unknown"; } };
result = {
  date: new Date().toISOString(),
  machine: `${cpus()[0]?.model ?? "unknown"}, Node ${process.version}`,
  pigment: git(here("..")),
  seedwall: git(seedwall),
  runs: RUNS,
  rows,
};
mkdirSync(here("./out"), { recursive: true });
writeFileSync(OUT, JSON.stringify(result, null, 2) + "\n");

}
const { rows } = result;
// ---------- the table ----------
// The Text column covers the text warnings; the rest in backticks (`<pattern>` would be read as HTML).
const isText = (w) => /^unsupported element [`<]?(text|tspan)[`>]?$/.test(w);
const short = (w) => "`" + w.replace(/^unsupported /, "").replace(/`/g, "") + "`";
const cell = (v) => String(v).replace(/\|/g, "\\|");
const psnr = (v) => (v >= 1000 || v === Infinity ? "exact" : v.toFixed(1));
const md = [];
md.push(`Measured ${result.date.slice(0, 10)} on ${result.machine}; Pigment ${result.pigment}, Seedwall ${result.seedwall}; median of ${result.runs} runs after 1 warm-up. Times are local Node WASM, read + render + PNG ("speed"), not Workers CPU. PSNR is Pigment Fast against resvg with Seedwall's fonts ("all") and against resvg with no fonts ("no text": text drawn by neither side); "bar" is the stage 1 bar on the no-text comparison. Turbo PSNR is in \`bench/out/seedwall.json\`.`);
for (const size of SIZES) {
  md.push("", `**${size.w}x${size.h}**`, "");
  md.push("| Generator | Text | Read ms | Fast ms | Turbo ms | resvg ms | PSNR all | PSNR no text | Bar | Warnings |");
  md.push("|---|---|---|---|---|---|---|---|---|---|");
  for (const r of rows.filter((x) => x.size === size.name)) {
    if (r.error) { md.push(`| ${r.id} | ${r.hasText ? "yes" : ""} | error: ${cell(r.error)} |||||||| `); continue; }
    const warn = r.warnings.filter((w) => !isText(w)).map(short);
    md.push(`| ${r.id} | ${r.hasText ? "yes" : ""} | ${r.readMs} | ${r.fastMs} | ${r.turboMs} | ${r.resvgMs} | ${psnr(r.fast.vsResvg.psnr)} | ${psnr(r.fast.vsNoText.psnr)} | ${r.fast.vsNoText.bar ? "yes" : "no"} | ${cell(warn.join(", "))} |`);
  }
}
const table = md.join("\n");
console.log(table);
if (args.has("--write-plan")) {
  const plan = readFileSync(PLAN, "utf8");
  const a = "<!-- seedwall-bench:start -->", b = "<!-- seedwall-bench:end -->";
  const i = plan.indexOf(a), j = plan.indexOf(b);
  if (i < 0 || j < i) throw new Error(`${PLAN} has no ${a} ... ${b} markers`);
  writeFileSync(PLAN, plan.slice(0, i + a.length) + "\n" + table + "\n" + plan.slice(j));
  console.error(`wrote the table into ${PLAN}`);
}
