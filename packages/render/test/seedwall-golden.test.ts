// The golden test (stage 2): every Seedwall generator's default SVG at 1920x1080, rendered by
// `@pigment/render/svg` in Fast and Turbo, against resvg as Seedwall's server ran it (resvg-js
// with Seedwall's fonts: src/lib/server/rasterize.ts; Pigment with the same fonts given to
// `registerFont`, in the same order), and against resvg with no fonts (Pigment with none either:
// text drawn by neither side, so what remains is the reader and the renderer). Each comparison is
// held to the stage 1 bar.
//
// It is a ratchet over seedwall-golden.json, which records which generator meets the bar in each
// comparison: a generator that met it and no longer does fails the test (a regression), and one
// that now meets it but is recorded as not fails too, until the file is updated, so the file
// always says exactly where Pigment stands. Every generator must convert and render without an
// error. Re-record after a deliberate change:
//   UPDATE_GOLDEN=1 npx vitest run test/seedwall-golden.test.ts
//
// Seedwall comes from SEEDWALL_DIR (default: ../Seedwall beside this repo, at the commit the file
// records; CI checks that commit out). Without it the test is skipped locally and fails in CI.
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { Resvg } from "@resvg/resvg-js";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import type { PigmentApi } from "../src/load";
import { loadSvg, registerFontWith, renderSvgWith } from "../src/svg";
import { fidelity, meetsBar, requireWasm, showFidelity } from "./helpers";

type Verdict = { full: boolean; noText: boolean };
interface Golden { seedwall: string; size: string; generators: Record<string, { fast: Verdict; turbo: Verdict }> }

const GOLDEN = fileURLToPath(new URL("./seedwall-golden.json", import.meta.url));
const update = process.env.UPDATE_GOLDEN === "1";
const seedwall = resolve(process.env.SEEDWALL_DIR ?? fileURLToPath(new URL("../../../../Seedwall", import.meta.url)));
const has = existsSync(join(seedwall, "src/generators/index.ts"));
if (!has && process.env.CI) throw new Error(`the golden test needs Seedwall at ${seedwall} (SEEDWALL_DIR)`);
const W = 1920, H = 1080;

type Gen = { id: string };
let gens: Gen[] = [];
let svgOf: (g: Gen) => string;
let api: PigmentApi;
let fontFiles: string[];
const got: Golden["generators"] = {};
const notes: string[] = [];

const resvg = (svg: string, fonts: boolean): Uint8Array =>
  new Uint8Array(
    new Resvg(svg, {
      font: fonts ? { fontFiles, loadSystemFonts: false, defaultFontFamily: "Inter" } : { loadSystemFonts: false },
      fitTo: { mode: "original" },
      shapeRendering: 2,
      textRendering: 1,
    }).render().pixels,
  );

describe.skipIf(!has)("Seedwall golden images, 1920x1080", () => {
  beforeAll(async () => {
    requireWasm();
    api = await loadSvg();
    const { GENERATORS } = (await import(pathToFileURL(join(seedwall, "src/generators/index.ts")).href)) as { GENERATORS: Gen[] };
    const { defaultParams, renderWallpaper } = (await import(pathToFileURL(join(seedwall, "src/generators/render.ts")).href)) as {
      defaultParams(g: Gen): Record<string, unknown>;
      renderWallpaper(g: Gen, p: Record<string, unknown>, s: { w: number; h: number }): string;
    };
    gens = GENERATORS;
    svgOf = (g) => renderWallpaper(g, defaultParams(g), { w: W, h: H });
    const dir = join(seedwall, "public/fonts");
    fontFiles = readdirSync(dir).filter((f) => f.endsWith(".ttf")).map((f) => join(dir, f));
  });

  it("covers all 37 generators", () => {
    expect(gens.length).toBe(37);
  });

  it("renders every generator and compares it with resvg", () => {
    // With the fonts, then without (the instance keeps fonts until fontsClear).
    for (const withFonts of [true, false]) {
      api.fontsClear();
      if (withFonts) for (const f of fontFiles) registerFontWith(api, readFileSync(f));
      for (const g of gens) {
        const svg = svgOf(g);
        const want = resvg(svg, withFonts);
        const v = (got[g.id] ??= { fast: { full: false, noText: false }, turbo: { full: false, noText: false } });
        for (const quality of ["fast", "turbo"] as const) {
          const r = renderSvgWith(api, svg, { quality, output: "rgba" });
          expect([r.width, r.height], g.id).toEqual([W, H]);
          const f = fidelity(r.bytes, want, W);
          v[quality][withFonts ? "full" : "noText"] = meetsBar(f);
          if (!meetsBar(f)) notes.push(`${g.id} ${quality} (${withFonts ? "with" : "no"} text): ${showFidelity(f)}`);
        }
      }
    }
    api.fontsClear();
  }, 600_000);

  it("matches seedwall-golden.json (no regressions, improvements recorded)", () => {
    const sha = (() => {
      try {
        return execFileSync("git", ["-C", seedwall, "rev-parse", "--short", "HEAD"], { encoding: "utf8" }).trim();
      } catch {
        return "unknown";
      }
    })();
    const now: Golden = { seedwall: sha, size: `${W}x${H}`, generators: got };
    if (update) {
      writeFileSync(GOLDEN, JSON.stringify(now, null, 2) + "\n");
      if (process.env.GOLDEN_NOTES) console.log(notes.join("\n"));
      return;
    }
    const want = JSON.parse(readFileSync(GOLDEN, "utf8")) as Golden;
    const regressions: string[] = [], improvements: string[] = [];
    for (const [id, v] of Object.entries(got))
      for (const q of ["fast", "turbo"] as const)
        for (const k of ["full", "noText"] as const) {
          const was = want.generators[id]?.[q]?.[k];
          if (was === true && !v[q][k]) regressions.push(`${id} ${q} ${k}`);
          if (was !== true && v[q][k]) improvements.push(`${id} ${q} ${k}`);
        }
    expect(regressions, `now below the bar:\n${notes.join("\n")}`).toEqual([]);
    expect(improvements, "now meets the bar: re-record with UPDATE_GOLDEN=1").toEqual([]);
  });

  afterAll(() => {
    const count = (q: "fast" | "turbo", k: keyof Verdict) => Object.values(got).filter((v) => v[q][k]).length;
    if (Object.keys(got).length)
      console.log(`golden: Fast meets the bar on ${count("fast", "full")}/37 with text and ${count("fast", "noText")}/37 without; Turbo ${count("turbo", "full")}/37 and ${count("turbo", "noText")}/37`);
  });
});
