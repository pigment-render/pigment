// Cold-call measurement (Task 11 round 22, W3): the first renders in fresh processes, with and
// without `prepare()`. Each run is a new `node --liftoff-only` process (V8's baseline WASM tier,
// the one Cloudflare's Workers appear to run Pigment in) that imports @pigment/render's built
// package (packages/render/dist), loads the Node build, optionally warms it with `prepare`, then
// renders nebula violet 1920x1080 (Turbo, PNG "speed") five times. Prints medians per mode:
//
//   import  importing dist/internal.js (the same module graph in every mode)
//   inst    loading the build: `await loadPigment()` (none) or `prepare({ scene: empty, times: 0 })`
//           (the others: prepare's synchronous load without a render); both instantiate the Node build
//   warm    the warm-up alone: `prepare()` (built-in scene) or `prepare({ scene })` (0 for none)
//   r1..r5  renders 1 to 5
//   first   inst + warm + r1: from loading to the first PNG
//
//   node bench/cold.mjs [--runs N] [--tf]
//
// Modes: none, prepare (`prepare()`: the built-in warm scene), scene (`prepare({ scene })`: the
// real command buffer, rendered twice by default). The modes are interleaved: process i runs the
// modes in an order rotated by i, so drift over the run (heat, other load) spreads over all three.
// `--runs` (default 15) is per mode; `--tf` drops `--liftoff-only` (V8's default tiers). Any child
// that exits non-zero, by a signal, or does not start fails the run (exit code 1, after cleanup).
// Needs `npm run build` in packages/render and scripts/build-wasm.sh. Env: SEEDWALL_DIR, as for
// bench/run.mjs.
import { spawnSync } from "node:child_process";
import { readFileSync, writeFileSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = (p) => fileURLToPath(new URL(p, import.meta.url));
const argv = process.argv.slice(2);
const MODES = ["none", "prepare", "scene"];

if (argv[0] === "--child") {
  // One fresh process: import, load, optional warm-up, five renders; JSON on stdout.
  const [, mode, file] = argv;
  if (!MODES.includes(mode)) throw new Error(`unknown mode ${mode}`);
  const cmds = new Uint8Array(readFileSync(file));
  const t0 = performance.now();
  const pkg = await import(pathToFileURL(here("../packages/render/dist/internal.js")).href);
  const t1 = performance.now();
  if (mode === "none") await pkg.loadPigment();
  else pkg.prepare({ scene: new Uint8Array(0), times: 0 });
  const t2 = performance.now();
  if (mode === "prepare") pkg.prepare();
  else if (mode === "scene") pkg.prepare({ scene: cmds });
  const t3 = performance.now();
  const api = await pkg.loadPigment();
  const r = [];
  for (let i = 0; i < 5; i++) {
    const a = performance.now();
    api.renderPng(cmds, "turbo", [], "speed", false);
    r.push(performance.now() - a);
  }
  console.log(JSON.stringify({ imp: t1 - t0, inst: t2 - t1, warm: t3 - t2, r }));
} else {
  await main();
}

function usage(msg) {
  console.error(`${msg}\nusage: node bench/cold.mjs [--runs N] [--tf]   (N a whole number, 1 to 1000)`);
  process.exit(2);
}

async function main() {
  let runs = 15;
  let tf = false;
  for (let i = 0; i < argv.length; i++) {
    if (argv[i] === "--tf") tf = true;
    else if (argv[i] === "--runs") {
      const v = argv[++i];
      if (v === undefined || !/^\d+$/.test(v) || +v < 1 || +v > 1000) usage(`--runs needs a whole number from 1 to 1000, got ${v ?? "nothing"}`);
      runs = +v;
    } else usage(`unknown argument ${argv[i]}`);
  }
  const flags = tf ? [] : ["--liftoff-only"];

  const { register } = await import("tsx/esm/api");
  register();
  const { PigmentCanvas } = await import("../packages/render/dist/internal.js");
  const { loadNebulaScenes } = await import("./scenes/nebula.ts");
  const scene = (await loadNebulaScenes())?.scenes.find((s) => s.id === "nebula-violet");
  if (!scene) {
    console.error("nebula violet could not be loaded (see bench/scenes/nebula.ts)");
    process.exitCode = 1;
    return;
  }
  const c = new PigmentCanvas(1920, 1080);
  scene.draw(c);
  const cmds = c.finish().cmds;

  const dir = mkdtempSync(join(tmpdir(), "pigment-cold-"));
  const results = Object.fromEntries(MODES.map((m) => [m, []]));
  const failures = [];
  try {
    const file = join(dir, "nebula-violet.bin");
    writeFileSync(file, cmds);
    for (let i = 0; i < runs && failures.length === 0; i++) {
      for (let k = 0; k < MODES.length; k++) {
        const mode = MODES[(i + k) % MODES.length];
        const p = spawnSync(process.execPath, [...flags, fileURLToPath(import.meta.url), "--child", mode, file], { encoding: "utf8" });
        if (p.error || p.status !== 0 || p.signal) {
          failures.push(`${mode} run ${i + 1}: ${p.error ? p.error.message : p.signal ? `killed by ${p.signal}` : `exit ${p.status}`}\n${p.stderr ?? ""}`);
          break;
        }
        results[mode].push(JSON.parse(p.stdout));
      }
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
  if (failures.length) {
    console.error(failures.join("\n"));
    process.exitCode = 1;
    return;
  }

  const med = (a) => { const s = [...a].sort((x, y) => x - y); return s.length % 2 ? s[s.length >> 1] : (s[s.length / 2 - 1] + s[s.length / 2]) / 2; };
  const f2 = (v) => v.toFixed(2).padStart(7);
  console.log(`nebula violet 1920x1080 Turbo PNG "speed": ${runs} fresh processes per mode, interleaved, ${tf ? "V8 default tiers" : "node --liftoff-only"}, medians (ms)`);
  console.log(`mode    ${["import", "inst", "warm", "r1", "r2", "r3", "r4", "r5", "first"].map((h) => h.padStart(7)).join(" ")}`);
  for (const mode of MODES) {
    const x = results[mode];
    const cols = [
      x.map((o) => o.imp), x.map((o) => o.inst), x.map((o) => o.warm),
      ...[0, 1, 2, 3, 4].map((k) => x.map((o) => o.r[k])),
      x.map((o) => o.inst + o.warm + o.r[0]),
    ];
    console.log(`${mode.padEnd(7)} ${cols.map((v) => f2(med(v))).join(" ")}`);
  }
}
