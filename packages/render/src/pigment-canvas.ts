// PigmentCanvas: the Canvas contract written as a PGM1 command buffer for the Rust renderer.
// It resolves what the format leaves to the writer (docs/command-buffer.md, "What the writer
// resolves"): hex colours and opacities to straight RGBA, defaults, box units into the gradient
// transform, `d` strings and PathBuilder callbacks into absolute segments, and external bounds
// into integer output pixels. Numbers go through the same rounding as SvgCanvas (`num.ts`), so
// both adapters draw the same scene.

import type { Canvas, ColorSpace, DrawOpts, GroupOpts, Matrix, NoiseLayer, NoiseSource, Paint, Region, Shape, Stop, StrokeStyle } from "./canvas.js";
import { parseColor, parseRgb } from "./color.js";
import { q, qf, solidOpacity } from "./num.js";
import { parsePath, pathBounds, PathRecorder } from "./path.js";
import { CommandWriter, type WPaint, type WShape, type WSource, type WStop } from "./writer.js";

/** One external of a finished scene: its markup and its integer output-pixel bounds (its slot is its index). */
export interface ExternalRequest { svgMarkup: string; bounds: Region }

const SPREAD = { pad: 0, reflect: 1, repeat: 2 } as const;
const CAP = { butt: 0, round: 1, square: 2 } as const;
const JOIN = { miter: 0, round: 1, bevel: 2 } as const;

export const colorSpaceCode = (c: ColorSpace | undefined): number => (c === "srgb" ? 0 : 1);

const matrix = (m: Matrix | undefined): Matrix | undefined => (m ? ([...m] as Matrix) : undefined);

/** `a` after `b`: the matrix of applying `b` first, then `a` (SVG's `a * b`). */
export const multiply = (a: Matrix, b: Matrix): Matrix => [
  a[0] * b[0] + a[2] * b[1],
  a[1] * b[0] + a[3] * b[1],
  a[0] * b[2] + a[2] * b[3],
  a[1] * b[2] + a[3] * b[3],
  a[0] * b[4] + a[2] * b[5] + a[4],
  a[1] * b[4] + a[3] * b[5] + a[5],
];

export function colorMatrix(m: readonly number[]): number[] {
  if (!Array.isArray(m) || m.length !== 20) throw new Error(`colour matrix: needs 20 numbers, got ${Array.isArray(m) ? m.length : typeof m}`);
  return m.map(q);
}

/** Throws for a group transform together with blur or a colour matrix (the renderer rejects it too). */
export function checkGroup(opts: GroupOpts): void {
  if (opts.transform && ((opts.blur ?? 0) > 0 || opts.colorMatrix)) {
    throw new Error("group: a transform cannot go with blur or colorMatrix (draw the children transformed instead)");
  }
}

export class PigmentCanvas implements Canvas {
  private readonly out: CommandWriter;
  private readonly externals: ExternalRequest[] = [];
  /** Enclosing groups with a transform: externals are output pixels and cannot follow one. */
  private transformed = 0;
  private readonly view: { x: number; y: number };

  constructor(readonly width: number, readonly height: number, view: { x: number; y: number } = { x: 0, y: 0 }) {
    for (const [k, v] of [["width", width], ["height", height]] as const) {
      if (!Number.isInteger(v) || v < 1 || v > 8192) throw new Error(`canvas size: ${k} must be an integer 1 to 8192, got ${v}`);
    }
    if (!Number.isFinite(view.x) || !Number.isFinite(view.y)) throw new Error("view: x and y must be finite");
    this.view = { x: view.x, y: view.y };
    this.out = new CommandWriter(width, height, view.x, view.y);
  }

  fill(shape: Shape, paint: Paint, opts?: DrawOpts): void {
    // The common case (most of a scene's fills: stars, dots), written without its objects. A fresh
    // request runs this in V8's interpreter, where each call costs more than its arithmetic, so q()
    // is written out (the same expression) and solidOpacity is skipped when neither opacity is set
    // (it gives 1 then).
    if (paint.kind === "solid" && (opts == null || !opts.transform)) {
      if (shape.kind === "ellipse") {
        const rgb = parseRgb(paint.color);
        const po = paint.opacity, dop = opts == null ? undefined : opts.opacity;
        const alpha = po === undefined && dop === undefined ? 1 : solidOpacity(po, dop);
        this.out.fillSolid(2, Math.round(shape.cx * 100) / 100, Math.round(shape.cy * 100) / 100, Math.round(shape.rx * 100) / 100, Math.round(shape.ry * 100) / 100, 0, rgb[0], rgb[1], rgb[2], alpha);
        return;
      }
      if (shape.kind === "rect") {
        const rgb = parseRgb(paint.color);
        const po = paint.opacity, dop = opts == null ? undefined : opts.opacity;
        const alpha = po === undefined && dop === undefined ? 1 : solidOpacity(po, dop);
        this.out.fillSolid(1, q(shape.x), q(shape.y), q(shape.w), q(shape.h), q(shape.rx ?? 0), rgb[0], rgb[1], rgb[2], alpha);
        return;
      }
    }
    const s = this.shape(shape);
    const [p, opacity] = this.paintAndOpacity(paint, s, opts?.opacity);
    this.out.fill(s, p, opacity, matrix(opts?.transform));
  }

  stroke(shape: Shape, paint: Paint, style: StrokeStyle, opts?: DrawOpts): void {
    const s = this.shape(shape);
    const [p, opacity] = this.paintAndOpacity(paint, s, opts?.opacity);
    this.out.stroke(
      s,
      p,
      {
        width: q(style.width),
        cap: CAP[style.cap ?? "butt"],
        join: JOIN[style.join ?? "miter"],
        dash: (style.dash ?? []).map(q),
        dashOffset: q(style.dashOffset ?? 0),
      },
      opacity,
      matrix(opts?.transform),
    );
  }

  group(opts: GroupOpts, body: (c: Canvas) => void): void {
    checkGroup(opts);
    this.out.beginGroup({
      opacity: q(opts.opacity ?? 1),
      region: opts.region && region(opts.region),
      transform: matrix(opts.transform),
      blur: q(opts.blur ?? 0),
      colorMatrix: opts.colorMatrix && colorMatrix(opts.colorMatrix),
      colorSpace: colorSpaceCode(opts.colorSpace),
      hasMask: !!opts.mask,
    });
    if (opts.mask) {
      this.out.beginMask();
      opts.mask(this);
      this.out.endMask();
    }
    if (opts.transform) this.transformed++;
    try {
      body(this);
    } finally {
      if (opts.transform) this.transformed--;
    }
    this.out.endGroup();
  }

  noiseLayers(
    opts: { sources: NoiseSource[]; layers: NoiseLayer[]; region: Region; colorSpace?: ColorSpace; opacity?: number },
    shape: (c: Canvas) => void,
  ): void {
    this.out.beginNoiseLayers({
      sources: opts.sources.map(source),
      layers: opts.layers.map((l) => {
        if (!Number.isInteger(l.source) || l.source < 0 || l.source >= opts.sources.length) throw new Error(`noiseLayers: layer source ${l.source} is not one of the ${opts.sources.length} sources`);
        return { source: l.source, matrix: colorMatrix(l.matrix), opacity: q(l.opacity ?? 1), blur: q(l.blur ?? 0) };
      }),
      region: region(opts.region),
      colorSpace: colorSpaceCode(opts.colorSpace),
      opacity: q(opts.opacity ?? 1),
    });
    shape(this);
    this.out.endShape();
  }

  grain(opts: { source: NoiseSource; matrix: number[]; tile: { w: number; h: number }; colorSpace?: ColorSpace; opacity?: number }): void {
    this.out.grain({
      source: source(opts.source),
      matrix: colorMatrix(opts.matrix),
      tileW: q(opts.tile.w),
      tileH: q(opts.tile.h),
      colorSpace: colorSpaceCode(opts.colorSpace),
      opacity: q(opts.opacity ?? 1),
    });
  }

  /** Ruling R1: bounds become output pixels (scene minus view), rounded outward, clamped to the canvas. */
  external(svgMarkup: string, bounds: Region): void {
    if (this.transformed) throw new Error("external: not allowed inside a group with a transform (its bounds are output pixels)");
    const { x: vx, y: vy } = this.view;
    const clampX = (v: number) => Math.min(this.width, Math.max(0, v));
    const clampY = (v: number) => Math.min(this.height, Math.max(0, v));
    const x0 = clampX(Math.floor(bounds.x - vx)), y0 = clampY(Math.floor(bounds.y - vy));
    const x1 = clampX(Math.ceil(bounds.x + bounds.w - vx)), y1 = clampY(Math.ceil(bounds.y + bounds.h - vy));
    if (![x0, y0, x1, y1].every(Number.isFinite)) throw new Error("external: bounds must be finite");
    const b: Region = { x: x0, y: y0, w: Math.max(0, x1 - x0), h: Math.max(0, y1 - y0) };
    this.out.external(b);
    this.externals.push({ svgMarkup, bounds: b });
  }

  /** Closes the buffer: the command bytes and the externals in slot order. */
  finish(): { cmds: Uint8Array; externals: ExternalRequest[] } {
    return { cmds: this.out.finish(), externals: this.externals };
  }

  private shape(s: Shape): WShape {
    switch (s.kind) {
      case "rect":
        return { kind: "rect", x: q(s.x), y: q(s.y), w: q(s.w), h: q(s.h), rx: q(s.rx ?? 0) };
      case "ellipse":
        return { kind: "ellipse", cx: q(s.cx), cy: q(s.cy), rx: q(s.rx), ry: q(s.ry) };
      case "path": {
        let path;
        if (typeof s.path === "string") path = parsePath(s.path);
        else {
          const rec = new PathRecorder(q);
          s.path(rec);
          path = rec.data();
        }
        return { kind: "path", fillRule: s.fillRule === "evenodd" ? 1 : 0, path };
      }
      default:
        throw new Error(`shape: unknown kind ${(s as { kind: unknown }).kind}`);
    }
  }

  /**
   * The paint and the op's opacity. A solid paint gets the paint opacity times the draw opacity,
   * rounded exactly as SvgCanvas writes fill-opacity (`solidOpacity`), and draw opacity 1; a
   * gradient keeps the draw opacity separate, as SvgCanvas does.
   */
  private paintAndOpacity(p: Paint, shape: WShape, drawOpacity: number | undefined): [WPaint, number] {
    if (p.kind === "solid") return [{ kind: "solid", color: parseColor(p.color, solidOpacity(p.opacity, drawOpacity)) }, 1];
    return [this.paint(p, shape), q(drawOpacity ?? 1)];
  }

  private paint(p: Exclude<Paint, { kind: "solid" }>, shape: WShape): WPaint {
    const stops = p.stops.map((s: Stop): WStop => ({ offset: q(s.offset), color: parseColor(s.color, q(s.opacity ?? 1)) }));
    const spread = SPREAD[p.spread ?? "pad"];
    let transform = matrix(p.transform);
    // SVG's default gradientUnits is objectBoundingBox, so "box" is the default here too.
    if (p.units !== "user") {
      const b = box(shape);
      transform = multiply([b.w, 0, 0, b.h, b.x, b.y], transform ?? [1, 0, 0, 1, 0, 0]);
    }
    if (p.kind === "linear") return { kind: "linear", x1: q(p.x1), y1: q(p.y1), x2: q(p.x2), y2: q(p.y2), spread, transform, stops };
    const cx = q(p.cx), cy = q(p.cy);
    return { kind: "radial", cx, cy, r: q(p.r), fx: p.fx === undefined ? cx : q(p.fx), fy: p.fy === undefined ? cy : q(p.fy), spread, transform, stops };
  }
}

function region(r: Region): Region {
  return { x: q(r.x), y: q(r.y), w: q(r.w), h: q(r.h) };
}

function source(s: NoiseSource): WSource {
  const [fx, fy] = typeof s.baseFrequency === "number" ? [qf(s.baseFrequency), qf(s.baseFrequency)] : [qf(s.baseFrequency[0]), qf(s.baseFrequency[1])];
  if (!Number.isInteger(s.octaves) || s.octaves < 0) throw new Error(`noise source: octaves must be a non-negative integer, got ${s.octaves}`);
  return { kind: s.type === "turbulence" ? 0 : 1, fx, fy, octaves: s.octaves, seed: Math.max(-2147483648, Math.min(2147483647, Math.trunc(s.seed))), stitch: !!s.stitch };
}

/** The shape's object bounding box (usvg: tight bounds), for box-unit gradients. */
function box(s: WShape): Region {
  switch (s.kind) {
    case "rect":
      return { x: s.x, y: s.y, w: s.w, h: s.h };
    case "ellipse":
      return { x: s.cx - s.rx, y: s.cy - s.ry, w: 2 * s.rx, h: 2 * s.ry };
    case "path": {
      const b = pathBounds(s.path);
      return b ? { x: b.x0, y: b.y0, w: b.x1 - b.x0, h: b.y1 - b.y0 } : { x: 0, y: 0, w: 0, h: 0 };
    }
  }
}
