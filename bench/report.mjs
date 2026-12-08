// Writes docs/benchmark.md from bench/out/results.json: one table per scene and size, fidelity beside every time.
// No em or en dashes anywhere in the output.
import { readFileSync, writeFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

const here = (p) => fileURLToPath(new URL(p, import.meta.url));
const r = JSON.parse(readFileSync(here("./out/results.json"), "utf8"));
const ms = (v) => v.toFixed(1);
const kb = (b) => (b >= 1024 * 1024 ? `${(b / 1024 / 1024).toFixed(1)} MB` : `${Math.round(b / 1024)} KB`);
const pct = (v) => `${(v * 100).toFixed(3)}%`;
const db = (v) => (v >= 999 ? "exact" : v.toFixed(2));
const isTurbo = (x) => x.engine === "pigment-wasm-turbo";
const verdict = (row) => (row.engine === "resvg-js" ? "reference" : row.engine === "resvg-wasm" ? "context" : `${row.passesBar ? "pass" : "fail"}${isTurbo(row) ? " (not gated)" : ""}`);
const isNative = (x) => x.engine.startsWith("pigment-native");
// Older results carried an absolute local path in the scene source: show a relative description instead.
const clean = (t) => t.replace(/, from \/\S+ \(src\/generators\/nebula\.ts\)/, " (src/generators/nebula.ts, Seedwall branch pigment-nebula)");

const engineOrder = ["resvg-js", "resvg-wasm", "pigment-wasm-fast", "pigment-wasm-exact", "pigment-wasm-turbo"];
const lines = [];
const w = (s = "") => lines.push(s);

w("# Pigment benchmark");
w();
w("Pigment draws generated images (gradients, blurs, noise, grain) and encodes them as PNG. This page compares it with resvg, the renderer Seedwall uses today, on the same scenes, with how close each result is to the reference printed beside every time. A fast result that looks different does not count.");
w();
w("## How to reproduce");
w();
w("```");
w("bash scripts/build-wasm.sh");
w("(cd packages/render && npm install && npm run build)");
w("(cd bench && npm install)");
w("node bench/run.mjs --check   # runs everything, exits non-zero if the fidelity bar is missed");
w("node bench/report.mjs        # rewrites this page from bench/out/results.json");
w("```");
w();
w("Set `SEEDWALL_DIR` to point the nebula scenes at another Seedwall checkout. The native Rust table needs a Rust toolchain; set `NO_NATIVE=1` to skip it.");
w();
w("## Method");
w();
w(`- Each scene is drawn once through the Canvas contract. resvg gets the SVG from \`SvgCanvas\`; Pigment gets the command buffer from \`PigmentCanvas\`. The same drawing code feeds both.`);
w(`- Timing is the median of ${r.config.runs} runs after ${r.config.warmups} warm-ups, in milliseconds, at 1920x1080 and 3840x2160.`);
w("- Draw time includes building the scene (the SVG string, or the command buffer) and rasterising it. Encode time is PNG encoding of the finished pixels. They are reported separately.");
w("- Fidelity: every engine is compared with resvg-js (native) on the same scene's `SvgCanvas` SVG, over every pixel and channel. The bar is PSNR at least 45 dB, at least 95% of pixels within 2 levels, at least 99.5% within 4 levels, and no pixel off by more than 16. Pigment WASM Fast and Exact must meet all four; rows that miss are marked fail and listed under Known misses. resvg-wasm is shown for context. PSNR is computed over all four RGBA channels; these scenes are opaque, so alpha is always 255 (the same as the test helper in packages/render/test/helpers.ts).");
w("- Pigment encodes two ways. \"small\" compresses harder, \"speed\" encodes faster and writes a much larger file. Both sizes are shown so the trade is visible. Pigment writes an RGB PNG for these opaque images; resvg writes RGBA.");
w("- Fast mode may compute blurred content on a coarser grid. It is meant to stay inside the fidelity bar; rows that miss it are marked fail and listed below. Exact is the reference path.");
w("- Turbo is opt in: Fast plus noise layers (gas, clouds) on the coarse grid. It is not held to Fast's rule that it never does worse than the full resolution path, so its rows are reported with their fidelity and verdict but not gated by `--check`; a caller turns it on only after its own checks against resvg pass.");
w("- sharp from SVG is not included: it rasterises with librsvg, a different reference, and a planning review judged adding it premature.");
w();
w("## Machine");
w();
w(`- CPU: ${r.machine.cpu} (${r.machine.cores} cores)`);
w(`- OS: ${r.machine.os}`);
w(`- Node: ${r.machine.node}`);
w(`- Rust: ${r.machine.rust}`);
w(`- Versions: @pigment/render ${r.versions.pigmentRender}, pigment-render crate ${r.versions.pigmentRenderCrate}, @resvg/resvg-js ${r.versions.resvgJs}, @resvg/resvg-wasm ${r.versions.resvgWasm}`);
w(`- Generated: ${r.generatedAt}`);
if (r.nativeGeneratedAt) w(`- Native Rust rows taken separately: ${r.nativeGeneratedAt}${r.nativeBuild ? ` (repository at ${r.nativeBuild})` : ""}`);
w();
w("## Scene sources");
w();
w(`- Nebula scenes use ${clean(r.nebulaSource)}.`);
for (const s of r.scenes.filter((s) => !s.id.includes("nebula") && s.id !== "milky-way")) w(`- ${s.title}: ${clean(s.source)}`);
w();

for (const scene of r.scenes) {
  w(`## ${scene.title}`);
  w();
  for (const size of ["1080p", "4K"]) {
    const rows = r.rows.filter((x) => x.scene === scene.id && x.size === size && !isNative(x)).sort((a, b) => engineOrder.indexOf(a.engine) - engineOrder.indexOf(b.engine));
    if (!rows.length) continue;
    w(`### ${size} (${rows[0].width}x${rows[0].height})`);
    w();
    w("| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |");
    w("|---|---|---|---|---|---|---|---|---|");
    for (const row of rows) {
      const enc = row.encodes.map((e) => `${e.name === "default" ? "" : `${e.name} `}${ms(e.ms)} (${kb(e.bytes)})`).join("; ");
      const totals = row.encodes.map((e) => `${e.name === "default" ? "" : `${e.name} `}${ms(row.drawMs + e.ms)}`).join("; ");
      const f = row.fidelity;
      w(`| ${row.label} | ${ms(row.drawMs)} | ${enc} | ${totals} | ${db(f.psnr)} | ${pct(f.within2)} | ${pct(f.within4)} | ${f.maxErr} | ${verdict(row)} |`);
    }
    w();
    const ref = rows.find((x) => x.engine === "resvg-js");
    for (const [eng, name] of [["pigment-wasm-fast", "Fast"], ["pigment-wasm-exact", "Exact"], ["pigment-wasm-turbo", "Turbo"]]) {
      const row = rows.find((x) => x.engine === eng);
      if (ref && row && row.drawMs > ref.drawMs) w(`Pigment ${name} is slower than resvg-js here on draw (${ms(row.drawMs)} vs ${ms(ref.drawMs)} ms).`);
      if (ref && row) {
        const best = Math.min(...row.encodes.map((e) => row.drawMs + e.ms));
        if (best > ref.drawMs + ref.encodes[0].ms) w(`Pigment ${name} is slower than resvg-js here on draw plus encode (best ${ms(best)} vs ${ms(ref.drawMs + ref.encodes[0].ms)} ms).`);
      }
    }
    w();
  }
}

const nat = r.rows.filter(isNative);
if (nat.length) {
  w("## Native Rust (a Rust copy of the scene, not comparable to the rows above)");
  w();
  const sep = r.nativeGeneratedAt && r.nativeGeneratedAt !== r.generatedAt ? ` These rows were taken in a separate pass at ${r.nativeGeneratedAt}, not in the run at ${r.generatedAt} that produced the other tables.` : "";
  w(`These rows come from one run of \`cargo run --release --bin nebula-bench\`, which draws its own Rust copy of the nebula violet scene at 1920x1080 (not Seedwall's draw code, not the SvgCanvas SVG) and does its own warm-up and median of 9.${sep} Its fidelity is measured against Pigment native Exact on that Rust scene, not against resvg-js, so there is no bar verdict here.`);
  w();
  w("| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | Fidelity vs Pigment Exact |");
  w("|---|---|---|---|---|");
  for (const row of nat) {
    const enc = row.encodes.map((e) => `${e.name} ${ms(e.ms)} (${kb(e.bytes)})`).join("; ");
    const totals = row.encodes.map((e) => `${e.name} ${ms(row.drawMs + e.ms)}`).join("; ");
    const f = row.engine === "pigment-native-fast" && row.fidelity && row.fidelityNote !== "not measured" ? `PSNR ${db(row.fidelity.psnr)} dB, ${pct(row.fidelity.within2)} within 2, ${pct(row.fidelity.within4)} within 4, max error ${row.fidelity.maxErr}` : "not measured (it is the reference)";
    w(`| ${row.label} | ${ms(row.drawMs)} | ${enc} | ${totals} | ${f} |`);
  }
  w();
}

const fails = r.rows.filter((x) => x.engine.startsWith("pigment-wasm") && !x.passesBar);
const turboFails = fails.filter(isTurbo);
w("## Known misses");
w();
if (!fails.length) w("Every Pigment WASM row meets the bar, Turbo included.");
else { w(`Pigment WASM rows that miss the bar${turboFails.length ? " (Turbo rows are reported, not gated)" : ""}. The native table has no verdicts, so it is not part of this list.`); w(); }
for (const x of fails) w(`- ${x.label}, ${x.scene} ${x.size}: PSNR ${db(x.fidelity.psnr)} dB, ${pct(x.fidelity.within2)} within 2, ${pct(x.fidelity.within4)} within 4, max error ${x.fidelity.maxErr} (the limit is 16). This row is marked fail in its table.`);
w();
w("## Reading the numbers");
w();
w("- Numbers depend on the machine. Rerun on yours before quoting them.");
w();

const text = lines.join("\n");
if (/[–—]/.test(text)) throw new Error("report contains an en or em dash");
writeFileSync(here("../docs/benchmark.md"), text);
console.log("wrote docs/benchmark.md");
