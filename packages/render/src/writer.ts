// CommandWriter: writes the PGM1 command buffer (docs/command-buffer.md), one method per Rust
// `SceneBuilder` method (crates/pigment-render/src/builder.rs), taking the same already resolved
// values. For the same calls it writes the same bytes; `test/writer.test.ts` checks that against
// `fixtures/scene-all-ops.bin`, which the Rust builder writes. PigmentCanvas resolves the Canvas
// contract (hex colours, defaults, box units, `d` strings) into these calls.

import type { Matrix, Region } from "./canvas.js";

/** Straight alpha RGBA, each 0..1. */
export type Rgba = readonly [number, number, number, number];

/** Absolute path segments: verbs 0 move, 1 line, 2 quad, 3 cubic, 4 close; coords packed in order. */
export interface PathData { verbs: number[]; coords: number[] }

export type WShape =
  | { kind: "rect"; x: number; y: number; w: number; h: number; rx: number }
  | { kind: "ellipse"; cx: number; cy: number; rx: number; ry: number }
  | { kind: "path"; fillRule: number; path: PathData };

export interface WStop { offset: number; color: Rgba }

export type WPaint =
  | { kind: "solid"; color: Rgba }
  | { kind: "linear"; x1: number; y1: number; x2: number; y2: number; spread: number; transform?: Matrix; stops: WStop[] }
  | { kind: "radial"; cx: number; cy: number; r: number; fx: number; fy: number; spread: number; transform?: Matrix; stops: WStop[] };

/** cap: 0 butt, 1 round, 2 square. join: 0 miter, 1 round, 2 bevel. */
export interface WStroke { width: number; cap: number; join: number; dash: number[]; dashOffset: number }

/** colorSpace: 0 srgb, 1 linear. */
export interface WGroup { opacity: number; region?: Region; transform?: Matrix; blur: number; colorMatrix?: number[]; colorSpace: number; hasMask: boolean }

/** kind: 0 turbulence, 1 fractalNoise. */
export interface WSource { kind: number; fx: number; fy: number; octaves: number; seed: number; stitch: boolean }
export interface WLayer { source: number; matrix: number[]; opacity: number; blur: number }
export interface WNoise { sources: WSource[]; layers: WLayer[]; region: Region; colorSpace: number; opacity: number }
export interface WGrain { source: WSource; matrix: number[]; tileW: number; tileH: number; colorSpace: number; opacity: number }

/** Most containers (group body, mask body, noise shape body) open at once: `cmd::MAX_DEPTH`. */
export const MAX_DEPTH = 256;

const OP = { END: 0, BEGIN_GROUP: 1, BEGIN_MASK: 2, END_MASK: 3, END_GROUP: 5, FILL: 10, STROKE: 11, NOISE_LAYERS: 12, GRAIN: 13, END_SHAPE: 14, EXTERNAL: 15 } as const;
const COORDS = [2, 2, 4, 6, 0];

type Open = "group" | "mask" | "shape";

/**
 * The buffer the last finished writer grew to, kept for the next one, so a scene built again (each
 * request of a Worker) does not grow a fresh buffer from 1 KB by doubling, allocating and copying
 * each step. A writer takes it at construction and gives it back at `finish` (after copying its
 * bytes out); a writer made while another holds it allocates its own, so writers in progress at
 * the same time never share one.
 */
let spare: Uint8Array | undefined;
/** The largest buffer kept for reuse (16 MiB): past it, a big scene's buffer goes to the GC. */
const SPARE_MAX = 16 << 20;

export class CommandWriter {
  private buf: Uint8Array;
  private view: DataView;
  private len = 0;
  private nextSlot = 0;
  private open: Open[] = [];
  private depth = 0;

  constructor(readonly width: number, readonly height: number, viewX = 0, viewY = 0) {
    this.buf = spare ?? new Uint8Array(1024);
    spare = undefined;
    this.view = new DataView(this.buf.buffer);
    this.u8(0x50); this.u8(0x47); this.u8(0x4d); this.u8(0x31);
    this.u32(width);
    this.u32(height);
    this.f32(viewX);
    this.f32(viewY);
  }

  fill(shape: WShape, paint: WPaint, opacity: number, transform?: Matrix): void {
    this.u8(OP.FILL);
    this.shape(shape);
    this.paint(paint);
    this.f32(opacity);
    this.optMatrix(transform);
  }

  /**
   * `fill` of an ellipse (`kind` 2: cx, cy, rx, ry; `e` unused) or a rect (`kind` 1: x, y, w, h, rx)
   * in a solid colour, opacity 1, no transform: the same bytes, without the shape and paint objects.
   * A number that is not finite goes through `fill`, which throws part way as it always has.
   */
  fillSolid(kind: 1 | 2, a: number, b: number, c: number, d: number, e: number, r: number, g: number, bl: number, alpha: number): void {
    // `v - v === 0` is Number.isFinite for a number, without a call (cold code is interpreted).
    if (!(a - a === 0 && b - b === 0 && c - c === 0 && d - d === 0 && e - e === 0 && alpha - alpha === 0)) {
      const shape: WShape = kind === 1 ? { kind: "rect", x: a, y: b, w: c, h: d, rx: e } : { kind: "ellipse", cx: a, cy: b, rx: c, ry: d };
      this.fill(shape, { kind: "solid", color: [r, g, bl, alpha] }, 1);
      return;
    }
    // Op, shape kind, 4 or 5 numbers, paint kind, 4 channels, opacity, no transform.
    const n = kind === 1 ? 44 : 40;
    if (this.len + n > this.buf.length) this.reserve(n);
    const v = this.view;
    let at = this.len;
    this.buf[at] = OP.FILL;
    this.buf[at + 1] = kind;
    v.setFloat32(at + 2, a, true);
    v.setFloat32(at + 6, b, true);
    v.setFloat32(at + 10, c, true);
    v.setFloat32(at + 14, d, true);
    at += 18;
    if (kind === 1) { v.setFloat32(at, e, true); at += 4; }
    this.buf[at] = 1;
    v.setFloat32(at + 1, r, true);
    v.setFloat32(at + 5, g, true);
    v.setFloat32(at + 9, bl, true);
    v.setFloat32(at + 13, alpha, true);
    v.setFloat32(at + 17, 1, true);
    this.buf[at + 21] = 0;
    this.len = at + 22;
  }

  stroke(shape: WShape, paint: WPaint, style: WStroke, opacity: number, transform?: Matrix): void {
    this.u8(OP.STROKE);
    this.shape(shape);
    this.paint(paint);
    this.f32(style.width);
    this.u8(style.cap);
    this.u8(style.join);
    const dash = style.dash;
    this.u32(dash.length);
    for (let i = 0; i < dash.length; i++) this.f32(dash[i]!);
    this.f32(style.dashOffset);
    this.f32(opacity);
    this.optMatrix(transform);
  }

  /** Opens a group. With `hasMask`, call `beginMask`, the mask ops and `endMask` next, then the children, then `endGroup`. */
  beginGroup(g: WGroup): void {
    this.push("group");
    this.u8(OP.BEGIN_GROUP);
    this.f32(g.opacity);
    if (g.region) { this.u8(1); this.region(g.region); } else this.u8(0);
    this.optMatrix(g.transform);
    this.f32(g.blur);
    if (g.colorMatrix) { this.u8(1); this.colorMatrix(g.colorMatrix); } else this.u8(0);
    this.u8(g.colorSpace);
    this.u8(g.hasMask ? 1 : 0);
  }

  beginMask(): void {
    this.push("mask");
    this.u8(OP.BEGIN_MASK);
  }

  endMask(): void {
    this.pop("mask");
    this.u8(OP.END_MASK);
  }

  endGroup(): void {
    this.pop("group");
    this.u8(OP.END_GROUP);
  }

  /** Opens noise layers; the ops that follow, up to `endShape`, draw the shape whose alpha they use. */
  beginNoiseLayers(o: WNoise): void {
    this.push("shape");
    this.u8(OP.NOISE_LAYERS);
    const { sources, layers } = o;
    this.u32(sources.length);
    for (let i = 0; i < sources.length; i++) this.source(sources[i]!);
    this.u32(layers.length);
    for (let i = 0; i < layers.length; i++) {
      const l = layers[i]!;
      this.u32(l.source);
      this.colorMatrix(l.matrix);
      this.f32(l.opacity);
      this.f32(l.blur);
    }
    this.region(o.region);
    this.u8(o.colorSpace);
    this.f32(o.opacity);
  }

  endShape(): void {
    this.pop("shape");
    this.u8(OP.END_SHAPE);
  }

  grain(g: WGrain): void {
    this.u8(OP.GRAIN);
    this.source(g.source);
    this.colorMatrix(g.matrix);
    this.f32(g.tileW);
    this.f32(g.tileH);
    this.u8(g.colorSpace);
    this.f32(g.opacity);
  }

  /** Host drawn content inside `bounds` (integer output pixels). Returns its slot: 0, 1, 2, ... in call order. */
  external(bounds: Region): number {
    const slot = this.nextSlot++;
    this.u8(OP.EXTERNAL);
    this.u32(slot);
    this.region(bounds);
    return slot;
  }

  /** Writes End and returns the bytes. */
  finish(): Uint8Array {
    if (this.open.length) throw new Error(`command buffer: ${this.open.length} container(s) still open`);
    this.u8(OP.END);
    const out = this.buf.slice(0, this.len);
    // Bytes past `len` are never read (every write reserves first), so the buffer goes back as is.
    if (this.buf.length <= SPARE_MAX && (spare === undefined || spare.length < this.buf.length)) spare = this.buf;
    // This writer no longer holds the buffer it gave back: anything written after (a second
    // `finish`) goes past the end of `out`, so it grows into a new buffer and `out` is untouched.
    this.buf = out;
    this.view = new DataView(out.buffer);
    return out;
  }

  private push(kind: Open): void {
    // A group's mask and children are at the same depth: the mask does not add one.
    const deeper = kind !== "mask";
    if (deeper && this.depth >= MAX_DEPTH) throw new Error(`command buffer: nesting deeper than ${MAX_DEPTH} (depth)`);
    this.open.push(kind);
    if (deeper) this.depth++;
  }

  private pop(kind: Open): void {
    if (this.open.at(-1) !== kind) throw new Error(`command buffer: closing a ${kind} that is not the innermost open container`);
    this.open.pop();
    if (kind !== "mask") this.depth--;
  }

  private reserve(n: number): void {
    if (this.len + n <= this.buf.length) return;
    let size = this.buf.length * 2;
    while (size < this.len + n) size *= 2;
    const next = new Uint8Array(size);
    next.set(this.buf.subarray(0, this.len));
    this.buf = next;
    this.view = new DataView(next.buffer);
  }

  private u8(v: number): void {
    this.reserve(1);
    this.buf[this.len++] = v;
  }

  private u32(v: number): void {
    if (!Number.isInteger(v) || v < 0 || v > 0xffffffff) throw new Error(`command buffer: ${v} is not a u32`);
    this.reserve(4);
    this.view.setUint32(this.len, v, true);
    this.len += 4;
  }

  private i32(v: number): void {
    this.reserve(4);
    this.view.setInt32(this.len, v, true);
    this.len += 4;
  }

  private f32(v: number): void {
    if (!Number.isFinite(v)) throw new Error(`command buffer: ${v} is not a finite number`);
    this.reserve(4);
    this.view.setFloat32(this.len, v, true);
    this.len += 4;
  }

  private region(r: Region): void {
    this.f32(r.x); this.f32(r.y); this.f32(r.w); this.f32(r.h);
  }

  private optMatrix(m?: Matrix): void {
    if (!m) { this.u8(0); return; }
    this.u8(1);
    for (let i = 0; i < m.length; i++) this.f32(m[i]!);
  }

  private colorMatrix(m: readonly number[]): void {
    if (m.length !== 20) throw new Error(`colour matrix: needs 20 numbers, got ${m.length}`);
    for (let i = 0; i < 20; i++) this.f32(m[i]!);
  }

  private color(c: Rgba): void {
    for (let i = 0; i < c.length; i++) this.f32(c[i]!);
  }

  private source(s: WSource): void {
    this.u8(s.kind);
    this.f32(s.fx);
    this.f32(s.fy);
    this.u32(s.octaves);
    this.i32(s.seed);
    this.u8(s.stitch ? 1 : 0);
  }

  private shape(s: WShape): void {
    switch (s.kind) {
      case "rect":
        this.u8(1);
        this.f32(s.x); this.f32(s.y); this.f32(s.w); this.f32(s.h); this.f32(s.rx);
        return;
      case "ellipse":
        this.u8(2);
        this.f32(s.cx); this.f32(s.cy); this.f32(s.rx); this.f32(s.ry);
        return;
      case "path": {
        this.u8(3);
        this.u8(s.fillRule);
        const { verbs, coords } = s.path;
        this.u32(verbs.length);
        let k = 0;
        for (let j = 0; j < verbs.length; j++) {
          const v = verbs[j]!;
          this.u8(v);
          const n = COORDS[v];
          if (n === undefined) throw new Error(`path: unknown verb ${v}`);
          for (let i = 0; i < n; i++) this.f32(coords[k++]!);
        }
        return;
      }
    }
  }

  private gradientTail(spread: number, transform: Matrix | undefined, stops: WStop[]): void {
    this.u8(spread);
    this.optMatrix(transform);
    this.u32(stops.length);
    for (let i = 0; i < stops.length; i++) {
      const s = stops[i]!;
      this.f32(s.offset);
      this.color(s.color);
    }
  }

  private paint(p: WPaint): void {
    switch (p.kind) {
      case "solid":
        this.u8(1);
        this.color(p.color);
        return;
      case "linear":
        this.u8(2);
        this.f32(p.x1); this.f32(p.y1); this.f32(p.x2); this.f32(p.y2);
        this.gradientTail(p.spread, p.transform, p.stops);
        return;
      case "radial":
        this.u8(3);
        this.f32(p.cx); this.f32(p.cy); this.f32(p.r); this.f32(p.fx); this.f32(p.fy);
        this.gradientTail(p.spread, p.transform, p.stops);
        return;
    }
  }
}
