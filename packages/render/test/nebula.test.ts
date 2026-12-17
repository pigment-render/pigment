// renderNebula against Seedwall's own nebula: the command buffer WASM builds
// (crates/pigment-render/src/nebula) must be byte for byte the one Seedwall's `nebula.draw` writes
// through PigmentCanvas, and the externals (the text markup and its bounds) the same, for every
// preset, random params and seeds, every size class and crops. Then the PNGs, the errors, and
// Node's own Math against the hashes the Rust port is pinned to.
//
// The nebula is its own entry (`@pigment/render/nebula`) with its own build (wasm/nebula/); the
// root entry must not reach it, which is checked here too.
//
// Seedwall's draw comes from SEEDWALL_DIR (default: ../seedwall-pigment-nebula next to the
// pigment checkout, as cmd-bytes.test.ts); without it the comparisons are skipped.
import { existsSync, readFileSync } from "node:fs";
import { arch } from "node:os";
import { resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { beforeAll, describe, expect, it } from "vitest";
import type { Canvas } from "../src/canvas";
import type { PigmentApi } from "../src/load";
import { loadNebula, nebulaScene, renderNebula, renderNebulaWith, type NebulaScene } from "../src/nebula";
import { nebulaMathProbe } from "../src/nebula-probe";
import { PigmentCanvas } from "../src/pigment-canvas";
import { renderToPng } from "../src/index";
import { decodePng, requireWasm, resvgExternal } from "./helpers";

type Params = Record<string, string | number | boolean>;
type Gen = { params: Record<string, { default: unknown }>; presets: { id: string; params: Params }[]; draw: (p: Params, size: { w: number; h: number }, rng: () => number, c: Canvas) => void };

const seedwallDir = resolve(process.env.SEEDWALL_DIR ?? fileURLToPath(new URL("../../../../seedwall-pigment-nebula", import.meta.url)));
const hasSeedwall = existsSync(`${seedwallDir}/src/generators/nebula.ts`);

let api: PigmentApi;
let gen: Gen;
let createRng: (seed: number) => () => number;

beforeAll(async () => {
  requireWasm();
  api = await loadNebula();
  if (!hasSeedwall) return;
  gen = ((await import(pathToFileURL(`${seedwallDir}/src/generators/nebula.ts`).href)) as { nebula: Gen }).nebula;
  createRng = ((await import(pathToFileURL(`${seedwallDir}/src/generators/shared/rng.ts`).href)) as { createRng: typeof createRng }).createRng;
});

const PRESETS = ["violet", "veil", "ember", "milky-way", "oled-quote"];

interface Case {
  preset?: string;
  params?: Params;
  seed?: number;
  width: number;
  height: number;
  crop?: { x: number; y: number; width: number; height: number };
}

/** Seedwall's draw through PigmentCanvas: the defaults, the preset, the params, the seed (as Seedwall's render resolves them). */
function seedwallScene(k: Case): NebulaScene {
  const p: Params = Object.fromEntries(Object.entries(gen.params).map(([key, d]) => [key, d.default as Params[string]]));
  if (k.preset) Object.assign(p, gen.presets.find((x) => x.id === k.preset)!.params);
  Object.assign(p, k.params ?? {});
  if (k.seed !== undefined) p.seed = k.seed;
  const c = k.crop ? new PigmentCanvas(k.crop.width, k.crop.height, { x: k.crop.x, y: k.crop.y }) : new PigmentCanvas(k.width, k.height);
  gen.draw(p, { w: k.width, h: k.height }, createRng(p.seed as number), c);
  return c.finish();
}

const name = (k: Case) => `${k.preset ?? "defaults"} ${k.width}x${k.height}${k.crop ? ` crop ${JSON.stringify(k.crop)}` : ""}${k.seed !== undefined ? ` seed ${k.seed}` : ""}${k.params ? ` ${JSON.stringify(k.params)}` : ""}`;

function same(k: Case): void {
  const want = seedwallScene(k);
  const got = nebulaScene(api, k);
  const label = name(k);
  if (Buffer.compare(Buffer.from(got.cmds), Buffer.from(want.cmds)) !== 0) {
    const a = got.cmds, b = want.cmds;
    let i = 0;
    while (i < Math.min(a.length, b.length) && a[i] === b[i]) i++;
    expect.fail(`${label}: command bytes differ at ${i} of ${b.length} (WASM ${a.length} bytes)`);
  }
  expect(got.externals, label).toEqual(want.externals);
}

// ---------- random params, from a fixed mulberry32 stream ----------

function mulberry32(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const LINES = ["Look *further*.", "", "Stay *curious*", "a & b <c> \"d\" 'e'", "**", "*", "*a*b*c*", "  spaced   out  ", "नमस्ते *दुनिया*", "क्षत्रिय ज्ञान श्री", "emoji 😀 and ü", "x".repeat(80), "Tab\there", "W".repeat(40)];
const PARAS = ["", "One short line.", "A longer paragraph that wraps over a few lines when the column is narrow enough to need it, again and again.", "first\nsecond\n\nfourth", "trailing\n", "  ", "हिंदी में एक वाक्य जो लंबा है और लपेटा जाता है।", "a b c﻿d"];
const SIZES: [number, number][] = [[1, 1], [2, 3], [17, 9], [3, 7], [640, 480], [1179, 2556], [1920, 1080], [1080, 1920], [2560, 1440], [800, 800]];

function randomCase(i: number): Case {
  const r = mulberry32(9000 + i);
  const pick = <T,>(xs: readonly T[]): T => xs[Math.floor(r() * xs.length)]!;
  const hex = () => {
    const d = "0123456789abcdefABCDEF";
    const n = r() < 0.2 ? 3 : 6;
    return `#${Array.from({ length: n }, () => pick([...d])).join("")}`;
  };
  // Mostly random in range, sometimes an end of the range.
  const num = (min: number, max: number) => (r() < 0.15 ? pick([min, max]) : min + r() * (max - min));
  const params: Params = {
    bg: hex(), c1: hex(), c2: hex(), c3: hex(), star: hex(),
    shape: pick(["cloud", "band", "drift"]),
    clouds: num(0, 1), scale: num(0.5, 2.5), dust: r() < 0.6, core: r() < 0.6,
    stars: num(0, 3), grain: num(0, 0.3),
    "background.trueBlack": r() < 0.3,
    "text.none": r() < 0.4,
    "text.line1": pick(LINES), "text.line2": pick(LINES), "text.paragraph": pick(PARAS),
    "text.position": pick(["center", "upper", "lower", "top-left", "top-right", "bottom-left", "bottom-right"]),
    "text.font": pick(["serif", "sans", "mono", "grotesk", "display", "hindi"]),
    "text.size": num(1.5, 16), "text.color": hex(),
    "text.safeArea": pick(["off", "clock", "clock-bottom"]),
  };
  // Only some params given: the rest come from the preset.
  for (const k of Object.keys(params)) if (r() < 0.25) delete params[k];
  const seed = pick([Math.floor(r() * 1e6), r() * 1e9 - 5e8, -Math.floor(r() * 1e4), 2 ** 32 + 5, 0, r() * 100]);
  const [width, height] = pick(SIZES);
  const k: Case = { preset: r() < 0.7 ? pick(PRESETS) : undefined, params, seed, width, height };
  if (r() < 0.2) {
    const cw = 1 + Math.floor(r() * width), ch = 1 + Math.floor(r() * height);
    k.crop = { x: Math.floor(r() * (width - cw + 1)), y: Math.floor(r() * (height - ch + 1)), width: cw, height: ch };
  }
  return k;
}

describe.runIf(hasSeedwall)("renderNebula builds Seedwall's command buffer, byte for byte", () => {
  it("violet 1920x1080", () => same({ preset: "violet", width: 1920, height: 1080 }));
  for (const preset of PRESETS)
    it(`${preset} at every size class`, () => {
      for (const [width, height] of [[1920, 1080], [3840, 2160], [1179, 2556], [1, 1], [3, 7], [641, 359], [2, 2]] as const) same({ preset, width, height });
    });
  it("the schema defaults (no preset) and seeds over a preset", () => {
    same({ width: 1920, height: 1080 });
    for (const seed of [0, 1, 7.9, -1, -7.5, 2 ** 31, 2 ** 32 - 1, 2 ** 32 + 3, 2 ** 40 + 0.5, 123456789]) same({ preset: "ember", seed, width: 480, height: 320 });
  });
  it("crops (output pixels, view in scene coordinates)", () => {
    same({ preset: "violet", width: 1920, height: 1080, crop: { x: 0, y: 0, width: 960, height: 540 } });
    same({ preset: "oled-quote", width: 1920, height: 1080, crop: { x: 480, y: 600, width: 960, height: 300 } });
    same({ preset: "oled-quote", width: 1179, height: 2556, crop: { x: 0, y: 2000, width: 1179, height: 556 } });
    same({ preset: "milky-way", width: 1920, height: 1080, crop: { x: 1.5, y: -2.25, width: 100, height: 50 } });
    same({ preset: "oled-quote", width: 1920, height: 1080, crop: { x: 3000, y: 3000, width: 10, height: 10 } });
  });
  it("text, fonts, positions and safe areas", () => {
    for (const font of ["serif", "sans", "mono", "grotesk", "display", "hindi"])
      for (const pos of ["center", "upper", "lower", "top-left", "top-right", "bottom-left", "bottom-right"])
        same({
          preset: "oled-quote",
          width: 1179,
          height: 2556,
          params: { "text.font": font, "text.position": pos, "text.line2": "नमस्ते *दुनिया* & <b>", "text.paragraph": "A paragraph under the quote that wraps.\nAnd a second one.", "text.safeArea": pos.length % 3 ? "clock" : "clock-bottom" },
        });
    same({ preset: "violet", width: 1920, height: 1080, params: { "text.none": false, "text.line1": "", "text.line2": "", "text.paragraph": "Only a paragraph." } });
    same({ preset: "violet", width: 1920, height: 1080, params: { "text.none": false, "text.line1": " ", "text.line2": "", "text.paragraph": "" } });
    same({ preset: "violet", width: 1920, height: 1080, params: { "text.none": false, "text.size": 16, "text.line1": "W".repeat(80) } });
    same({ preset: "violet", width: 1920, height: 1080, params: { "text.safeArea": "clock-bottom" } });
  });
  it("degenerate scenes: everything off", () => {
    same({ preset: "violet", width: 64, height: 48, params: { clouds: 0, stars: 0, grain: 0, core: false, dust: false } });
    same({ preset: "violet", width: 64, height: 48, params: { clouds: 0, stars: 0, "background.trueBlack": true } });
    same({ preset: "milky-way", width: 1, height: 1, params: { clouds: 1, stars: 3, scale: 2.5 } });
  });
  it("extreme aspect ratios: the edge of the cost limit builds Seedwall's bytes, one pixel past it is an error", () => {
    // The largest n for an n x 1 (or 1 x n) scene that builds, by bisection (the cost grows with n).
    const edge = (k: Omit<Case, "width" | "height">, portrait: boolean) => {
      const at = (n: number): Case => ({ ...k, width: portrait ? 1 : n, height: portrait ? n : 1 });
      const ok = (n: number) => {
        try {
          nebulaScene(api, at(n));
          return true;
        } catch (e) {
          expect(String(e)).toMatch(/over the limit/);
          return false;
        }
      };
      let lo = 1, hi = 8192;
      expect(ok(hi)).toBe(false);
      while (hi - lo > 1) {
        const mid = (lo + hi) >> 1;
        if (ok(mid)) lo = mid;
        else hi = mid;
      }
      same(at(lo));
      expect(ok(lo + 1)).toBe(false);
      return lo;
    };
    for (const portrait of [false, true]) {
      // Stars and dust: about 1000 n at 1x stars.
      expect(edge({ preset: "violet", params: { stars: 1 } }, portrait)).toBeGreaterThan(150);
      // Gas blobs only (no stars), small clouds: the blobs reach the limit.
      expect(edge({ preset: "veil", params: { stars: 0, scale: 0.5 } }, portrait)).toBeGreaterThan(200);
    }
  });
  // NEBULA_CASES=2000 for a longer sweep.
  const n = Number(process.env.NEBULA_CASES ?? 60);
  it(`${n} random params, seeds and sizes`, () => {
    for (let i = 0; i < n; i++) same(randomCase(i));
  });
});

describe.runIf(hasSeedwall)("renderNebula renders the same pixels as renderToPng", () => {
  const ext = resvgExternal();
  for (const [preset, quality] of [["violet", "turbo"], ["oled-quote", "turbo"], ["milky-way", "exact"], ["veil", "fast"]] as const)
    it(`${preset} 960x540 ${quality}`, async () => {
      const draw = (c: Canvas) => {
        const p: Params = Object.fromEntries(Object.entries(gen.params).map(([key, d]) => [key, d.default as Params[string]]));
        Object.assign(p, gen.presets.find((x) => x.id === preset)!.params);
        gen.draw(p, { w: c.width, h: c.height }, createRng(p.seed as number), c);
      };
      const want = await renderToPng(draw, { width: 960, height: 540 }, { quality, encode: "speed", rasterizeExternal: ext });
      const got = await renderNebula({ preset, width: 960, height: 540, quality, rasterizeExternal: ext });
      expect(Buffer.compare(Buffer.from(got), Buffer.from(want))).toBe(0);
    });
  it("RGBA, alpha and a crop", async () => {
    const crop = { x: 100, y: 50, width: 300, height: 200 };
    const k: Case = { preset: "ember", width: 960, height: 540, crop };
    const { cmds } = seedwallScene(k);
    const want = api.render(cmds, "fast", []);
    const got = await renderNebulaWith(api, { ...k, quality: "fast", output: "rgba" });
    expect(got.length).toBe(300 * 200 * 4);
    expect(Buffer.compare(Buffer.from(got), Buffer.from(want))).toBe(0);
    const png = decodePng(await renderNebulaWith(api, { ...k, quality: "fast", alpha: true }));
    expect([png.width, png.height, png.colorType]).toEqual([300, 200, 6]);
    expect(decodePng(await renderNebulaWith(api, { ...k, quality: "fast" })).colorType).toBe(2);
  });
});

describe.runIf(hasSeedwall)("the nebula's params follow Seedwall's live schema", () => {
  it("every key, every range's ends (and just past them), every option, every text length", () => {
    const ok = (params: Params) => nebulaScene(api, { width: 8, height: 8, params });
    const bad = (params: Params) => expect(() => ok(params), JSON.stringify(params)).toThrow(/nebula/);
    const defs = gen.params as Record<string, { kind: string; min?: number; max?: number; maxLength?: number; options?: (string | { value: string })[]; default: unknown }>;
    for (const [key, d] of Object.entries(defs)) {
      ok({ [key]: d.default as Params[string] });
      if (d.kind === "range") {
        const [min, max] = [d.min!, d.max!];
        ok({ [key]: min });
        ok({ [key]: max });
        const step = (v: number) => Math.max(Math.abs(v), 1) * 1e-12;
        bad({ [key]: min - step(min) });
        bad({ [key]: max + step(max) });
      } else if (d.kind === "select") {
        for (const o of d.options!) ok({ [key]: typeof o === "string" ? o : o.value });
        bad({ [key]: "not-an-option" });
      } else if (d.kind === "text") {
        const n = d.maxLength ?? 400;
        ok({ [key]: "x".repeat(n) });
        bad({ [key]: "x".repeat(n + 1) });
      } else if (d.kind === "color") {
        ok({ [key]: "#a1B2c3" });
        bad({ [key]: "a1b2c3" });
      } else if (d.kind === "toggle") {
        ok({ [key]: true });
        bad({ [key]: 1 });
      }
    }
    bad({ "not.a.param": 1 });
  });
});

describe("renderNebula", () => {
  it("renders every preset, 1x1 and a phone, without Seedwall", async () => {
    for (const preset of PRESETS.slice(0, 4)) expect(decodePng(await renderNebulaWith(api, { preset, width: 1, height: 1 })).width).toBe(1);
    const phone = decodePng(await renderNebulaWith(api, { preset: "veil", width: 1179, height: 2556 }));
    expect([phone.width, phone.height]).toEqual([1179, 2556]);
  });
  it("loads its own build: the default build has no nebula", async () => {
    const { loadPigment } = await import("../src/load");
    const plain = await loadPigment();
    expect(plain).not.toBe(api);
    expect(() => plain.nebula(new Uint8Array(0), new Uint8Array(0), [1, 1, 0, 0, 1, 1], 1, "fast", "speed", false)).toThrow(/no nebula/);
    // The web nebula build from a Module (as a Worker passes it) gives the same bytes.
    const bytes = readFileSync(new URL("../wasm/nebula/web/pigment_wasm_bg.wasm", import.meta.url));
    const web = await loadNebula({ module: new WebAssembly.Module(bytes) });
    const k = { preset: "ember", width: 64, height: 36 };
    expect(Buffer.compare(Buffer.from(await renderNebulaWith(web, k)), Buffer.from(await renderNebulaWith(api, k)))).toBe(0);
  });
  it("hands text to rasterizeExternal and needs it", async () => {
    await expect(renderNebulaWith(api, { preset: "oled-quote", width: 64, height: 64 })).rejects.toThrow(/rasterizeExternal/);
    const calls: string[] = [];
    const png = await renderNebulaWith(api, {
      preset: "oled-quote", width: 64, height: 64,
      rasterizeExternal: (m, b) => (calls.push(m), new Uint8Array(b.w * b.h * 4)),
    });
    expect(decodePng(png).width).toBe(64);
    expect(calls.length).toBe(1);
    expect(calls[0]).toContain("Look ");
  });
  it("rejects bad options and params with errors, not panics", async () => {
    const bad = async (o: Parameters<typeof renderNebulaWith>[1], re: RegExp) => {
      await expect(renderNebulaWith(api, o)).rejects.toThrow(re);
    };
    for (const width of [0, -1, 1.5, NaN, Infinity, 8193]) await bad({ width, height: 10 }, /size|width|integer/);
    await bad({ width: 10, height: 10, preset: "nope" }, /preset/);
    await bad({ width: 10, height: 10, params: { clouds: 2 } }, /clouds/);
    await bad({ width: 10, height: 10, params: { clouds: NaN } }, /clouds/);
    await bad({ width: 10, height: 10, params: { scale: Infinity } }, /scale/);
    await bad({ width: 10, height: 10, seed: -Infinity }, /seed/);
    await bad({ width: 10, height: 10, params: { bg: "red" } }, /bg/);
    await bad({ width: 10, height: 10, params: { shape: "spiral" } }, /shape/);
    await bad({ width: 10, height: 10, params: { dust: 1 } }, /dust/);
    await bad({ width: 10, height: 10, params: { nope: 1 } }, /nope/);
    await bad({ width: 10, height: 10, params: { "text.line1": "x".repeat(81) } }, /line1/);
    await bad({ width: 10, height: 10, params: { bg: null as unknown as string } }, /bg/);
    await bad({ width: 10, height: 10, output: "jpeg" as "png" }, /output/);
    await bad({ width: 10, height: 10, crop: { x: 0, y: 0, width: 0, height: 5 } }, /size|crop/);
    await bad({ width: 10, height: 10, crop: { x: NaN, y: 0, width: 5, height: 5 } }, /crop/);
    await bad({ width: 10, height: 10, params: { "text.line1": "a\uD83D" } }, /lone UTF-16 surrogate/);
    // The extreme strips: refused (they used to run out of memory), quickly.
    for (const [width, height] of [[8192, 1], [1, 8192]] as const) await bad({ width, height, params: { stars: 3 } }, /over the limit/);
    // The API still works after the errors.
    expect(decodePng(await renderNebulaWith(api, { width: 4, height: 4 })).width).toBe(4);
  });
});

// ---------- Node's Math against the port ----------

it("Node's Math gives the results the Rust port is pinned to (nebulaMathProbe; tests.rs maths_match_v8)", () => {
  const probe = nebulaMathProbe();
  // V8 builds fdlibm with fused multiply-adds on arm64 and without on x86-64 (jsmath.rs).
  expect(probe.matches).toBe(arch() === "arm64" ? "fdlibm-fma" : "fdlibm");
  expect(probe.hashes.hypot).toBe(probe.expected.fdlibm.hypot);
  if (arch() !== "arm64") expect(probe.differs).toEqual([]);
});

it("the root, ./prepare and ./internal entries and the default build never reach the nebula", () => {
  // Every module each entry imports, transitively: none is nebula.ts or names the nebula build (a
  // bundler would emit the nebula .wasm for it).
  for (const entry of ["index.ts", "prepare.ts", "internal.ts"]) {
    const seen = new Set<string>();
    const walk = (file: string) => {
      if (seen.has(file)) return;
      seen.add(file);
      const src = readFileSync(new URL(`../src/${file}`, import.meta.url), "utf8");
      expect(src, `${entry}: ${file}`).not.toMatch(/wasm\/nebula|from "\.\/nebula\.js"/);
      for (const [, dep] of src.matchAll(/from "\.\/([\w-]+)\.js"/g)) walk(`${dep}.ts`);
    };
    walk(entry);
    expect(seen.has("render.ts") || seen.has("load.ts"), entry).toBe(true);
    expect(seen.has("nebula.ts"), entry).toBe(false);
  }
  expect(readFileSync(new URL("../src/internal.ts", import.meta.url), "utf8")).toMatch(/from "\.\/prepare\.js"/);
});
