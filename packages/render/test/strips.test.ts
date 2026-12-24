// Round 23 X2: one picture rendered in strips and stitched into one PNG, through the WASM build.
// Every strip's rows are the whole render's; the stitched PNG inflates (Node's zlib, which checks
// the Adler-32) to the whole render's scanlines and every chunk CRC is zlib.crc32's. On Seedwall's
// real nebula draw when SEEDWALL_DIR (or ../seedwall-pigment-nebula) has it, else on a sketch.
import { existsSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { crc32, inflateSync } from "node:zlib";
import { beforeAll, describe, expect, it } from "vitest";
import type { Canvas } from "../src/canvas";
import { loadPigment } from "../src/load";
import { PigmentCanvas } from "../src/pigment-canvas";
import { renderToPng } from "../src/render";
import { readStripHeader, renderStripPng, splitRows, stitchStripHeads, stitchStripParts, stitchStrips, STRIP_HEADER } from "../src/strips";
import { decodePng, requireWasm, stripDiff } from "./helpers";
import { gradient } from "../../../bench/scenes/gradient";
import { noise } from "../../../bench/scenes/noise";
import { ogCard } from "../../../bench/scenes/og-card";

beforeAll(requireWasm);

type Draw = (c: Canvas) => void;
type NebulaDraw = (p: Record<string, unknown>, size: { w: number; h: number }, rng: () => number, c: Canvas) => void;

const seedwallDir = resolve(process.env.SEEDWALL_DIR ?? fileURLToPath(new URL("../../../../seedwall-pigment-nebula", import.meta.url)));
const hasSeedwall = existsSync(`${seedwallDir}/src/generators/nebula.ts`);
const seedwall = async (preset: string): Promise<Draw> => {
  const { nebula: gen } = (await import(pathToFileURL(`${seedwallDir}/src/generators/nebula.ts`).href)) as {
    nebula: { params: Record<string, { default: unknown }>; presets: { id: string; params: Record<string, unknown> }[]; draw: NebulaDraw };
  };
  const { createRng: rng } = (await import(pathToFileURL(`${seedwallDir}/src/generators/shared/rng.ts`).href)) as { createRng(seed: number): () => number };
  return (c) => {
    const p: Record<string, unknown> = Object.fromEntries(Object.entries(gen.params).map(([k, d]) => [k, d.default]));
    Object.assign(p, gen.presets.find((x) => x.id === preset)!.params);
    gen.draw(p, { w: c.width, h: c.height }, rng(p.seed as number), c);
  };
};

/** A small scene with a blurred group, noise and stars, for when Seedwall is not there. */
const sketch: Draw = (c) => {
  c.fill({ kind: "rect", x: 0, y: 0, w: c.width, h: c.height }, { kind: "solid", color: "#06040f" });
  c.group({ blur: 12, opacity: 0.6 }, (g) => g.fill({ kind: "ellipse", cx: c.width * 0.4, cy: c.height * 0.5, rx: c.width * 0.3, ry: c.height * 0.2 }, { kind: "solid", color: "#6a2bd9" }));
  for (let i = 0; i < 40; i++) c.fill({ kind: "ellipse", cx: (i * 37) % c.width, cy: (i * 53) % c.height, rx: 1.2, ry: 1.2 }, { kind: "solid", color: "#fff", opacity: 0.8 });
};

const cmdsOf = (draw: Draw, w: number, h: number): Uint8Array => {
  const c = new PigmentCanvas(w, h);
  draw(c);
  return c.finish().cmds;
};

/** The PNG's chunks, each CRC checked against zlib.crc32, and its IDAT data inflated. */
function readPng(png: Uint8Array): { width: number; height: number; raw: Buffer } {
  const dv = new DataView(png.buffer, png.byteOffset, png.byteLength);
  let at = 8, width = 0, height = 0;
  const idat: Uint8Array[] = [];
  while (at < png.length) {
    const len = dv.getUint32(at);
    const typed = png.subarray(at + 4, at + 8 + len);
    expect(crc32(typed) >>> 0).toBe(dv.getUint32(at + 8 + len));
    const type = String.fromCharCode(...typed.subarray(0, 4));
    if (type === "IHDR") { width = dv.getUint32(at + 8); height = dv.getUint32(at + 12); }
    if (type === "IDAT") idat.push(typed.subarray(4));
    at += 12 + len;
  }
  expect(at).toBe(png.length);
  return { width, height, raw: inflateSync(Buffer.concat(idat)) };
}

describe("splitRows", () => {
  it("covers the height in order, on whole bands, never empty", () => {
    expect(splitRows(1080, 6)).toEqual([[0, 192], [192, 352], [352, 544], [544, 736], [736, 896], [896, 1080]]);
    expect(splitRows(1080, 1)).toEqual([[0, 1080]]);
    expect(splitRows(1, 8)).toEqual([[0, 1]]);
    // The same splits pigment_render::cost::split_rows pins (the CPU guard's strip costs follow them).
    expect(splitRows(1080, 4)).toEqual([[0, 288], [288, 544], [544, 832], [832, 1080]]);
    expect(splitRows(630, 16)).toHaveLength(16);
    expect(splitRows(40, 8)).toEqual([[0, 32], [32, 40]]);
    expect(splitRows(100, 8)).toEqual([[0, 32], [32, 64], [64, 96], [96, 100]]);
    expect(splitRows(5, 3, 1)).toEqual([[0, 2], [2, 3], [3, 5]]);
    for (const [h, n] of [[1080, 7], [2556, 5], [191, 8], [2160, 8]] as const) {
      const r = splitRows(h, n);
      expect(r[0]![0]).toBe(0);
      expect(r.at(-1)![1]).toBe(h);
      for (let i = 0; i < r.length; i++) {
        expect(r[i]![1]).toBeGreaterThan(r[i]![0]);
        if (i) expect(r[i]![0]).toBe(r[i - 1]![1]);
      }
    }
  });
  it("throws on bad input", () => {
    for (const [h, n] of [[0, 2], [10, 0], [NaN, 2], [10, 1.5], [-1, 2], [Infinity, 2]]) expect(() => splitRows(h!, n!)).toThrow();
    expect(() => splitRows(10, 2, 0)).toThrow();
  });
});

describe.each([
  ["Seedwall violet 1920x1080", 1920, 1080, "violet"],
  ["Seedwall milky way 1179x2556", 1179, 2556, "milky-way"],
  ["Seedwall violet 333x191", 333, 191, "violet"],
] as const)("%s in strips", (_name, w, h, preset) => {
  it.skipIf(!hasSeedwall)("rows match the whole render; the stitched PNG inflates to it", async () => {
    const draw = await seedwall(preset);
    const api = await loadPigment();
    const cmds = cmdsOf(draw, w, h);
    for (const quality of ["turbo", "fast"] as const) {
      const full = api.render(cmds, quality, []);
      const splits = [splitRows(h, 6), splitRows(h, 4), [[0, 1], [1, Math.floor(h / 3)], [Math.floor(h / 3), h - 1], [h - 1, h]] as [number, number][]];
      for (const split of splits) {
        for (const [y0, y1] of split) {
          const rows = api.renderRows(cmds, quality, [], y0, y1);
          expect(stripDiff(rows, full.subarray(y0 * w * 4, y1 * w * 4)), `${quality} ${y0}-${y1}`).toBeNull();
        }
      }
    }
    for (const encode of ["speed", "small"] as const) {
      const opts = { quality: "turbo" as const, encode, rasterizeExternal: async () => new Uint8Array(0) };
      const wholePng = await renderToPng(draw, { width: w, height: h }, opts);
      const whole = decodePng(wholePng);
      const strips = await Promise.all(splitRows(h, 6).map((rows) => renderStripPng(draw, { width: w, height: h }, { ...opts, rows })));
      expect(readStripHeader(strips[0]!)).toMatchObject({ width: w, height: h, y0: 0, alpha: false, small: encode === "small" });
      const png = await stitchStrips(strips);
      const got = readPng(png);
      expect([got.width, got.height]).toEqual([w, h]);
      expect(stripDiff(decodePng(png).rgba, whole.rgba), encode).toBeNull();
      const { head, tail, bodies } = await stitchStripParts(strips);
      expect(Buffer.concat([head, ...bodies, tail]).equals(Buffer.from(png))).toBe(true);
      // From the headers alone, the blocks streamed between (the Worker's path).
      const hs = await stitchStripHeads(strips.map((st) => st.subarray(0, STRIP_HEADER)));
      expect(Buffer.concat([hs.head, ...strips.map((st) => st.subarray(STRIP_HEADER)), hs.tail]).equals(Buffer.from(png))).toBe(true);
    }
  }, 120_000);
});

describe("strips without Seedwall", () => {
  it("a sketch in strips, alpha on, inflates to the whole render", async () => {
    const opts = { quality: "fast" as const, encode: "speed" as const, alpha: true, rasterizeExternal: async () => new Uint8Array(0) };
    const size = { width: 97, height: 61 };
    const whole = decodePng(await renderToPng(sketch, size, opts));
    const strips = await Promise.all(splitRows(61, 3, 7).map((rows) => renderStripPng(sketch, size, { ...opts, rows })));
    expect(stripDiff(decodePng(await stitchStrips(strips)).rgba, whole.rgba)).toBeNull();
  });

  it("bad rows and bad strips throw", async () => {
    const api = await loadPigment();
    const cmds = cmdsOf(sketch, 40, 30);
    for (const [y0, y1] of [[0, 0], [5, 2], [0, 31], [NaN, 3], [0, Infinity], [-1, 3], [0.5, 3]]) {
      expect(() => api.renderRows(cmds, "turbo", [], y0!, y1!), `${y0}..${y1}`).toThrow();
      expect(() => api.renderPngStrip(cmds, "turbo", [], "speed", false, y0!, y1!), `${y0}..${y1}`).toThrow();
    }
    const a = api.renderPngStrip(cmds, "turbo", [], "speed", false, 0, 10);
    const b = api.renderPngStrip(cmds, "turbo", [], "speed", false, 10, 30);
    expect(() => api.stitchPng([])).toThrow();
    expect(() => api.stitchPng([b, a])).toThrow();
    expect(() => api.stitchPng([a])).toThrow();
    expect(() => api.stitchPng([a, b.subarray(0, b.length - 1)])).toThrow();
    expect(() => api.stitchParts([a, b.subarray(0, b.length - 1)])).toThrow();
    expect(() => api.stitchParts([a, b.subarray(0, STRIP_HEADER - 1)])).toThrow();
    expect(() => readStripHeader(new Uint8Array(40))).toThrow();
    expect(() => api.stitchPng([a, new Uint8Array(b.length)])).toThrow();
    expect(() => api.stitchHeads([])).toThrow();
    expect(() => api.stitchHeads([a.subarray(0, 39)])).toThrow();
    expect(() => api.stitchHeads([b.subarray(0, STRIP_HEADER), a.subarray(0, STRIP_HEADER)])).toThrow();
    expect(api.stitchHeads([a.subarray(0, STRIP_HEADER), b.subarray(0, STRIP_HEADER)]).head.length).toBeGreaterThan(40);
    // The instance still works after the errors.
    expect(api.stitchPng([a, b]).length).toBeGreaterThan(0);
  });
});

// Every bench scene (bench/scenes: the gradient, noise and OG card sketches, and Seedwall's nebula in
// all its presets), at the bench's 1080p and 4K, a phone and an odd size: every strip's rows are the
// whole render's, in Turbo and Fast (and Exact at the odd size), for even and uneven splits.
const PRESETS = ["violet", "veil", "ember", "milky-way", "oled-quote"];
const SIZES: [number, number, number[]][] = [[1920, 1080, [2, 3, 6, 8]], [3840, 2160, [5]], [1179, 2556, [4, 7]], [333, 191, [1, 2, 3, 5, 8]]];

/** The scene's command buffer and an image for each external slot (text): premultiplied, a pattern with
 * transparent and partly transparent pixels, so the strips composite it too. */
function withExternals(draw: Draw, w: number, h: number) {
  const c = new PigmentCanvas(w, h);
  draw(c);
  const { cmds, externals } = c.finish();
  const images = externals.map(({ bounds }) => {
    const rgba = new Uint8Array(bounds.w * bounds.h * 4);
    for (let i = 0; i < bounds.w * bounds.h; i++) {
      const a = (i * 37) % 256;
      rgba.set([(a * 3) >> 2, a >> 1, a, a], i * 4);
    }
    return { rgba, ...bounds };
  });
  return { cmds, images };
}

async function checkScene(name: string, draw: Draw) {
  const api = await loadPigment();
  for (const [w, h, ns] of SIZES) {
    const { cmds, images } = withExternals(draw, w, h);
    const qualities = w === 333 ? (["turbo", "fast", "exact"] as const) : (["turbo", "fast"] as const);
    for (const quality of qualities) {
      const full = api.render(cmds, quality, images);
      const splits: [number, number][][] = ns.map((n) => splitRows(h, n, 1 + (n % 3) * 15));
      splits.push([[0, 1], [1, 33], [33, Math.floor(h / 2) + 3], [Math.floor(h / 2) + 3, h - 1], [h - 1, h]]);
      for (const split of splits) {
        for (const [y0, y1] of split) {
          const rows = api.renderRows(cmds, quality, images, y0, y1);
          const diff = stripDiff(rows, new Uint8Array(full.buffer, full.byteOffset + y0 * w * 4, (y1 - y0) * w * 4));
          expect(diff, `${name} ${w}x${h} ${quality} rows ${y0}-${y1}`).toBeNull();
        }
      }
    }
  }
}

describe("every bench scene in strips", () => {
  it.each([["gradient", gradient.draw], ["noise", noise.draw], ["og-card", ogCard.draw]] as const)("%s", async (name, draw) => {
    await checkScene(name, draw);
  }, 300_000);
  it.skipIf(!hasSeedwall).each(PRESETS)("Seedwall nebula %s", async (preset) => {
    await checkScene(`nebula ${preset}`, await seedwall(preset));
  }, 300_000);
});
