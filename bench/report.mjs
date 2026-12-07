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
const verdict = (row) => (row.engine === "resvg-js" ? "reference" : row.passesBar ? "pass" : "fail");

const engineOrder = ["resvg-js", "resvg-wasm", "pigment-wasm-fast", "pigment-wasm-exact", "pigment-native-fast", "pigment-native-exact"];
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
w("Set `SEEDWALL_DIR` to point the nebula scenes at another Seedwall checkout. The native Rust row needs a Rust toolchain; set `NO_NATIVE=1` to skip it.");
w();
w("## Method");
w();
w(`- Each scene is drawn once through the Canvas contract. resvg gets the SVG from \`SvgCanvas\`; Pigment gets the command buffer from \`PigmentCanvas\`. The same drawing code feeds both.`);
w(`- Timing is the median of ${r.config.runs} runs after ${r.config.warmups} warm-ups, in milliseconds, at 1920x1080 and 3840x2160.`);
w("- Draw time includes building the scene (the SVG string, or the command buffer) and rasterising it. Encode time is PNG encoding of the finished pixels. They are reported separately.");
w("- Fidelity: every engine is compared with resvg-js (native) on the same scene's `SvgCanvas` SVG, over every pixel and channel. The bar is PSNR at least 45 dB, at least 95% of pixels within 2 levels, at least 99.5% within 4 levels, and no pixel off by more than 16. Pigment must meet all four. resvg-wasm is shown for context.");
w("- Pigment encodes two ways. \"small\" compresses harder, \"speed\" encodes faster and writes a much larger file. Both sizes are shown so the trade is visible. Pigment writes an RGB PNG for these opaque images; resvg writes RGBA.");
w("- Fast mode may compute blurred content on a coarser grid, inside the fidelity bar. Exact is the reference path.");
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
w();
w("## Scene sources");
w();
w(`- Nebula scenes use ${r.nebulaSource}.`);
for (const s of r.scenes.filter((s) => !s.id.includes("nebula") && s.id !== "milky-way")) w(`- ${s.title}: ${s.source}`);
w();

for (const scene of r.scenes) {
  w(`## ${scene.title}`);
  w();
  for (const size of ["1080p", "4K"]) {
    const rows = r.rows.filter((x) => x.scene === scene.id && x.size === size).sort((a, b) => engineOrder.indexOf(a.engine) - engineOrder.indexOf(b.engine));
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
    const notes = rows.filter((x) => x.fidelityNote && x.engine !== "resvg-js");
    for (const n of notes) w(`${n.label}: fidelity is ${n.fidelityNote}.`);
    if (notes.length) w();
  }
}

const fails = r.rows.filter((x) => x.engine.startsWith("pigment-wasm") && !x.passesBar);
w("## Fidelity misses");
w();
if (!fails.length) w("Every Pigment WASM row meets the bar.");
for (const x of fails) w(`- ${x.label}, ${x.scene} ${x.size}: PSNR ${db(x.fidelity.psnr)} dB, ${pct(x.fidelity.within2)} within 2, ${pct(x.fidelity.within4)} within 4, max error ${x.fidelity.maxErr} (the limit is 16). This is a real miss, not hidden, and it is the first thing tuning must fix.`);
w();
w("## Reading the numbers");
w();
w("- Where Pigment is slower than resvg on a scene, the table says so. The tuning work in stage 1 aims at the nebula and the other blur and noise heavy scenes, not the plain gradient.");
w("- The native Rust rows come from `cargo run --release --bin nebula-bench`, which draws its own Rust copy of the nebula violet scene at 1080p. Its Fast fidelity is Fast against Exact on that scene; its Exact row reuses the WASM Exact fidelity because it is the same Rust code.");
w("- Numbers depend on the machine. Rerun on yours before quoting them.");
w();

const text = lines.join("\n");
if (/[–—]/.test(text)) throw new Error("report contains an en or em dash");
writeFileSync(here("../docs/benchmark.md"), text);
console.log("wrote docs/benchmark.md");
