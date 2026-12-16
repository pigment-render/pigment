// Cold-call measurement (Task 11 round 22, W3): the first renders in fresh processes, with and
// without `prepare()`. Each run is a new `node --liftoff-only` process (V8's baseline WASM tier,
// the one Cloudflare's Workers appear to run Pigment in) that imports @pigment/render's built
// package (packages/render/dist), optionally calls `prepare`, then renders nebula violet
// 1920x1080 (Turbo, PNG "speed") five times. Prints the medians of the load, of `prepare`, and of
// renders 1 to 5.
//
//   node bench/cold.mjs [--runs N] [--tf]
//
// Modes: none (`await loadPigment()`), prepare (`prepare()`: the built-in warm scene), scene
// (`prepare({ scene })`: the real command buffer, rendered twice by default). `--tf` drops
// `--liftoff-only` (V8's default tiers). Needs `npm run build` in packages/render and
// scripts/build-wasm.sh. Env: SEEDWALL_DIR, as for bench/run.mjs.
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = (p) => fileURLToPath(new URL(p, import.meta.url));
const argv = process.argv.slice(2);

if (argv[0] === "--child") {
  // One fresh process: import, optional prepare, five renders; JSON on stdout.
  const [, mode, file] = argv;
  const cmds = new Uint8Array(readFileSync(file));
  const t0 = performance.now();
  const pkg = await import(pathToFileURL(here("../packages/render/dist/internal.js")).href);
  let api, prep = 0;
  if (mode === "none") api = await pkg.loadPigment();
  else {
    const a = performance.now();
    api = mode === "scene" ? pkg.prepare({ scene: cmds }) : pkg.prepare();
    prep = performance.now() - a;
  }
  const load = performance.now() - t0 - prep;
  const r = [];
  for (let i = 0; i < 5; i++) {
    const a = performance.now();
    api.renderPng(cmds, "turbo", [], "speed", false);
    r.push(performance.now() - a);
  }
  console.log(JSON.stringify({ load, prep, r }));
  process.exit(0);
}

const at = argv.indexOf("--runs");
const RUNS = at >= 0 ? Number(argv[at + 1]) : 15;
const flags = argv.includes("--tf") ? [] : ["--liftoff-only"];

const { register } = await import("tsx/esm/api");
register();
const { PigmentCanvas } = await import("../packages/render/dist/internal.js");
const { loadNebulaScenes } = await import("./scenes/nebula.ts");
const scene = (await loadNebulaScenes())?.scenes.find((s) => s.id === "nebula-violet");
if (!scene) { console.error("nebula violet could not be loaded (see bench/scenes/nebula.ts)"); process.exit(1); }
const c = new PigmentCanvas(1920, 1080);
scene.draw(c);
const dir = mkdtempSync(join(tmpdir(), "pigment-cold-"));
const file = join(dir, "nebula-violet.bin");
writeFileSync(file, c.finish().cmds);

const med = (a) => { const s = [...a].sort((x, y) => x - y); return s.length % 2 ? s[s.length >> 1] : (s[s.length / 2 - 1] + s[s.length / 2]) / 2; };
const f2 = (v) => v.toFixed(2).padStart(6);
console.log(`nebula violet 1920x1080 Turbo PNG "speed": ${RUNS} fresh processes per mode, ${flags.length ? "node --liftoff-only" : "V8 default tiers"}, medians (ms)`);
console.log("mode       load  prepare      r1      r2      r3      r4      r5");
try {
  for (const mode of ["none", "prepare", "scene"]) {
    const runs = [];
    for (let i = 0; i < RUNS; i++) {
      const p = spawnSync(process.execPath, [...flags, fileURLToPath(import.meta.url), "--child", mode, file], { encoding: "utf8" });
      if (p.status) { console.error(p.stderr); process.exit(1); }
      runs.push(JSON.parse(p.stdout));
    }
    const r = [0, 1, 2, 3, 4].map((k) => f2(med(runs.map((x) => x.r[k])))).join("  ");
    console.log(`${mode.padEnd(8)} ${f2(med(runs.map((x) => x.load)))} ${f2(med(runs.map((x) => x.prep)))}  ${r}`);
  }
} finally {
  rmSync(dir, { recursive: true, force: true });
}
