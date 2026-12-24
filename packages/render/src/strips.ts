// One picture rendered in horizontal strips (say across several Worker invocations, each with its own CPU
// budget) and stitched into one PNG without re-encoding (Task 11 round 23).
//
// Each strip reads the whole scene (the same command buffer as renderToPng) and renders only its rows:
// the canvas's rows, and each layer's rows the strip needs with a blur's reach around them, in every
// quality (stage 2). Work every strip repeats: reading and flattening the geometry, Fast's coarse-grid
// blur layers and the coarse frame's prefix, and the reach of blurs and noise. The rows come out as the
// whole render's within a few levels on a few pixels (geometry moved to the strip's rows rounds
// differently in f32; docs/svg/README.md, "Strips"). It returns them as a strip: the rows' part of
// the PNG's zlib stream (deflate blocks, none final) with their checksums. `stitchStrips` joins strips, in
// row order, into the PNG; `stitchStripParts` gives the PNG as parts without copying the strips' blocks
// (for a Worker that answers with `new Response(new Blob([head, ...bodies, tail]))`).

import type { Canvas } from "./canvas.js";
import { loadPigment, type ExternalImage } from "./load.js";
import { PigmentCanvas } from "./pigment-canvas.js";
import type { RenderPngOptions } from "./render.js";

/** A strip's header, as `renderStripPng` writes it (the strip format in crates/pigment-render/src/encode.rs). */
export interface StripHeader {
  width: number;
  height: number;
  y0: number;
  y1: number;
  alpha: boolean;
  /** The "small" encode (filtered, compressed); otherwise "speed" (stored rows). */
  small: boolean;
  /** Bytes of the deflate blocks after the header. */
  bodyLength: number;
}

/** A strip's header length in bytes. */
export const STRIP_HEADER = 40;

/**
 * `n` row ranges `[y0, y1)` covering `0..height` in order, as even as whole multiples of `align` rows
 * allow (the coarse frame draws in bands of 32 rows: a strip edge inside a band draws that band's stars
 * twice). Fewer ranges when the height has fewer than `n` multiples of `align`; never an empty one.
 */
export function splitRows(height: number, n: number, align = 32): [number, number][] {
  if (!Number.isInteger(height) || height < 1) throw new Error(`splitRows: height must be a positive integer, got ${height}`);
  if (!Number.isInteger(n) || n < 1) throw new Error(`splitRows: n must be a positive integer, got ${n}`);
  if (!Number.isInteger(align) || align < 1) throw new Error(`splitRows: align must be a positive integer, got ${align}`);
  const units = Math.ceil(height / align);
  const k = Math.min(n, units);
  const out: [number, number][] = [];
  for (let i = 0; i < k; i++) {
    const y0 = Math.min(height, Math.round((units * i) / k) * align);
    const y1 = Math.min(height, Math.round((units * (i + 1)) / k) * align);
    if (y1 > y0) out.push([y0, y1]);
  }
  return out;
}

/** Reads a strip's header. Throws on anything that is not a strip. */
export function readStripHeader(strip: Uint8Array): StripHeader {
  if (!(strip instanceof Uint8Array) || strip.length < STRIP_HEADER) throw new Error("not a Pigment strip");
  const magic = String.fromCharCode(strip[0]!, strip[1]!, strip[2]!, strip[3]!);
  if (magic !== "PGS1") throw new Error("not a Pigment strip");
  const dv = new DataView(strip.buffer, strip.byteOffset, STRIP_HEADER);
  const u = (i: number) => dv.getUint32(4 + 4 * i, true);
  const flags = u(4);
  return { width: u(0), height: u(1), y0: u(2), y1: u(3), alpha: (flags & 1) !== 0, small: (flags & 2) !== 0, bodyLength: u(8) };
}

export interface RenderStripOptions extends RenderPngOptions {
  /** The rows `[y0, y1)` to render, `0 <= y0 < y1 <= height`. */
  rows: [number, number];
}

/**
 * Draws the scene (as `renderToPng` does) and renders rows `y0..y1` as a strip of its PNG. Each strip of
 * one picture must use the same draw, size and options apart from `rows`. Each strip draws its own rows
 * (and a blur's reach around them), so n strips cost about one full render plus each strip's repeated work.
 */
export async function renderStripPng(draw: (c: Canvas) => void, size: { width: number; height: number }, opts: RenderStripOptions): Promise<Uint8Array> {
  const [y0, y1] = opts.rows;
  const view = opts.view ?? { x: 0, y: 0 };
  const c = new PigmentCanvas(size.width, size.height, view);
  draw(c);
  const { cmds, externals } = c.finish();
  const api = await loadPigment();
  const images: ExternalImage[] = [];
  for (const { svgMarkup, bounds } of externals) {
    const rgba = bounds.w > 0 && bounds.h > 0 ? await opts.rasterizeExternal(svgMarkup, { ...bounds }) : new Uint8Array(0);
    images.push({ rgba, ...bounds });
  }
  return api.renderPngStrip(cmds, opts.quality ?? "fast", images, opts.encode ?? "small", opts.alpha ?? false, y0, y1);
}

/** One PNG from strips in row order (every row exactly once). The strips' blocks are copied, not re-encoded. */
export async function stitchStrips(strips: Uint8Array[]): Promise<Uint8Array> {
  return (await loadPigment()).stitchPng(strips);
}

/**
 * The PNG as `head`, each of `bodies` (views into the strips), `tail`, in that order. Only the strips'
 * headers go through WASM, so this costs next to nothing; join the parts where the bytes go (a Blob, a
 * stream, a file).
 */
export async function stitchStripParts(strips: Uint8Array[]): Promise<{ head: Uint8Array; tail: Uint8Array; bodies: Uint8Array[] }> {
  return (await loadPigment()).stitchParts(strips);
}

/**
 * The PNG's `head` and `tail` from the strips' 40-byte headers alone, in row order: the PNG is `head`, each
 * strip's blocks (its bytes after the header), `tail`. For a Worker that pipes the blocks from where they
 * arrive into the response without holding them (bench/cloudflare/worker.ts). A strip whose blocks are not
 * the length its header says makes a broken PNG, and checking only the total is not enough (one body short
 * and another long by the same count still add up): check each strip's blocks against its own header's
 * length. The Worker (bench/cloudflare/worker.ts) has each child check its own blocks against its header
 * before it answers (it holds the whole strip, so this costs nothing), compares each child's Content-Length
 * when it arrives, and checks the total with a FixedLengthStream; a check per chunk in the parent costs it
 * tens of ms of CPU on Cloudflare. For the nebula, `renderNebulaStrip` (`@pigment/render/nebula`) makes
 * the strips with the scene built in WASM.
 */
export async function stitchStripHeads(headers: Uint8Array[]): Promise<{ head: Uint8Array; tail: Uint8Array }> {
  return (await loadPigment()).stitchHeads(headers);
}
