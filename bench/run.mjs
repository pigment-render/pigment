// Pigment's public benchmark. `node bench/run.mjs` writes bench/out/results.json;
// `--check` runs it, then exits non-zero if any engine lacks fidelity numbers or Pigment misses the bar;
// `--validate` only checks an existing results file. `--quick` uses 1 warm-up and 3 runs (never for published numbers).
// Env: SEEDWALL_DIR (the Seedwall checkout whose nebula draw() is used), SCENES (comma list), NO_NATIVE=1.
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { cpus, platform, release, arch } from "node:os";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";
import { register } from "tsx/esm/api";
import { problems, meetsBar } from "./check.mjs";

const args = new Set(process.argv.slice(2));
const here = (p) => fileURLToPath(new URL(p, import.meta.url));
const OUT = here("./out/results.json");
const quick = args.has("--quick");
const WARMUPS = quick ? 1 : 2;
const RUNS = quick ? 3 : 9;
const SIZES = [{ name: "1080p", w: 1920, h: 1080 }, { name: "4K", w: 3840, h: 2160 }];

function validate() {
  let results;
  try { results = JSON.parse(readFileSync(OUT, "utf8")); } catch { /* none yet */ }
  const p = problems(results);
  if (p.length) { console.error(p.join("\n")); return false; }
  console.log(`check passed: ${results.rows.length} rows, every engine has fidelity numbers, Pigment meets the bar`);
  return true;
}

if (args.has("--validate")) process.exit(validate() ? 0 : 1);

// ---------- helpers ----------
const median = (xs) => [...xs].sort((a, b) => a - b)[Math.floor(xs.length / 2)];
function time(fn, dispose = () => {}) {
  let last;
  for (let i = 0; i < WARMUPS; i++) { dispose(last); last = fn(); }
  const t = [];
  for (let i = 0; i < RUNS; i++) { dispose(last); const s = performance.now(); last = fn(); t.push(performance.now() - s); }
  return { ms: median(t), last };
}

/** The stage 1 fidelity bar, as in packages/render/test/helpers.ts: per channel, over the whole image. */
function fidelity(got, want, width) {
  if (got.length !== want.length) throw new Error(`sizes differ: ${got.length} vs ${want.length}`);
  let sq = 0, n2 = 0, n4 = 0, maxErr = 0;
  const pixels = got.length / 4;
  for (let i = 0; i < got.length; i += 4) {
    let worst = 0;
    for (let c = 0; c < 4; c++) { const d = Math.abs(got[i + c] - want[i + c]); sq += d * d; if (d > worst) worst = d; }
    if (worst <= 2) n2++;
    if (worst <= 4) n4++;
    if (worst > maxErr) maxErr = worst;
  }
  const mse = sq / (pixels * 4);
  return { psnr: mse === 0 ? 1000 : 10 * Math.log10((255 * 255) / mse), within2: n2 / pixels, within4: n4 / pixels, maxErr, pixels };
}

const sh = (cmd, a) => { try { return execFileSync(cmd, a, { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] }).trim(); } catch { return "unknown"; } };
const rustPath = `/opt/homebrew/opt/rustup/bin:${process.env.HOME}/.cargo/bin:${process.env.PATH}`;

// ---------- setup ----------
register();
const require = createRequire(import.meta.url);
const { PigmentCanvas, SvgCanvas, loadPigment } = await import("../packages/render/dist/internal.js");
const { Resvg: ResvgNative } = require("@resvg/resvg-js");
const wasmMod = await import("@resvg/resvg-wasm");
await wasmMod.initWasm(readFileSync(require.resolve("@resvg/resvg-wasm/index_bg.wasm")));
const ResvgWasm = wasmMod.Resvg;
const api = await loadPigment();

const { gradient } = await import("./scenes/gradient.ts");
const { ogCard } = await import("./scenes/og-card.ts");
const { noise } = await import("./scenes/noise.ts");
const { loadNebulaScenes } = await import("./scenes/nebula.ts");
const nebula = await loadNebulaScenes();
if (!nebula) console.error("warning: neither the Seedwall worktree nor the contract-check sketch could be loaded; nebula scenes are skipped");
let scenes = [...(nebula?.scenes ?? []), ogCard, noise, gradient];
if (process.env.SCENES) scenes = scenes.filter((s) => process.env.SCENES.split(",").includes(s.id));

const nativeOnly = args.has("--native-only"); // redo only the native rows, keeping the other rows of the existing results.json
let prev;
if (nativeOnly) {
  try { prev = JSON.parse(readFileSync(OUT, "utf8")); } catch { console.error("--native-only needs an existing bench/out/results.json: run `node bench/run.mjs` first"); process.exit(1); }
}
const rows = [];
const add = (row) => { rows.push(row); console.log(`${row.scene} ${row.size} ${row.label}: draw ${row.drawMs.toFixed(1)} ms, ${row.encodes.map((e) => `${e.name} ${e.ms.toFixed(1)} ms ${(e.bytes / 1024).toFixed(0)} KB`).join(", ")}`); };

for (const scene of nativeOnly ? [] : scenes) {
  for (const size of SIZES) {
    const base = { scene: scene.id, size: size.name, width: size.w, height: size.h };
    // The reference: resvg-js on the SvgCanvas SVG. Draw time covers building the SVG and rasterising it.
    const svgOf = () => { const c = new SvgCanvas(size.w, size.h); scene.draw(c); return c.toSvg(); };
    const ref = time(() => { const img = new ResvgNative(svgOf(), { font: { loadSystemFonts: false } }).render(); return img; });
    const refPixels = new Uint8Array(ref.last.pixels);
    const full = fidelity(refPixels, refPixels, size.w);
    const enc = time(() => ref.last.asPng());
    add({ ...base, engine: "resvg-js", label: "resvg-js (native)", drawMs: ref.ms, encodes: [{ name: "default", ms: enc.ms, bytes: enc.last.length }], fidelity: full, fidelityNote: "the reference" });

    // Free the wasm objects after each run so memory does not grow across runs.
    const wasm = time(() => { const r = new ResvgWasm(svgOf(), { font: { loadSystemFonts: false } }); const img = r.render(); r.free(); return img; }, (img) => img?.free());
    const wenc = time(() => wasm.last.asPng());
    const wfid = fidelity(new Uint8Array(wasm.last.pixels), refPixels, size.w);
    wasm.last.free();
    add({ ...base, engine: "resvg-wasm", label: "resvg-wasm", drawMs: wasm.ms, encodes: [{ name: "default", ms: wenc.ms, bytes: wenc.last.length }], fidelity: wfid });

    for (const exact of [false, true]) {
      const draw = time(() => {
        const c = new PigmentCanvas(size.w, size.h);
        scene.draw(c);
        const { cmds, externals } = c.finish();
        if (externals.length) throw new Error(`${scene.id} uses external(); the benchmark scenes must not`);
        return api.render(cmds, exact, []);
      });
      const encodes = ["small", "speed"].map((mode) => {
        const e = time(() => api.encodePng(draw.last, size.w, size.h, false, mode));
        return { name: mode, ms: e.ms, bytes: e.last.length };
      });
      add({ ...base, engine: exact ? "pigment-wasm-exact" : "pigment-wasm-fast", label: exact ? "Pigment WASM Exact" : "Pigment WASM Fast", drawMs: draw.ms, encodes, fidelity: fidelity(draw.last, refPixels, size.w) });
    }
  }
}

// ---------- native Rust (nebula violet 1080p only, from the existing nebula-bench binary) ----------
let native;
if (!process.env.NO_NATIVE && scenes.some((s) => s.id === "nebula-violet")) {
  try {
    // nebula-bench exits 1 when its own speed gate fails; its numbers are still valid, so keep stdout.
    let out;
    try { out = execFileSync("cargo", ["run", "--release", "--bin", "nebula-bench", "-p", "pigment-render"], { cwd: here(".."), env: { ...process.env, PATH: rustPath }, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] }); }
    catch (e) { if (typeof e.stdout === "string" && e.stdout.includes("Fast vs Exact")) out = e.stdout; else throw e; }
    const line = (name) => out.match(new RegExp(`${name}\\s*: draw\\s+([\\d.]+)\\s+encode Small\\s+([\\d.]+) \\((\\d+) KB\\)\\s+Speed\\s+([\\d.]+) \\((\\d+) KB\\)`));
    const fe = out.match(/Fast vs Exact: PSNR ([\d.]+) dB, ([\d.]+)% within ±2, ([\d.]+)% within ±4, max error (\d+)/);
    const f = line("Fast"), e = line("Exact");
    if (!f || !e || !fe) throw new Error("could not read nebula-bench output");
    const mk = (m, engine, label, fid, note) => ({ scene: "nebula-violet", size: "1080p", width: 1920, height: 1080, engine, label, drawMs: +m[1], encodes: [{ name: "small", ms: +m[2], bytes: +m[3] * 1024 }, { name: "speed", ms: +m[4], bytes: +m[5] * 1024 }], fidelity: fid, fidelityNote: note });
    add(mk(f, "pigment-native-fast", "Pigment native Fast", { psnr: +fe[1], within2: +fe[2] / 100, within4: +fe[3] / 100, maxErr: +fe[4], pixels: 1920 * 1080 }, "vs Pigment native Exact on the Rust copy of the scene"));
    add(mk(e, "pigment-native-exact", "Pigment native Exact", null, "not measured"));
    native = out;
  } catch (err) {
    console.error(`native row skipped: ${err.message}`);
  }
}

if (nativeOnly) {
  // Replace the old native rows only after a successful native run; otherwise leave the file untouched.
  if (!rows.length) { console.error("native run failed: bench/out/results.json left untouched"); process.exit(1); }
  const merged = { ...prev, nativeGeneratedAt: new Date().toISOString(), nativeBuild: sh("git", ["rev-parse", "--short", "HEAD"]), rows: [...prev.rows.filter((r) => !r.engine.startsWith("pigment-native")), ...rows.map((r) => ({ ...r, passesBar: null }))] };
  writeFileSync(OUT, JSON.stringify(merged, null, 2));
  console.log(`wrote ${OUT} (native rows only)`);
  process.exit(args.has("--check") ? (validate() ? 0 : 1) : 0);
}

const results = {
  generatedAt: new Date().toISOString(),
  config: { warmups: WARMUPS, runs: RUNS, statistic: "median", quick },
  machine: {
    cpu: sh("sysctl", ["-n", "machdep.cpu.brand_string"]), cores: cpus().length,
    os: `${platform()} ${release()} ${arch()}`, node: process.version, rust: sh("rustc", ["--version"]),
  },
  versions: {
    pigmentRender: JSON.parse(readFileSync(here("../packages/render/package.json"), "utf8")).version,
    pigmentRenderCrate: readFileSync(here("../crates/pigment-render/Cargo.toml"), "utf8").match(/^version = "(.+)"/m)?.[1],
    resvgJs: JSON.parse(readFileSync(here("./node_modules/@resvg/resvg-js/package.json"), "utf8")).version,
    resvgWasm: JSON.parse(readFileSync(here("./node_modules/@resvg/resvg-wasm/package.json"), "utf8")).version,
  },
  bar: { psnr: 45, within2: 0.95, within4: 0.995, maxErr: 16 },
  nebulaSource: nebula?.label ?? "none",
  scenes: scenes.map((s) => ({ id: s.id, title: s.title, source: s.source })),
  rows: rows.map((r) => ({ ...r, passesBar: r.engine.startsWith("pigment-native") || !r.fidelity ? null : meetsBar(r.fidelity) })),
};
mkdirSync(here("./out"), { recursive: true });
writeFileSync(OUT, JSON.stringify(results, null, 2));
console.log(`wrote ${OUT}`);
if (args.has("--check")) process.exit(validate() ? 0 : 1);
