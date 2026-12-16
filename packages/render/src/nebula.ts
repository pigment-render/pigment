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

import type { Region } from "./canvas.js";
import { loadPigment, type ExternalImage, type PigmentApi } from "./load.js";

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
}

/** A built nebula: the command buffer and its externals (the text), in slot order. */
export interface NebulaScene {
  cmds: Uint8Array;
  externals: { svgMarkup: string; bounds: Region }[];
}

const utf8 = new TextEncoder();
const utf8Decode = new TextDecoder();
const bits = new DataView(new ArrayBuffer(8));

/** The params in the WASM's text form: key NUL tagged value, NUL between entries. */
function wire(params: Record<string, NebulaParamValue> | undefined, seed: number | undefined): Uint8Array {
  const parts: string[] = [];
  const add = (key: string, v: unknown) => {
    if (key.includes("\0")) throw new Error("nebula: a param key cannot contain NUL");
    if (typeof v === "boolean") parts.push(key, `b:${v}`);
    else if (typeof v === "number") {
      // The number's bits, as 16 hex digits (WASM parses no decimal text).
      bits.setFloat64(0, v);
      parts.push(key, `n:${bits.getUint32(0).toString(16).padStart(8, "0")}${bits.getUint32(4).toString(16).padStart(8, "0")}`);
    }
    else if (typeof v === "string") parts.push(key, `s:${v.replaceAll("\\", "\\\\").replaceAll("\0", "\\0")}`);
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

function decodeScene(b: Uint8Array): NebulaScene {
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

/** Builds the nebula's command buffer and externals in WASM, without rendering (for checks and benchmarks). */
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
  return renderNebulaWith(await loadPigment(), opts);
}

/** renderNebula with a given API (as `loadPigment` or `prepare` loaded it). */
export async function renderNebulaWith(api: PigmentApi, opts: NebulaOptions): Promise<Uint8Array> {
  const out = outCode(opts);
  const r = api.nebula(wire(opts.params, opts.seed), utf8.encode(opts.preset ?? ""), frame(opts), out, opts.quality ?? "turbo", opts.encode ?? "speed", !!opts.alpha);
  if (!r.scene) return r.bytes;
  return renderScene(api, decodeScene(r.bytes), opts, out);
}
