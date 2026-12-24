// Round 24 Y2: renderNebulaStrip, the nebula's strip built and rendered in one WASM call (the nebula
// build), and prepareNebula, which loads that build synchronously and warms it (a Worker's global
// scope).
//
// Every strip must be byte for byte the strip `renderPngStrip` makes from Seedwall's own draw
// through PigmentCanvas (the JS-built scene; SEEDWALL_DIR, else ../seedwall-pigment-nebula: without
// it, from the scene the WASM builds), for every preset, n = 1 to 12, odd sizes, the phone and
// 1080p; and the strips stitched (head, bodies, tail: the Worker's path) must inflate to the whole
// render's scanlines. Then the errors, prepareNebula, and recovery after a stopped call.
import { existsSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { crc32, inflateSync } from "node:zlib";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import type { Canvas, Region } from "../src/canvas";
import type { PigmentApi } from "../src/load";
import { loadNebula, nebulaScene, renderNebulaStrip, renderNebulaStripWith, renderNebulaWith, type NebulaOptions } from "../src/nebula";
import { PigmentCanvas } from "../src/pigment-canvas";
import { splitRows, STRIP_HEADER, readStripHeader } from "../src/strips";
import { bindApi } from "../wasm/api.mjs";
import { decodePng, requireWasm, stripDiff } from "./helpers";

type Params = Record<string, string | number | boolean>;
type Gen = { params: Record<string, { default: unknown }>; presets: { id: string; params: Params }[]; draw: (p: Params, size: { w: number; h: number }, rng: () => number, c: Canvas) => void };

const seedwallDir = resolve(process.env.SEEDWALL_DIR ?? fileURLToPath(new URL("../../../../seedwall-pigment-nebula", import.meta.url)));
const hasSeedwall = existsSync(`${seedwallDir}/src/generators/nebula.ts`);

let api: PigmentApi;
let gen: Gen | undefined;
let createRng: (seed: number) => () => number;

beforeAll(async () => {
  requireWasm();
  // A SEEDWALL_DIR that is set must be there: no silent fallback to the WASM-built scene.
  if (process.env.SEEDWALL_DIR && !hasSeedwall) throw new Error(`SEEDWALL_DIR is set but has no src/generators/nebula.ts: ${seedwallDir}`);
  api = await loadNebula();
  if (!hasSeedwall) return;
  gen = ((await import(pathToFileURL(`${seedwallDir}/src/generators/nebula.ts`).href)) as { nebula: Gen }).nebula;
  createRng = ((await import(pathToFileURL(`${seedwallDir}/src/generators/shared/rng.ts`).href)) as { createRng: typeof createRng }).createRng;
});
afterEach(() => vi.restoreAllMocks());

const PRESETS = ["violet", "veil", "ember", "milky-way", "oled-quote"];

/** The text's pixels: premultiplied, a pattern with transparent and partly transparent pixels (the same for both paths). */
const raster = (_svg: string, b: Region): Uint8Array => {
  const rgba = new Uint8Array(b.w * b.h * 4);
  for (let i = 0; i < b.w * b.h; i++) {
    const a = (i * 37) % 256;
    rgba.set([(a * 3) >> 2, a >> 1, a, a], i * 4);
  }
  return rgba;
};

/** The reference scene: Seedwall's draw through PigmentCanvas when there, else the scene WASM builds. */
function referenceScene(preset: string, width: number, height: number, params?: Params, seed?: number) {
  if (!gen) return nebulaScene(api, { preset, width, height, params, seed });
  const p: Params = Object.fromEntries(Object.entries(gen.params).map(([k, d]) => [k, d.default as Params[string]]));
  Object.assign(p, gen.presets.find((x) => x.id === preset)!.params, params ?? {});
  if (seed !== undefined) p.seed = seed;
  const c = new PigmentCanvas(width, height);
  gen.draw(p, { w: width, h: height }, createRng(p.seed as number), c);
  return c.finish();
}

/** The PNG's chunk CRCs checked against zlib.crc32, and its IDAT inflated (zlib checks the Adler-32). */
function inflatePng(png: Uint8Array): Buffer {
  const dv = new DataView(png.buffer, png.byteOffset, png.byteLength);
  const idat: Uint8Array[] = [];
  let at = 8;
  while (at < png.length) {
    const len = dv.getUint32(at);
    const typed = png.subarray(at + 4, at + 8 + len);
    expect(crc32(typed) >>> 0).toBe(dv.getUint32(at + 8 + len));
    if (String.fromCharCode(...typed.subarray(0, 4)) === "IDAT") idat.push(typed.subarray(4));
    at += 12 + len;
  }
  expect(at).toBe(png.length);
  return inflateSync(Buffer.concat(idat));
}

interface Setting { quality: "turbo" | "fast" | "exact"; encode: "speed" | "small"; alpha: boolean }

/**
 * For each split: every strip from renderNebulaStrip equals renderPngStrip over the reference scene,
 * and the strips stitched from their headers (bodies between, as the Worker streams them) inflate
 * to the whole render's scanlines.
 */
async function check(preset: string, width: number, height: number, splits: [number, number][][], s: Setting) {
  const ref = referenceScene(preset, width, height);
  const images = ref.externals.map(({ bounds }) => ({ rgba: raster("", bounds), ...bounds }));
  const base: NebulaOptions = { preset, width, height, quality: s.quality, encode: s.encode, alpha: s.alpha, rasterizeExternal: raster };
  const wholePng = await renderNebulaWith(api, base);
  inflatePng(wholePng);
  const whole = decodePng(wholePng).rgba;
  for (const split of splits) {
    const label = `${preset} ${width}x${height} ${s.quality} ${s.encode} alpha ${s.alpha} split ${JSON.stringify(split)}`;
    const strips: Uint8Array[] = [];
    for (const rows of split) {
      const got = await renderNebulaStripWith(api, { ...base, rows });
      const want = api.renderPngStrip(ref.cmds, s.quality, images, s.encode, s.alpha, rows[0], rows[1]);
      if (!Buffer.from(got).equals(Buffer.from(want))) expect.fail(`${label}: strip ${rows} differs from renderPngStrip over the JS-built scene`);
      strips.push(got);
    }
    const { head, tail } = api.stitchHeads(strips.map((x) => x.subarray(0, STRIP_HEADER)));
    const png = Buffer.concat([head, ...strips.map((x) => x.subarray(STRIP_HEADER)), tail]);
    inflatePng(png);
    const diff = stripDiff(decodePng(png).rgba, whole);
    if (diff) expect.fail(`${label}: the stitched PNG is not the whole render: ${diff}`);
  }
}

const nSplits = (h: number, ns: number[], align = 32) => ns.map((n) => splitRows(h, n, align));
const ONE_TO_12 = Array.from({ length: 12 }, (_, i) => i + 1);
/** One-row strips at both ends, a cut one row off a band, a cut off the middle. */
const uneven = (h: number): [number, number][] => [[0, 1], [1, 33], [33, Math.floor(h / 2) + 3], [Math.floor(h / 2) + 3, h - 1], [h - 1, h]];
const TURBO: Setting = { quality: "turbo", encode: "speed", alpha: false };

describe(`renderNebulaStrip equals renderPngStrip over the ${hasSeedwall ? "JS-built (Seedwall)" : "WASM-built (no Seedwall)"} scene, and the strips stitch to the whole render`, () => {
  for (const preset of PRESETS) {
    it(`${preset}: 1920x1080 and the 1179x2556 phone, n = 1 to 12 and uneven, Turbo`, async () => {
      for (const [w, h] of [[1920, 1080], [1179, 2556]] as const) await check(preset, w, h, [...nSplits(h, ONE_TO_12), uneven(h)], TURBO);
    }, 300_000);
    it(`${preset}: odd sizes (333x191, 7x5, 1x1, 2x3), n = 1 to 12 on rows and bands, every quality and encode, alpha`, async () => {
      for (const s of [TURBO, { quality: "fast", encode: "small", alpha: true }, { quality: "exact", encode: "speed", alpha: false }, { quality: "turbo", encode: "small", alpha: true }] as Setting[]) {
        await check(preset, 333, 191, [...nSplits(191, ONE_TO_12), ...nSplits(191, ONE_TO_12, 1), uneven(191)], s);
        await check(preset, 7, 5, nSplits(5, [1, 2, 3, 4, 5], 1), s);
        await check(preset, 1, 1, [[[0, 1]]], s);
        await check(preset, 2, 3, nSplits(3, [1, 2, 3], 1), s);
      }
    }, 300_000);
  }
  it("violet 1920x1080 in Fast and in the small encode, n = 6 and 8", async () => {
    await check("violet", 1920, 1080, nSplits(1080, [6, 8]), { quality: "fast", encode: "speed", alpha: false });
    await check("violet", 1920, 1080, nSplits(1080, [6, 8]), { quality: "turbo", encode: "small", alpha: false });
  }, 300_000);
  it("params and a seed over a preset", async () => {
    const opts = { preset: "ember", params: { shape: "band", stars: 2.5, grain: 0.2 }, seed: 77, width: 640, height: 360 };
    const whole = decodePng(await renderNebulaWith(api, opts)).rgba;
    const strips = await Promise.all(splitRows(360, 5).map((rows) => renderNebulaStripWith(api, { ...opts, rows })));
    // Against Seedwall's JS draw with the same params and seed.
    const ref = referenceScene("ember", 640, 360, opts.params, opts.seed);
    for (const [i, [y0, y1]] of splitRows(360, 5).entries())
      expect(Buffer.from(strips[i]!).equals(Buffer.from(api.renderPngStrip(ref.cmds, "turbo", [], "speed", false, y0, y1))), `${y0}-${y1}`).toBe(true);
    const { head, tail } = api.stitchHeads(strips.map((x) => x.subarray(0, STRIP_HEADER)));
    expect(stripDiff(decodePng(Buffer.concat([head, ...strips.map((x) => x.subarray(STRIP_HEADER)), tail])).rgba, whole)).toBeNull();
    expect(readStripHeader(strips[1]!)).toMatchObject({ width: 640, height: 360, alpha: false, small: false });
  });
});

describe("renderNebulaStrip: errors, not panics", () => {
  it("rejects bad rows, options and params; text without rasterizeExternal; the instance keeps working", async () => {
    const opts = { preset: "violet", width: 40, height: 30 };
    const ok = await renderNebulaStripWith(api, { ...opts, rows: [0, 10] });
    for (const rows of [[0, 0], [5, 2], [0, 31], [NaN, 3], [0, Infinity], [-1, 3], [0.5, 3], [2 ** 32, 2 ** 32 + 1]] as [number, number][])
      await expect(renderNebulaStripWith(api, { ...opts, rows }), JSON.stringify(rows)).rejects.toThrow(/rows/);
    await expect(renderNebulaStripWith(api, { ...opts, rows: undefined as never })).rejects.toThrow(/rows/);
    await expect(renderNebulaStripWith(api, { ...opts, rows: [0] as never })).rejects.toThrow(/rows/);
    await expect(renderNebulaStripWith(api, { ...opts, rows: [0, 1], preset: "nope" })).rejects.toThrow(/preset/);
    await expect(renderNebulaStripWith(api, { ...opts, rows: [0, 1], width: 0 })).rejects.toThrow(/width/);
    await expect(renderNebulaStripWith(api, { ...opts, rows: [0, 1], height: NaN })).rejects.toThrow(/height/);
    await expect(renderNebulaStripWith(api, { ...opts, rows: [0, 1], quality: "bogus" as never })).rejects.toThrow(/quality/);
    await expect(renderNebulaStripWith(api, { ...opts, rows: [0, 1], encode: "bogus" as never })).rejects.toThrow(/encode/);
    await expect(renderNebulaStripWith(api, { ...opts, rows: [0, 1], params: { clouds: 2 } })).rejects.toThrow(/clouds/);
    await expect(renderNebulaStripWith(api, { ...opts, rows: [0, 1], seed: -Infinity })).rejects.toThrow(/seed/);
    await expect(renderNebulaStripWith(api, { ...opts, rows: [0, 10], preset: "oled-quote" })).rejects.toThrow(/rasterizeExternal/);
    expect(await renderNebulaStripWith(api, { ...opts, rows: [0, 10] })).toEqual(ok);
  });

  it("renderNebulaStrip loads the nebula build itself", async () => {
    const got = await renderNebulaStrip({ preset: "veil", width: 64, height: 36, rows: [12, 36] });
    expect(got).toEqual(await renderNebulaStripWith(api, { preset: "veil", width: 64, height: 36, rows: [12, 36] }));
    expect(readStripHeader(got)).toMatchObject({ y0: 12, y1: 36 });
  });
});

describe("the glue checks the rows itself", () => {
  it("nebulaFlat rejects rows that are not whole numbers, before the call", () => {
    const glueSrc = readFileSync(new URL("../../../crates/pigment-wasm/js/glue.js", import.meta.url), "utf8");
    const bind = new Function(`${glueSrc}; return bind;`)() as (x: unknown, m?: WebAssembly.Module) => { nebulaFlat: (...a: unknown[]) => { bytes: Uint8Array }; broken: boolean };
    const m = new WebAssembly.Module(readFileSync(new URL("../wasm/nebula/web/pigment_wasm_bg.wasm", import.meta.url)));
    const glue = bind(new WebAssembly.Instance(m, {}).exports, m);
    const e = new TextEncoder();
    const call = (y0: unknown, y1: unknown) => glue.nebulaFlat(e.encode(""), e.encode("violet"), [40, 30, 0, 0, 40, 30], 3, "turbo", "speed", false, y0, y1);
    for (const [y0, y1] of [[0.5, 3], [0, NaN], [-1, 3], [0, Infinity], [0, 2 ** 32], ["0", 3], [0, 3n]] as [unknown, unknown][])
      expect(() => call(y0, y1), `${String(y0)}..${String(y1)}`).toThrow(/rows/);
    expect(glue.broken).toBe(false);
    expect(call(0, 30).bytes.length).toBeGreaterThan(40);
  });
});

describe("a stopped call: the instance is renewed and the next strip has the same bytes", () => {
  const glueSrc = readFileSync(new URL("../../../crates/pigment-wasm/js/glue.js", import.meta.url), "utf8");
  type Exports = Record<string, unknown> & { memory: WebAssembly.Memory };
  const bind: (x: Exports, module?: WebAssembly.Module) => { readonly broken: boolean } = new Function(`${glueSrc}; return bind;`)();
  const module = new WebAssembly.Module(readFileSync(new URL("../wasm/nebula/web/pigment_wasm_bg.wasm", import.meta.url)));
  it("pg_nebula stopped mid-call (as a Worker killed for CPU time)", async () => {
    const real = new WebAssembly.Instance(module, {}).exports as Exports;
    let stop = false;
    const x: Exports = {
      ...real,
      pg_nebula: (...a: number[]) => {
        const status = (real.pg_nebula as (...a: number[]) => number)(...a);
        if (!stop) return status;
        stop = false;
        new Uint8Array(real.memory.buffer).fill(0xa5, 1 << 16);
        throw new Error("terminated");
      },
    };
    const glue = bind(x, module);
    const stopped = bindApi(glue);
    const opts = { preset: "violet", width: 480, height: 270, rows: [96, 192] as [number, number] };
    const want = await renderNebulaStripWith(api, opts);
    stop = true;
    await expect(renderNebulaStripWith(stopped, opts)).rejects.toThrow("terminated");
    expect(glue.broken).toBe(true);
    expect(await renderNebulaStripWith(stopped, opts)).toEqual(want);
    expect(glue.broken).toBe(false);
  });
});

describe("prepareNebula (a Worker's global scope)", () => {
  const wasmBytes = () => readFileSync(new URL("../wasm/nebula/web/pigment_wasm_bg.wasm", import.meta.url));

  it("without a module in Node: loads the Node nebula build synchronously, once; loadNebula then gives it", async () => {
    vi.resetModules();
    const neb = await import("../src/nebula");
    const pre = neb;
    expect(pre.prepareNebula()).toBeUndefined();
    const got = await neb.loadNebula();
    const spy = vi.spyOn(WebAssembly, "Instance");
    expect(pre.prepareNebula()).toBeUndefined();
    expect(await neb.loadNebula()).toBe(got);
    expect(spy).not.toHaveBeenCalled();
    vi.resetModules();
  });

  it("from a Module or bytes: the web build, which loadNebula and renderNebulaStrip then use; strips keep their bytes", async () => {
    vi.resetModules();
    const neb = await import("../src/nebula");
    const pre = neb;
    expect(pre.prepareNebula({ module: new WebAssembly.Module(wasmBytes()) })).toBeUndefined();
    const web = await neb.loadNebula();
    pre.prepareNebula({ module: new Uint8Array(wasmBytes()) }); // ignored: loaded once
    expect(await neb.loadNebula({ module: new WebAssembly.Module(wasmBytes()) })).toBe(web);
    const opts = { preset: "violet", width: 1920, height: 1080, rows: [128, 256] as [number, number] };
    const spy = vi.spyOn(web, "nebula");
    expect(await neb.renderNebulaStrip(opts)).toEqual(await renderNebulaStripWith(api, opts));
    expect(spy).toHaveBeenCalledTimes(1);
    vi.resetModules();
  });

  it("warms once per set of options with the default strip; with times, every call; it renders a strip", async () => {
    vi.resetModules();
    const neb = await import("../src/nebula");
    const pre = neb;
    pre.prepareNebula({ module: new WebAssembly.Module(wasmBytes()) });
    const web = await neb.loadNebula();
    const spy = vi.spyOn(web, "nebula");
    pre.prepareNebula({ module: new WebAssembly.Module(wasmBytes()) });
    expect(spy).not.toHaveBeenCalled();
    pre.prepareNebula({ quality: "fast" });
    expect(spy).toHaveBeenCalledTimes(1);
    expect(spy.mock.calls[0]![3]).toBe(3); // a strip
    pre.prepareNebula({ preset: "ember", width: 64, height: 36, rows: [0, 18], times: 2 });
    expect(spy).toHaveBeenCalledTimes(3);
    pre.prepareNebula({ preset: "ember", width: 64, height: 36, rows: [0, 18], times: 2 });
    expect(spy).toHaveBeenCalledTimes(5);
    // A preset with text: the scene comes back and its strip is rendered with blank text.
    const strip = vi.spyOn(web, "renderPngStrip");
    pre.prepareNebula({ preset: "oled-quote", width: 64, height: 36, rows: [0, 36], times: 1 });
    expect(strip).toHaveBeenCalledTimes(1);
    vi.resetModules();
  });

  it("the default preset and size are one warm-up key; times must be a whole number 0 to 20", async () => {
    vi.resetModules();
    const neb = await import("../src/nebula");
    neb.prepareNebula({ module: new WebAssembly.Module(wasmBytes()) });
    const web = await neb.loadNebula();
    const spy = vi.spyOn(web, "nebula");
    neb.prepareNebula({ preset: "violet", width: 1920, height: 1080, rows: [0, 128], quality: "turbo", encode: "speed", alpha: false });
    expect(spy).not.toHaveBeenCalled();
    for (const times of [-1, 1.5, 21, NaN, Infinity, "2" as never]) expect(() => neb.prepareNebula({ times }), String(times)).toThrow(/times/);
    expect(spy).not.toHaveBeenCalled();
    neb.prepareNebula({ preset: "veil", width: 32, height: 18, times: 0 });
    expect(spy).not.toHaveBeenCalled();
    vi.resetModules();
  });

  it("a renewed instance (after a stopped call) is warmed again", async () => {
    vi.resetModules();
    const neb = await import("../src/nebula");
    const Real = WebAssembly.Instance;
    let trap = false;
    vi.spyOn(WebAssembly, "Instance").mockImplementation(function (this: unknown, m: WebAssembly.Module, imp?: WebAssembly.Imports) {
      const real = new Real(m, imp).exports as Record<string, unknown>;
      const pg_nebula = (...a: number[]) => {
        if (trap) { trap = false; throw new Error("terminated"); }
        return (real.pg_nebula as (...a: number[]) => number)(...a);
      };
      return { exports: { ...real, pg_nebula } };
    } as never);
    neb.prepareNebula({ module: new WebAssembly.Module(wasmBytes()) });
    const web = await neb.loadNebula();
    const opts = { preset: "violet", width: 480, height: 270, rows: [96, 192] as [number, number] };
    trap = true;
    await expect(neb.renderNebulaStrip(opts)).rejects.toThrow("terminated");
    const spy = vi.spyOn(web, "nebula");
    neb.prepareNebula();
    expect(spy).toHaveBeenCalledTimes(1); // warmed again: the instance is new
    neb.prepareNebula();
    expect(spy).toHaveBeenCalledTimes(1);
    vi.restoreAllMocks();
    expect(await neb.renderNebulaStrip(opts)).toEqual(await renderNebulaStripWith(api, opts));
    vi.resetModules();
  });

  it("throws Errors for bad options, and the instance keeps working", async () => {
    vi.resetModules();
    const neb = await import("../src/nebula");
    const pre = neb;
    pre.prepareNebula();
    expect(() => pre.prepareNebula({ preset: "nope" })).toThrow(/preset/);
    expect(() => pre.prepareNebula({ rows: [5, 2] })).toThrow(/rows/);
    expect(() => pre.prepareNebula({ quality: "bogus" as never })).toThrow(/quality/);
    expect(() => pre.prepareNebula({ module: new Uint8Array([0, 97, 115, 109, 9, 9]) })).toThrow(WebAssembly.CompileError);
    const opts = { preset: "violet", width: 40, height: 30, rows: [0, 30] as [number, number] };
    expect(await neb.renderNebulaStrip(opts)).toEqual(await renderNebulaStripWith(api, opts));
    vi.resetModules();
  });
});
