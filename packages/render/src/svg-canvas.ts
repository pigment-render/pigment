// SvgCanvas: the Canvas contract written as SVG, equivalent to what Seedwall writes by hand today.
// Numbers follow `num.ts` (Seedwall's n() for geometry, opacities and colour matrices; 6 decimals
// for transforms; noise frequencies as given). Ids are pg0, pg1, ... in creation order, and defs
// appear in that order. color-interpolation-filters is written only for colorSpace "srgb" (SVG's
// default is linearRGB).

import type { Canvas, ColorSpace, DrawOpts, GroupOpts, Matrix, NoiseLayer, NoiseSource, Paint, Region, Shape, StrokeStyle } from "./canvas.js";
import { checkColor } from "./color.js";
import { n, nm, qf, solidOpacity } from "./num.js";
import { PathRecorder, toD } from "./path.js";
import { checkGroup, colorMatrix } from "./pigment-canvas.js";

const esc = (s: string): string => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
const cif = (c: ColorSpace | undefined): string => (c === "srgb" ? ` color-interpolation-filters="sRGB"` : "");
const mat = (m: Matrix): string => `matrix(${m.map(nm).join(" ")})`;
const values = (m: readonly number[]): string => colorMatrix(m).map(n).join(" ");
const freq = (f: number | [number, number]): string => (typeof f === "number" ? `${qf(f)}` : `${qf(f[0])} ${qf(f[1])}`);

function turbulence(s: NoiseSource, result: string): string {
  return `<feTurbulence type="${s.type === "turbulence" ? "turbulence" : "fractalNoise"}" baseFrequency="${freq(s.baseFrequency)}" numOctaves="${s.octaves}" seed="${s.seed}"${s.stitch ? ` stitchTiles="stitch"` : ""}${result}/>`;
}

export class SvgCanvas implements Canvas {
  private readonly defs: string[] = [];
  private readonly stack: string[][] = [[]];
  private nextId = 0;
  /** Inside a noiseLayers shape body: paint is forced to white, so only the shape's alpha counts (R5). */
  private white = 0;
  /** Enclosing groups with a transform: an external cannot follow one (PigmentCanvas draws it in output pixels). */
  private transformed = 0;

  constructor(readonly width: number, readonly height: number) {}

  /** The finished SVG document. */
  toSvg(): string {
    const { width: w, height: h } = this;
    return (
      `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 ${w} ${h}">` +
      (this.defs.length ? `<defs>${this.defs.join("")}</defs>` : "") +
      this.stack[0]!.join("") +
      `</svg>`
    );
  }

  fill(shape: Shape, paint: Paint, opts?: DrawOpts): void {
    const [tag, geom] = this.shape(shape);
    const rule = shape.kind === "path" && shape.fillRule === "evenodd" ? ` fill-rule="evenodd"` : "";
    this.emit(`<${tag}${geom}${rule}${this.paint("fill", paint, opts?.opacity)}${transform(opts)}/>`);
  }

  stroke(shape: Shape, paint: Paint, style: StrokeStyle, opts?: DrawOpts): void {
    const [tag, geom] = this.shape(shape);
    let a = ` fill="none"${this.paint("stroke", paint, opts?.opacity)} stroke-width="${n(style.width)}"`;
    if (style.dash?.length) a += ` stroke-dasharray="${style.dash.map(n).join(" ")}"`;
    if (style.dashOffset) a += ` stroke-dashoffset="${n(style.dashOffset)}"`;
    if (style.cap && style.cap !== "butt") a += ` stroke-linecap="${style.cap}"`;
    if (style.join && style.join !== "miter") a += ` stroke-linejoin="${style.join}"`;
    this.emit(`<${tag}${geom}${a}${transform(opts)}/>`);
  }

  group(opts: GroupOpts, body: (c: Canvas) => void): void {
    checkGroup(opts);
    let attrs = "";
    const blur = opts.blur ?? 0;
    if (blur > 0 || opts.colorMatrix) {
      const id = this.id();
      const r = opts.region;
      const box = r
        ? ` filterUnits="userSpaceOnUse" x="${n(r.x)}" y="${n(r.y)}" width="${n(r.w)}" height="${n(r.h)}"`
        : ` x="-50%" y="-50%" width="200%" height="200%"`;
      this.defs.push(
        `<filter id="${id}"${box}${cif(opts.colorSpace)}>` +
          (opts.colorMatrix ? `<feColorMatrix type="matrix" values="${values(opts.colorMatrix)}"/>` : "") +
          (blur > 0 ? `<feGaussianBlur stdDeviation="${n(blur)}"/>` : "") +
          `</filter>`,
      );
      attrs += ` filter="url(#${id})"`;
    } else if (opts.region) {
      // A region alone clips like a filter region: the renderer draws the children into the
      // region's pixel box as resvg draws a filtered group, so the SVG is a filter that changes
      // nothing (feOffset 0 in sRGB, so no colour space round trip). A clipPath antialiases
      // differently.
      const id = this.id();
      const r = opts.region;
      this.defs.push(`<filter id="${id}" filterUnits="userSpaceOnUse" x="${n(r.x)}" y="${n(r.y)}" width="${n(r.w)}" height="${n(r.h)}" color-interpolation-filters="sRGB"><feOffset/></filter>`);
      attrs += ` filter="url(#${id})"`;
    }
    if (opts.mask) {
      const id = this.id();
      const slot = this.defs.push("") - 1; // keeps defs in id order when the mask body adds defs
      const content = this.capture(() => opts.mask!(this));
      this.defs[slot] = `<mask id="${id}" maskUnits="userSpaceOnUse" x="0" y="0" width="${this.width}" height="${this.height}">${content}</mask>`;
      attrs += ` mask="url(#${id})"`;
    }
    if (opts.opacity !== undefined && opts.opacity !== 1) attrs += ` opacity="${n(opts.opacity)}"`;
    if (opts.transform) this.transformed++;
    let inner: string;
    try {
      inner = this.capture(() => body(this));
    } finally {
      if (opts.transform) this.transformed--;
    }
    this.emit(opts.transform ? `<g${attrs}><g transform="${mat(opts.transform)}">${inner}</g></g>` : `<g${attrs}>${inner}</g>`);
  }

  noiseLayers(
    opts: { sources: NoiseSource[]; layers: NoiseLayer[]; region: Region; colorSpace?: ColorSpace; opacity?: number },
    shape: (c: Canvas) => void,
  ): void {
    const id = this.id();
    const r = opts.region;
    let f = `<filter id="${id}" filterUnits="userSpaceOnUse" x="${n(r.x)}" y="${n(r.y)}" width="${n(r.w)}" height="${n(r.h)}"${cif(opts.colorSpace)}>`;
    opts.sources.forEach((s, i) => (f += turbulence(s, ` result="s${i}"`)));
    opts.layers.forEach((l, i) => {
      if (!Number.isInteger(l.source) || l.source < 0 || l.source >= opts.sources.length) throw new Error(`noiseLayers: layer source ${l.source} is not one of the ${opts.sources.length} sources`);
      const blur = l.blur ?? 0;
      f += `<feColorMatrix in="s${l.source}" type="matrix" values="${values(l.matrix)}"/>`;
      // SourceGraphic is the shape drawn white, so k1 x noise x SourceGraphic is "noise x shape alpha x opacity".
      f += `<feComposite in2="SourceGraphic" operator="arithmetic" k1="${n(l.opacity ?? 1)}"${blur > 0 ? "" : ` result="l${i}"`}/>`;
      if (blur > 0) f += `<feGaussianBlur stdDeviation="${n(blur)}" result="l${i}"/>`;
    });
    f += `<feMerge>${opts.layers.map((_, i) => `<feMergeNode in="l${i}"/>`).join("")}</feMerge></filter>`;
    this.defs.push(f);
    this.white++;
    let body: string;
    try {
      body = this.capture(() => shape(this));
    } finally {
      this.white--;
    }
    const op = opts.opacity !== undefined && opts.opacity !== 1 ? ` opacity="${n(opts.opacity)}"` : "";
    this.emit(`<g filter="url(#${id})"${op}>${body}</g>`);
  }

  grain(opts: { source: NoiseSource; matrix: number[]; tile: { w: number; h: number }; colorSpace?: ColorSpace; opacity?: number }): void {
    const fid = this.id();
    const tw = n(opts.tile.w), th = n(opts.tile.h);
    this.defs.push(
      `<filter id="${fid}" filterUnits="userSpaceOnUse" x="0" y="0" width="${tw}" height="${th}"${cif(opts.colorSpace)}>` +
        turbulence(opts.source, "") +
        `<feColorMatrix type="matrix" values="${values(opts.matrix)}"/></filter>`,
    );
    const pid = this.id();
    this.defs.push(`<pattern id="${pid}" patternUnits="userSpaceOnUse" width="${tw}" height="${th}"><rect width="${tw}" height="${th}" fill="#fff" filter="url(#${fid})"/></pattern>`);
    const op = opts.opacity !== undefined && opts.opacity !== 1 ? ` opacity="${n(opts.opacity)}"` : "";
    this.emit(`<rect x="0" y="0" width="${this.width}" height="${this.height}" fill="url(#${pid})"${op}/>`);
  }

  external(svgMarkup: string, _bounds: Region): void {
    if (this.transformed) throw new Error("external: not allowed inside a group with a transform (its bounds are output pixels)");
    this.emit(svgMarkup);
  }

  private id(): string {
    return `pg${this.nextId++}`;
  }

  private emit(s: string): void {
    this.stack.at(-1)!.push(s);
  }

  private capture(draw: () => void): string {
    this.stack.push([]);
    let out: string[] = [];
    try {
      draw();
    } finally {
      out = this.stack.pop()!;
    }
    return out.join("");
  }

  private shape(s: Shape): [string, string] {
    switch (s.kind) {
      case "rect":
        return ["rect", ` x="${n(s.x)}" y="${n(s.y)}" width="${n(s.w)}" height="${n(s.h)}"${s.rx ? ` rx="${n(s.rx)}"` : ""}`];
      case "ellipse":
        return s.rx === s.ry
          ? ["circle", ` cx="${n(s.cx)}" cy="${n(s.cy)}" r="${n(s.rx)}"`]
          : ["ellipse", ` cx="${n(s.cx)}" cy="${n(s.cy)}" rx="${n(s.rx)}" ry="${n(s.ry)}"`];
      case "path": {
        if (typeof s.path === "string") return ["path", ` d="${esc(s.path)}"`];
        const rec = new PathRecorder();
        s.path(rec);
        return ["path", ` d="${toD(rec.data())}"`];
      }
      default:
        throw new Error(`shape: unknown kind ${(s as { kind: unknown }).kind}`);
    }
  }

  /** ` fill="..."` (or stroke) plus its opacity: the paint's opacity times DrawOpts.opacity (R8). */
  private paint(prop: "fill" | "stroke", p: Paint, drawOpacity: number | undefined): string {
    const draw = drawOpacity ?? 1;
    if (p.kind === "solid") {
      checkColor(p.color);
      const op = solidOpacity(p.opacity, draw);
      return ` ${prop}="${this.white ? "#fff" : p.color}"${op !== 1 ? ` ${prop}-opacity="${op}"` : ""}`;
    }
    const id = this.id();
    const stops = p.stops
      .map((s) => `<stop offset="${n(s.offset)}" stop-color="${this.white ? "#fff" : checkColor(s.color)}"${s.opacity !== undefined ? ` stop-opacity="${n(s.opacity)}"` : ""}/>`)
      .join("");
    let a = p.kind === "linear"
      ? ` x1="${n(p.x1)}" y1="${n(p.y1)}" x2="${n(p.x2)}" y2="${n(p.y2)}"`
      : ` cx="${n(p.cx)}" cy="${n(p.cy)}" r="${n(p.r)}"${p.fx !== undefined ? ` fx="${n(p.fx)}"` : ""}${p.fy !== undefined ? ` fy="${n(p.fy)}"` : ""}`;
    if (p.units === "user") a += ` gradientUnits="userSpaceOnUse"`;
    if (p.spread && p.spread !== "pad") a += ` spreadMethod="${p.spread}"`;
    if (p.transform) a += ` gradientTransform="${mat(p.transform)}"`;
    const tag = p.kind === "linear" ? "linearGradient" : "radialGradient";
    this.defs.push(`<${tag} id="${id}"${a}>${stops}</${tag}>`);
    return ` ${prop}="url(#${id})"${draw !== 1 ? ` ${prop}-opacity="${n(draw)}"` : ""}`;
  }
}

const transform = (opts: DrawOpts | undefined): string => (opts?.transform ? ` transform="${mat(opts.transform)}"` : "");
