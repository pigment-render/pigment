// renderNebula: Seedwall's nebula wallpaper built in WASM (crates/pigment-render/src/nebula), with
// no Canvas calls in JS. It writes the same command buffer as Seedwall's `nebula.draw` through
// PigmentCanvas (test/nebula.test.ts holds it to that, byte for byte), so the same pixels.
//
// The JS side passes the preset id and the params as text; WASM resolves them (schema defaults,
// then the preset, then `params`, then `seed`), checks them (an unknown key, a wrong type, a value
// out of the schema's range or not finite is an error), builds the scene and renders it in the
// same call. With text on (`text.none: false`, as the "oled-quote" preset), the text is an
// `external` the host draws: the call hands back the scene, `rasterizeExternal` draws the text,
// and the scene is rendered with it, as renderToPng does.
//
// Its own entry, `@pigment/render/nebula`, with its own WASM build: the nebula variant of
// scripts/build-wasm.sh (`wasm/nebula/{node,web}/`, the renderer plus the nebula generator, about
// 25 KB gzip more), so the root entry and its build carry none of it. In Node it loads the Node
// build; elsewhere the web build, from `{ module }` (Cloudflare Workers: the compiled
// `wasm/nebula/web/pigment_wasm_bg.wasm`) or fetched next to its glue. Loaded once and cached,
// as `loadPigment` caches the default build; the two are separate instances.

import type { Region } from "./canvas.js";
import { bindApi, type ExternalImage, type PigmentApi } from "../wasm/api.mjs";

/** A nebula param value: a colour or option string, a number, or a toggle. */
export type NebulaParamValue = string | number | boolean;

export interface NebulaOptions {
  /** A Seedwall nebula preset: "violet", "veil", "ember", "milky-way" or "oled-quote". Default: the schema defaults (the same as "violet"). */
  preset?: string;
  /** Seedwall's nebula params (`bg`, `c1`, `shape`, `clouds`, `text.line1`, ...), over the preset. A full resolved params object works as is. */
  params?: Record<string, NebulaParamValue>;
  /** The rng seed, over `params.seed`. */
  seed?: number;
  /** Scene size in pixels (Seedwall's `size`): integers 1 to 8192. */
  width: number;
  height: number;
  /** Default "turbo", the nebula's `pigmentQuality`. */
  quality?: "fast" | "exact" | "turbo";
  /** Default "speed", as Seedwall's server encodes. */
  encode?: "small" | "speed";
  /** Keep the alpha channel (PNG only; default false). */
  alpha?: boolean;
  /** "png" (default) or "rgba" (premultiplied RGBA8, crop width x crop height x 4 bytes). */
  output?: "png" | "rgba";
  /** Render only this window of the scene: output pixel (0, 0) is scene point (x, y). Default: the whole scene. */
  crop?: { x: number; y: number; width: number; height: number };
  /**
   * Draws the text when there is any (as RenderPngOptions.rasterizeExternal: premultiplied RGBA8 of
   * `bounds.w * bounds.h * 4` bytes, `bounds` in output pixels). Required for a nebula with text.
   */
  rasterizeExternal?: (svgMarkup: string, bounds: Region) => Promise<Uint8Array> | Uint8Array;
  /**
   * The nebula web build (`wasm/nebula/web/pigment_wasm_bg.wasm`) as a compiled
   * `WebAssembly.Module` or bytes, for the first call (as loadNebula's). Cloudflare Workers: pass
   * the Module your `.wasm` import gives. Ignored once a build is loaded.
   */
  module?: WebAssembly.Module | BufferSource;
}

export interface NebulaLoadOptions {
  /** The compiled nebula web build or its bytes. Selects the web build, in any runtime. */
  module?: WebAssembly.Module | BufferSource;
}

const MISSING = "Pigment's nebula WASM build is missing: run scripts/build-wasm.sh from the repo root (it writes packages/render/wasm/nebula/{web,node}/)";

let nodeApi: Promise<PigmentApi> | undefined;
let webApi: Promise<PigmentApi> | undefined;
/** The builds loaded so far, for code that cannot await (`prepareNebula`, prepare.ts). */
const loaded: { node?: PigmentApi; web?: PigmentApi } = {};

/**
 * The nebula build `kind` already loaded, else `make()`'s, kept as the loaded one (internal, for
 * prepare.ts's `prepareNebula`). A load still in flight then resolves to this one.
 */
export function loadedNebulaOr(kind: "node" | "web", make: () => PigmentApi): PigmentApi {
  const have = loaded[kind];
  if (have) return have;
  const api = make();
  loaded[kind] = api;
  if (kind === "node") nodeApi = Promise.resolve(api);
  else webApi = Promise.resolve(api);
  return api;
}

/** The nebula build loaded so far, web first as `loadNebula` prefers it (internal, for prepare.ts). */
export const loadedNebula = (): PigmentApi | undefined => loaded.web ?? loaded.node;

/** Records the API `p` resolves to as the loaded `kind`, unless `prepareNebula` loaded one first (then that one). */
async function keep(kind: "node" | "web", p: Promise<PigmentApi>): Promise<PigmentApi> {
  const api = await p;
  return (loaded[kind] ??= api);
}

const isNode = (): boolean => {
  const p = (globalThis as { process?: { versions?: { node?: string } } }).process;
  return typeof p?.versions?.node === "string";
};

/** A failed load is not cached, so a later call can try again. */
function retryable(p: Promise<PigmentApi>, forget: () => void): Promise<PigmentApi> {
  p.catch(forget);
  return p;
}

function loadError(e: unknown, notFound: boolean): Error {
  if (notFound) return new Error(MISSING, { cause: e });
  return new Error(`Pigment: loading the nebula WASM build failed: ${e instanceof Error ? e.message : String(e)}`, { cause: e });
}

/**
 * The nebula build (the whole renderer plus the nebula generator), loaded once: the Node build in
 * Node, else the web build (from `module`, or fetched). A web build loaded earlier wins, as in
 * `loadPigment`.
 */
export function loadNebula(opts: NebulaLoadOptions = {}): Promise<PigmentApi> {
  if (opts.module === undefined && webApi) return webApi;
  if (opts.module === undefined && isNode()) return (nodeApi ??= retryable(keep("node", loadNode()), () => (nodeApi = undefined)));
  return (webApi ??= retryable(keep("web", loadWeb(opts.module)), () => (webApi = undefined)));
}

async function loadNode(): Promise<PigmentApi> {
  // A computed specifier keeps browser bundlers from pulling in a Node builtin.
  const builtin = "node:module";
  const { createRequire } = (await import(builtin)) as { createRequire(from: string): (id: string) => unknown };
  let wasm: unknown;
  try {
    wasm = createRequire(import.meta.url)("../wasm/nebula/node/pigment_wasm.js");
  } catch (e) {
    throw loadError(e, (e as { code?: string }).code === "MODULE_NOT_FOUND");
  }
  return bindApi(wasm);
}

async function loadWeb(module?: WebAssembly.Module | BufferSource): Promise<PigmentApi> {
  let glue: { default(module?: WebAssembly.Module | BufferSource): Promise<unknown> };
  try {
    // @ts-ignore: generated by scripts/build-wasm.sh, absent until it runs.
    glue = (await import("../wasm/nebula/web/pigment_wasm.js")) as typeof glue;
  } catch (e) {
    const code = (e as { code?: string }).code;
    throw loadError(e, code === "ERR_MODULE_NOT_FOUND" || /Cannot find module|Failed to fetch dynamically imported module/.test(String(e)));
  }
  return bindApi(await glue.default(module));
}

/** A built nebula: the command buffer and its externals (the text), in slot order. */
export interface NebulaScene {
  cmds: Uint8Array;
  externals: { svgMarkup: string; bounds: Region }[];
}

const utf8 = new TextEncoder();
const utf8Decode = new TextDecoder();
const bits = new DataView(new ArrayBuffer(8));
const LONE_SURROGATE = /[\uD800-\uDBFF](?![\uDC00-\uDFFF])|(?<![\uD800-\uDBFF])[\uDC00-\uDFFF]/;

/** The params in the WASM's text form: key NUL tagged value, NUL between entries. Internal (prepare.ts's `prepareNebula`). */
export function wire(params: Record<string, NebulaParamValue> | undefined, seed: number | undefined): Uint8Array {
  const parts: string[] = [];
  const add = (key: string, v: unknown) => {
    if (key.includes("\0")) throw new Error("nebula: a param key cannot contain NUL");
    if (typeof v === "boolean") parts.push(key, `b:${v}`);
    else if (typeof v === "number") {
      // The number's bits, as 16 hex digits (WASM parses no decimal text).
      bits.setFloat64(0, v);
      parts.push(key, `n:${bits.getUint32(0).toString(16).padStart(8, "0")}${bits.getUint32(4).toString(16).padStart(8, "0")}`);
    }
    else if (typeof v === "string") {
      // UTF-8 cannot carry a lone surrogate (TextEncoder would make it U+FFFD, and the text would
      // differ from Seedwall's): refused.
      if (LONE_SURROGATE.test(v)) throw new Error(`nebula: ${key} has a lone UTF-16 surrogate`);
      parts.push(key, `s:${v.replaceAll("\\", "\\\\").replaceAll("\0", "\\0")}`);
    }
    else throw new Error(`nebula: ${key} must be a string, number or boolean, got ${v === null ? "null" : typeof v}`);
  };
  for (const [k, v] of Object.entries(params ?? {})) add(k, v);
  if (seed !== undefined) add("seed", seed);
  return utf8.encode(parts.join("\0"));
}

function frame(o: NebulaOptions): number[] {
  const c = o.crop;
  return [o.width, o.height, c ? c.x : 0, c ? c.y : 0, c ? c.width : o.width, c ? c.height : o.height];
}

/** A scene from the WASM's flat form. Internal (prepare.ts's `prepareNebula`). */
export function decodeScene(b: Uint8Array): NebulaScene {
  const dv = new DataView(b.buffer, b.byteOffset, b.byteLength);
  let at = 0;
  const u32 = () => {
    const v = dv.getUint32(at, true);
    at += 4;
    return v;
  };
  const n = u32();
  const cmds = b.slice(at, at + n);
  at += n;
  const externals: NebulaScene["externals"] = [];
  for (let i = u32(); i > 0; i--) {
    const bounds = { x: u32(), y: u32(), w: u32(), h: u32() };
    const len = u32();
    externals.push({ svgMarkup: utf8Decode.decode(b.subarray(at, at + len)), bounds });
    at += len;
  }
  return { cmds, externals };
}

const outCode = (o: NebulaOptions): 1 | 2 => {
  const out = o.output ?? "png";
  if (out !== "png" && out !== "rgba") throw new Error(`nebula: output must be "png" or "rgba", got "${String(out)}"`);
  return out === "png" ? 1 : 2;
};

/** Builds the nebula's command buffer and externals in WASM, without rendering (for checks and benchmarks). `api`: the nebula build (loadNebula). */
export function nebulaScene(api: PigmentApi, opts: NebulaOptions): NebulaScene {
  const quality = opts.quality ?? "turbo";
  const r = api.nebula(wire(opts.params, opts.seed), utf8.encode(opts.preset ?? ""), frame(opts), 0, quality, opts.encode ?? "speed", !!opts.alpha);
  return decodeScene(r.bytes);
}

/** Renders `scene` with its externals drawn by `opts.rasterizeExternal`. */
async function renderScene(api: PigmentApi, scene: NebulaScene, opts: NebulaOptions, out: 1 | 2): Promise<Uint8Array> {
  const raster = opts.rasterizeExternal;
  if (!raster) throw new Error("nebula: this nebula has text, which needs rasterizeExternal to draw it");
  const images: ExternalImage[] = [];
  for (const { svgMarkup, bounds } of scene.externals) {
    const rgba = bounds.w > 0 && bounds.h > 0 ? await raster(svgMarkup, { ...bounds }) : new Uint8Array(0);
    images.push({ rgba, ...bounds });
  }
  const quality = opts.quality ?? "turbo";
  if (out === 2) return api.render(scene.cmds, quality, images);
  return api.renderPng(scene.cmds, quality, images, opts.encode ?? "speed", !!opts.alpha);
}

/**
 * Seedwall's nebula as a PNG (or RGBA), built and rendered in WASM. Without text it is one WASM
 * call. Rejects on bad options or params, and on any rendering error.
 */
export async function renderNebula(opts: NebulaOptions): Promise<Uint8Array> {
  return renderNebulaWith(await loadNebula({ module: opts.module }), opts);
}

/** renderNebula with a given API: the nebula build, as `loadNebula` loaded it. */
export async function renderNebulaWith(api: PigmentApi, opts: NebulaOptions): Promise<Uint8Array> {
  const out = outCode(opts);
  const r = api.nebula(wire(opts.params, opts.seed), utf8.encode(opts.preset ?? ""), frame(opts), out, opts.quality ?? "turbo", opts.encode ?? "speed", !!opts.alpha);
  if (!r.scene) return r.bytes;
  return renderScene(api, decodeScene(r.bytes), opts, out);
}

// ---------- strips (round 24): one nebula rendered in rows, built and rendered in one WASM call ----------

export interface NebulaStripOptions extends Omit<NebulaOptions, "output" | "crop"> {
  /** The rows `[y0, y1)` to render, whole numbers with `0 <= y0 < y1 <= height`. */
  rows: [number, number];
}

/**
 * Rows `y0..y1` of Seedwall's nebula as a strip of its PNG (`stitchStripHeads` / `stitchStrips` in
 * `@pigment/render` join the strips of one picture, in row order, into its PNG): the same bytes as
 * `renderStripPng` gives for Seedwall's draw, with the scene built in WASM. Without text it is one
 * WASM call (build, then render and encode the rows); with text the call hands back the scene,
 * `rasterizeExternal` draws the text, and the strip is rendered from it. Each strip of one picture
 * must use the same options apart from `rows`. Rejects on bad rows, options or params.
 *
 * Each strip still builds the whole scene and plans the whole frame; only Turbo and Fast draw less
 * per strip (see `renderStripPng`).
 */
export async function renderNebulaStrip(opts: NebulaStripOptions): Promise<Uint8Array> {
  return renderNebulaStripWith(await loadNebula({ module: opts.module }), opts);
}

/** renderNebulaStrip with a given API: the nebula build, as `loadNebula` (or `prepareNebula`) loaded it. */
export async function renderNebulaStripWith(api: PigmentApi, opts: NebulaStripOptions): Promise<Uint8Array> {
  const quality = opts.quality ?? "turbo";
  const encode = opts.encode ?? "speed";
  const alpha = !!opts.alpha;
  const rows = opts.rows;
  const f = frame({ ...opts, crop: undefined });
  const r = api.nebula(wire(opts.params, opts.seed), utf8.encode(opts.preset ?? ""), f, 3, quality, encode, alpha, rows);
  if (!r.scene) return r.bytes;
  const scene = decodeScene(r.bytes);
  const raster = opts.rasterizeExternal;
  if (!raster) throw new Error("nebula: this nebula has text, which needs rasterizeExternal to draw it");
  const images: ExternalImage[] = [];
  for (const { svgMarkup, bounds } of scene.externals) {
    const rgba = bounds.w > 0 && bounds.h > 0 ? await raster(svgMarkup, { ...bounds }) : new Uint8Array(0);
    images.push({ rgba, ...bounds });
  }
  return api.renderPngStrip(scene.cmds, quality, images, encode, alpha, rows[0], rows[1]);
}
