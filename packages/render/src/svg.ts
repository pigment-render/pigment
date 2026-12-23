// renderSvg: SVG text in, PNG (or RGBA) out, with Pigment's own SVG reader (crates/pigment-svg)
// compiled into WASM. Stage 2 milestone 1: the path Seedwall's generators take (each one's
// `render` returns SVG text), with no Canvas calls in JS.
//
// pigment-svg converts the text to a Pigment command buffer and the renderer draws it, in one WASM
// call. Text is laid out with the fonts given to `registerFont` (none are built in). What the
// reader does not support (today: text without a registered font, general `pattern`, filter primitives
// beyond the nebula graph; docs/svg/README.md) is skipped and listed in `unsupported` (and in
// `warnings`, which also lists notes such as invalid values skipped as the spec skips them). With
// `strict: true` a document with anything unsupported rejects instead, so a host can fall back.
// Every rejection is a `PigmentSvgError` with a `code`: "invalid" (not XML, no `<svg>` root, no
// valid size, bad options), "unsupported" (strict), "budget" (planSvg: over the CPU budget even
// in the most strips) or "internal" (a bug: the reader wrote something the renderer refused, or
// the WASM trapped; the instance is replaced before the next call).
//
// planSvg is the CPU guard for Cloudflare Workers Free (10 ms of CPU per request): it predicts
// the render's cost from the commands (`pigment_render::cost`, weighed by the model fitted in
// svg-cost-model.ts) and picks how many strips to split it into (one per request). It reads the
// SVG once and returns the commands, which each strip renders from (renderSvgCommandsStrip).
//
// Its own entry, `@pigment/render/svg`, with its own WASM build: the svg variant of
// scripts/build-wasm.sh (`wasm/svg/{node,web}/`, the renderer plus pigment-svg), so the root entry
// and its build carry none of it. In Node it loads the Node build; elsewhere the web build, from
// `{ module }` (Cloudflare Workers: the compiled `wasm/svg/web/pigment_wasm_bg.wasm`) or fetched
// next to its glue. Loaded once and cached; separate from the default and nebula instances.

import { bindApi, type PigmentApi } from "../wasm/api.mjs";
import { COST_MODEL } from "./svg-cost-model.js";
import { splitRows } from "./strips.js";

/** Why a call rejected: see the module comment. */
export type PigmentSvgErrorCode = "invalid" | "unsupported" | "budget" | "internal";

export class PigmentSvgError extends Error {
  readonly code: PigmentSvgErrorCode;
  /** With code "unsupported": the features that would be lost. */
  readonly features: string[];
  constructor(code: PigmentSvgErrorCode, message: string, features: string[] = [], options?: { cause?: unknown }) {
    super(message, options);
    this.name = "PigmentSvgError";
    this.code = code;
    this.features = features;
  }
}

const CODED = /^svg (invalid|unsupported|internal): ([\s\S]*)$/;

/** Runs `f`, turning every failure into a PigmentSvgError. */
function guard<T>(f: () => T): T {
  try {
    return f();
  } catch (e) {
    if (e instanceof PigmentSvgError) throw e;
    // A trap (WebAssembly.RuntimeError: a panic or out of memory) leaves the instance broken; the
    // next call renews it (api.mjs).
    if (e instanceof WebAssembly.RuntimeError) throw new PigmentSvgError("internal", `svg internal: the WASM stopped: ${e.message}`, [], { cause: e });
    const message = e instanceof Error ? e.message : String(e);
    const m = CODED.exec(message);
    if (!m) throw new PigmentSvgError("invalid", `svg invalid: ${message}`, [], { cause: e });
    const code = m[1] as "invalid" | "unsupported" | "internal";
    throw new PigmentSvgError(code, message, code === "unsupported" ? m[2]!.split("; ") : [], { cause: e });
  }
}

export interface SvgRenderOptions {
  /** Default "fast". "turbo" is opt in, as in renderToPng. */
  quality?: "fast" | "exact" | "turbo";
  /** Default "speed". */
  encode?: "small" | "speed";
  /** Keep the alpha channel (PNG only; default false). */
  alpha?: boolean;
  /** "png" (default) or "rgba" (premultiplied RGBA8, width x height x 4 bytes). */
  output?: "png" | "rgba";
  /** Reject (code "unsupported") instead of drawing without what pigment-svg cannot draw. Default false. */
  strict?: boolean;
  /**
   * The svg web build (`wasm/svg/web/pigment_wasm_bg.wasm`) as a compiled `WebAssembly.Module` or
   * bytes, for the first call. Cloudflare Workers: pass the Module your `.wasm` import gives.
   * Ignored once a build is loaded.
   */
  module?: WebAssembly.Module | BufferSource;
}

export interface SvgRendered {
  /** The PNG, or the RGBA pixels with `output: "rgba"`. */
  bytes: Uint8Array;
  /** The canvas size in pixels (the document's size, rounded up). */
  width: number;
  height: number;
  /** Everything pigment-svg skipped or approximated, each once, sorted. */
  warnings: string[];
  /** The warnings that lost content (the features `strict` refuses). Empty when everything was drawn. */
  unsupported: string[];
}

export interface SvgLoadOptions {
  /** The compiled svg web build or its bytes. Selects the web build, in any runtime. */
  module?: WebAssembly.Module | BufferSource;
}

const MISSING = "Pigment's svg WASM build is missing: run scripts/build-wasm.sh from the repo root (it writes packages/render/wasm/svg/{web,node}/)";

let nodeApi: Promise<PigmentApi> | undefined;
let webApi: Promise<PigmentApi> | undefined;

const isNode = (): boolean => {
  const p = (globalThis as { process?: { versions?: { node?: string } } }).process;
  return typeof p?.versions?.node === "string";
};

function loadError(e: unknown, notFound: boolean): Error {
  if (notFound) return new Error(MISSING, { cause: e });
  return new Error(`Pigment: loading the svg WASM build failed: ${e instanceof Error ? e.message : String(e)}`, { cause: e });
}

/** A failed load is not cached, so a later call can try again. */
function retryable(p: Promise<PigmentApi>, forget: () => void): Promise<PigmentApi> {
  p.catch(forget);
  return p;
}

/**
 * The svg build (the whole renderer plus pigment-svg), loaded once: the Node build in Node, else
 * the web build (from `module`, or fetched). A web build loaded earlier wins, as in `loadPigment`.
 */
export function loadSvg(opts: SvgLoadOptions = {}): Promise<PigmentApi> {
  if (opts.module === undefined && webApi) return webApi;
  if (opts.module === undefined && isNode()) return (nodeApi ??= retryable(loadNode(), () => (nodeApi = undefined)));
  return (webApi ??= retryable(loadWeb(opts.module), () => (webApi = undefined)));
}

async function loadNode(): Promise<PigmentApi> {
  // A computed specifier keeps browser bundlers from pulling in a Node builtin.
  const builtin = "node:module";
  const { createRequire } = (await import(builtin)) as { createRequire(from: string): (id: string) => unknown };
  let wasm: unknown;
  try {
    wasm = createRequire(import.meta.url)("../wasm/svg/node/pigment_wasm.js");
  } catch (e) {
    throw loadError(e, (e as { code?: string }).code === "MODULE_NOT_FOUND");
  }
  return bindApi(wasm);
}

async function loadWeb(module?: WebAssembly.Module | BufferSource): Promise<PigmentApi> {
  let glue: { default(module?: WebAssembly.Module | BufferSource): Promise<unknown> };
  try {
    // @ts-ignore: generated by scripts/build-wasm.sh, absent until it runs.
    glue = (await import("../wasm/svg/web/pigment_wasm.js")) as typeof glue;
  } catch (e) {
    const code = (e as { code?: string }).code;
    throw loadError(e, code === "ERR_MODULE_NOT_FOUND" || /Cannot find module|Failed to fetch dynamically imported module/.test(String(e)));
  }
  return bindApi(await glue.default(module));
}

const outCode = (o: SvgRenderOptions): 1 | 2 => {
  const out = o.output ?? "png";
  if (out !== "png" && out !== "rgba") throw new PigmentSvgError("invalid", `svg invalid: output must be "png" or "rgba", got "${String(out)}"`);
  return out === "png" ? 1 : 2;
};

const textArg = (svg: unknown): string => {
  if (typeof svg !== "string") throw new PigmentSvgError("invalid", `svg invalid: the document must be a string, got ${svg === null ? "null" : typeof svg}`);
  return svg;
};

type Raw = { width: number; height: number; warnings: string[]; unsupported: string[]; bytes: Uint8Array | Float64Array; costs?: Float64Array };
const rendered = (r: Raw): SvgRendered => ({ bytes: r.bytes as Uint8Array, width: r.width, height: r.height, warnings: r.warnings, unsupported: r.unsupported });

/** SVG text as a PNG (or RGBA), read and rendered in one WASM call. Rejects on malformed SVG or bad options. */
export async function renderSvg(svg: string, opts: SvgRenderOptions = {}): Promise<SvgRendered> {
  return renderSvgWith(await loadSvg({ module: opts.module }), svg, opts);
}

/** renderSvg with a given API: the svg build, as `loadSvg` loaded it. Synchronous. */
export function renderSvgWith(api: PigmentApi, svg: string, opts: SvgRenderOptions = {}): SvgRendered {
  return guard(() => rendered(api.svg(textArg(svg), outCode(opts), opts.quality ?? "fast", opts.encode ?? "speed", !!opts.alpha, undefined, !!opts.strict)));
}

export interface SvgFont {
  /** The font's first family name (what `font-family` matches, case ignored). */
  family: string;
  style: "normal" | "italic" | "oblique";
  weight: number;
}

/**
 * Adds a font for SVG text to the svg build: a `.ttf` (TrueType outlines), as bytes. Text is laid
 * out only with fonts added here (no system fonts, and none built in): `font-family` picks among
 * them as CSS does, and a character the picked font lacks comes from the first font added that has
 * it. Text whose family matches none of them is skipped and listed in `unsupported` (so `strict`
 * rejects it with code "unsupported"). Add each font once per isolate (the instance keeps them);
 * in a Worker, before the first render, from bytes fetched once or bundled with the Worker.
 * Rejects with code "invalid" for bytes that are not a TrueType font.
 */
export async function registerFont(bytes: Uint8Array, opts: SvgLoadOptions = {}): Promise<SvgFont> {
  return registerFontWith(await loadSvg(opts), bytes);
}

/** registerFont with a given API (the svg build). Synchronous. */
export function registerFontWith(api: PigmentApi, bytes: Uint8Array): SvgFont {
  return guard(() => api.fontAdd(bytes));
}

/**
 * pigment-svg's command buffer for `svg`, without rendering (for checks and benchmarks; the buffer
 * renders with any build's `render`).
 */
export function svgCommands(api: PigmentApi, svg: string): SvgRendered {
  return guard(() => rendered(api.svg(textArg(svg), 0, "fast", "speed", false)));
}

export interface SvgStripOptions extends Omit<SvgRenderOptions, "output"> {
  /** The rows `[y0, y1)` to render, whole numbers with `0 <= y0 < y1 <= height`. */
  rows: [number, number];
}

/**
 * Rows `y0..y1` of the SVG as a strip of its PNG (`stitchStripHeads` / `stitchStrips` in
 * `@pigment/render` join the strips of one picture, in row order, into its PNG), read and rendered
 * in one WASM call. Each strip of one picture must use the same document and options apart from
 * `rows`. For spreading one render over several Worker requests (bench/cloudflare).
 */
export async function renderSvgStrip(svg: string, opts: SvgStripOptions): Promise<SvgRendered> {
  return renderSvgStripWith(await loadSvg({ module: opts.module }), svg, opts);
}

/** renderSvgStrip with a given API: the svg build, as `loadSvg` loaded it. Synchronous. */
export function renderSvgStripWith(api: PigmentApi, svg: string, opts: SvgStripOptions): SvgRendered {
  return guard(() => rendered(api.svg(textArg(svg), 3, opts.quality ?? "fast", opts.encode ?? "speed", !!opts.alpha, opts.rows, !!opts.strict)));
}

/**
 * Rows `y0..y1` as a strip of the PNG, from the command buffer `planSvg` returned (`commands`), so
 * the strip does not read the SVG again: the parent request reads it once and plans, and sends each
 * strip's request the commands. The same bytes as renderSvgStrip of the same rows. Any build renders
 * commands; `api` is usually the svg build the parent used. Synchronous.
 */
export function renderSvgCommandsStrip(api: PigmentApi, commands: Uint8Array, opts: Omit<SvgStripOptions, "strict">): Uint8Array {
  return guard(() => {
    if (!(commands instanceof Uint8Array)) throw new PigmentSvgError("invalid", "svg invalid: commands must be a Uint8Array (planSvg's commands)");
    const rows = opts.rows;
    if (!Array.isArray(rows) || rows.length !== 2) throw new PigmentSvgError("invalid", "svg invalid: rows must be [y0, y1]");
    return api.renderPngStrip(commands, opts.quality ?? "fast", [], opts.encode ?? "speed", !!opts.alpha, rows[0], rows[1]);
  });
}

// ---------- the CPU guard ----------

/** The cost features of `svg` (`pigment_render::cost`): names in `COST_MODEL.names`, order kept. */
export interface SvgCost {
  width: number;
  height: number;
  features: Record<string, number>;
  unsupported: string[];
}

/** Reads `svg` and measures its work, without rendering. */
export function svgCost(api: PigmentApi, svg: string, quality: "fast" | "turbo" = "fast"): SvgCost {
  return guard(() => {
    const r = api.svg(textArg(svg), 4, quality, "speed", false);
    const v = r.bytes as Float64Array;
    if (v.length !== COST_MODEL.names.length) throw new PigmentSvgError("internal", `svg internal: ${v.length} cost features, the model has ${COST_MODEL.names.length}`);
    const features: Record<string, number> = {};
    COST_MODEL.names.forEach((n, i) => (features[n] = v[i]!));
    return { width: r.width, height: r.height, features, unsupported: r.unsupported };
  });
}

export interface PlanOptions {
  /** The CPU limit per request, ms. Default 10 (Workers Free). */
  budgetMs?: number;
  /** The share of the budget a strip may use; the rest is headroom for the request itself and noise. Default 0.7. */
  headroom?: number;
  /** Cloudflare CPU per local ms (the model is fitted on local times). Default COST_MODEL.cfFactor. */
  cfFactor?: number;
  /** The most strips allowed (each is a request; Workers Free allows 50 subrequests). Default 16. */
  maxStrips?: number;
  /** "fast" or "turbo" (default): the model the plan uses. */
  quality?: "fast" | "turbo";
  /**
   * The margin over the model's prediction (default the model's own, covering 95% of every
   * generator's measured strips). A host that serves known generators can pass each one's own
   * (bench/seedwall-cost.mjs writes them: the 95th percentile of that generator's measured over
   * predicted, times 1.25), which is tighter for most and wider for a few.
   */
  margin?: number;
}

export interface SvgPlan {
  width: number;
  height: number;
  /** How many strips, and their rows (renderSvgCommandsStrip's `rows`). 1 means one request renders it all. */
  strips: number;
  rows: [number, number][];
  /** The document's command buffer, read once: each strip renders from it (renderSvgCommandsStrip). */
  commands: Uint8Array;
  /** Predicted CPU of the costliest strip on Cloudflare, ms (local ms times cfFactor), from the commands. */
  predictedMs: number;
  /** Predicted CPU on Cloudflare of reading the SVG into commands, the parent's share, ms. */
  predictedReadMs: number;
  /** Predicted local time of the whole render in one call, ms. */
  predictedLocalMs: number;
  unsupported: string[];
}

/** The command buffer of `svg`, with the cost features of every strip of splitRows(height, k) for k from 1 to `most`, in that order: one read. */
function stripCosts(api: PigmentApi, svg: string, most: number, quality: "fast" | "turbo"): { cost: SvgCost; strips: Record<string, number>[]; commands: Uint8Array } {
  return guard(() => {
    const r = api.svg(textArg(svg), 6, quality, "speed", false, [most, 32]);
    const v = r.costs;
    const n = COST_MODEL.names.length;
    if (!v || v.length % n !== 0 || v.length === 0) throw new PigmentSvgError("internal", `svg internal: ${v?.length ?? 0} strip cost values, not a multiple of ${n}`);
    const strips: Record<string, number>[] = [];
    for (let i = 0; i < v.length; i += n) {
      const f: Record<string, number> = {};
      COST_MODEL.names.forEach((name, j) => (f[name] = v[i + j]!));
      strips.push(f);
    }
    return { cost: { width: r.width, height: r.height, features: strips[0]!, unsupported: r.unsupported }, strips, commands: r.bytes as Uint8Array };
  });
}

/** Predicted local ms of one strip with features `f` under the model's weights (margin not applied). */
function predictLocal(weights: Record<string, number>, f: Record<string, number>): number {
  return Object.entries(weights).reduce((t, [k, v]) => t + v * (f[k] ?? 0), 0);
}

/** Predicted local ms of reading `svgBytes` of SVG into `commandBytes` of commands and `draws` draws (margin not applied). */
function predictRead(svgBytes: number, commandBytes: number, draws: number): number {
  const r = COST_MODEL.read;
  return r.one + (r.svg_kb * svgBytes) / 1024 + (r.commands_kb * commandBytes) / 1024 + r.draws * draws;
}

/**
 * The CPU guard: reads `svg` once into commands, predicts the render's cost from them and picks the
 * fewest strips (whole multiples of 32 rows, as splitRows) whose costliest strip fits the budget.
 * Each strip renders from the returned `commands` (renderSvgCommandsStrip), so none reads the SVG
 * again; the read is the parent's (`predictedReadMs`). Each strip is predicted from its own
 * features (`pigment_render::cost::strip_features`: its rows, the guard rows, the contours that reach
 * them, and the reach of the blurs and noise it makes, as a strip render makes them), weighed by the
 * model fitted on Seedwall's generators (bench/seedwall-cost.mjs), times a margin that covers 95%
 * of the measured strips. Rejects with code "budget" when even `maxStrips` strips would not fit, or
 * reading the SVG alone would not, so the host can fall back instead of being stopped mid-render for
 * CPU. A prediction, not a promise: the host still falls back when a request is stopped for CPU.
 */
export function planSvg(api: PigmentApi, svg: string, opts: PlanOptions = {}): SvgPlan {
  const quality = opts.quality ?? "turbo";
  const model = COST_MODEL[quality];
  const budget = (opts.budgetMs ?? 10) * (opts.headroom ?? 0.7);
  const cf = opts.cfFactor ?? COST_MODEL.cfFactor;
  const maxStrips = Math.max(1, Math.min(64, Math.floor(opts.maxStrips ?? 16)));
  const text = textArg(svg);
  const { cost, strips, commands } = stripCosts(api, text, maxStrips, quality);
  const read = predictRead(new TextEncoder().encode(text).length, commands.length, cost.features.draws ?? 0) * COST_MODEL.read.margin * cf;
  if (read > budget) throw new PigmentSvgError("budget", `svg budget: predicted ${read.toFixed(1)} ms of CPU to read the SVG, over ${budget.toFixed(1)} ms`);
  const margin = opts.margin ?? model.margin;
  if (!(margin > 0 && Number.isFinite(margin))) throw new PigmentSvgError("invalid", `svg invalid: margin must be a positive number, got ${String(opts.margin)}`);
  const ms = (f: Record<string, number>) => predictLocal(model.weights, f) * margin * cf;
  let at = 0;
  let worst = Infinity;
  for (let k = 1; k <= maxStrips; k++) {
    const rows = splitRows(cost.height, k);
    const mine = strips.slice(at, at + rows.length);
    at += rows.length;
    if (mine.length !== rows.length) throw new PigmentSvgError("internal", "svg internal: the strip costs do not match splitRows");
    worst = Math.max(...mine.map(ms));
    if (worst <= budget)
      return { width: cost.width, height: cost.height, strips: rows.length, rows, commands, predictedMs: worst, predictedReadMs: read, predictedLocalMs: predictLocal(model.weights, cost.features), unsupported: cost.unsupported };
    // The height holds no more strips of 32 rows.
    if (rows.length < k) break;
  }
  throw new PigmentSvgError("budget", `svg budget: predicted ${worst.toFixed(1)} ms of CPU in the costliest of ${maxStrips} strips, over ${budget.toFixed(1)} ms`);
}
