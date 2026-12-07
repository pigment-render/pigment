// The drawing contract. Both adapters implement it: SvgCanvas (SVG markup) and PigmentCanvas (the
// command buffer Pigment renders). Numbers follow Seedwall's rules in both (src/num.ts): geometry,
// opacities, blur and colour matrix values are rounded to 2 decimals, transforms are kept in full,
// noise frequencies and seeds are used as given.

export type Color = string; // "#rgb" or "#rrggbb"
export type Matrix = [number, number, number, number, number, number];
export interface Stop { offset: number; color: Color; opacity?: number }
/** Gradient `units` default to "box" (SVG's objectBoundingBox: the shape's bounds before its transform). */
export type Paint =
  | { kind: "solid"; color: Color; opacity?: number }
  | { kind: "linear"; x1: number; y1: number; x2: number; y2: number; stops: Stop[]; units?: "user" | "box"; transform?: Matrix; spread?: "pad" | "reflect" | "repeat" }
  | { kind: "radial"; cx: number; cy: number; r: number; fx?: number; fy?: number; stops: Stop[]; units?: "user" | "box"; transform?: Matrix; spread?: "pad" | "reflect" | "repeat" };
export interface PathBuilder { moveTo(x: number, y: number): this; lineTo(x: number, y: number): this; quadTo(x1: number, y1: number, x: number, y: number): this; cubicTo(x1: number, y1: number, x2: number, y2: number, x: number, y: number): this; close(): this }
export type Shape =
  | { kind: "rect"; x: number; y: number; w: number; h: number; rx?: number }
  | { kind: "ellipse"; cx: number; cy: number; rx: number; ry: number }
  | { kind: "path"; path: string | ((p: PathBuilder) => void); fillRule?: "nonzero" | "evenodd" };
export interface Region { x: number; y: number; w: number; h: number }
export interface StrokeStyle { width: number; dash?: number[]; dashOffset?: number; cap?: "butt" | "round" | "square"; join?: "miter" | "round" | "bevel" }
export type ColorSpace = "srgb" | "linear"; // SVG color-interpolation-filters; SVG's default is "linear"
/** `opacity` multiplies the paint's alpha (SVG: fill-opacity or stroke-opacity, not element opacity). */
export interface DrawOpts { opacity?: number; transform?: Matrix }
export interface NoiseSource { type: "turbulence" | "fractalNoise"; baseFrequency: number | [number, number]; octaves: number; seed: number; stitch?: boolean }
export interface NoiseLayer { source: number; matrix: number[]; opacity?: number; blur?: number }
export interface GroupOpts {
  opacity?: number; region?: Region; transform?: Matrix; blur?: number; colorMatrix?: number[]; colorSpace?: ColorSpace;
  /** SVG luminance mask (mask-type luminance, the default) in the parent's user space over the whole canvas, not moved by `transform`: mask value = (0.2126 r + 0.7152 g + 0.0722 b) x alpha of the drawn mask, on sRGB values (resvg's and tiny-skia's formula). */
  mask?: (c: Canvas) => void;
}
export interface Canvas {
  readonly width: number;
  readonly height: number;
  fill(shape: Shape, paint: Paint, opts?: DrawOpts): void;
  stroke(shape: Shape, paint: Paint, style: StrokeStyle, opts?: DrawOpts): void;
  /** Children into a layer, then colorMatrix, then blur, then mask (full resolution, user space over the canvas), then composite with opacity. A transform with blur or colorMatrix is rejected. */
  group(opts: GroupOpts, body: (c: Canvas) => void): void;
  /**
   * SVG's turbulence filter graph in one call: noise sources, each layer = matrix(source) x shape alpha, optionally blurred, merged in order. Shape alpha comes from `shape`, drawn like a group body.
   * Only the shape's alpha counts, never its colour: SvgCanvas draws the shape body with its paint forced to white (#fff), so SVG's feComposite arithmetic k1 (noise x SourceGraphic) is exactly noise x alpha x k1.
   */
  noiseLayers(opts: { sources: NoiseSource[]; layers: NoiseLayer[]; region: Region; colorSpace?: ColorSpace; opacity?: number }, shape: (c: Canvas) => void): void;
  /** Film grain: a noise tile rendered once and repeated over the canvas. */
  grain(opts: { source: NoiseSource; matrix: number[]; tile: { w: number; h: number }; colorSpace?: ColorSpace; opacity?: number }): void;
  /**
   * Host drawn content (text). SvgCanvas writes the markup inline; PigmentCanvas asks the host to rasterise it inside `bounds`.
   * Markup and bounds are in canvas coordinates. PigmentCanvas rounds the bounds outward to whole output pixels (clamped to the image); an enclosing group's opacity, mask and effects apply, a transform cannot (both adapters throw).
   */
  external(svgMarkup: string, bounds: Region): void;
}
