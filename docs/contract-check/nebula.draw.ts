/**
 * Contract check: Seedwall's nebula, drawn through Pigment's Canvas contract only.
 *
 * Source: Seedwall/src/generators/nebula.ts (`render`). This file only has to type-check; it is the
 * proof that the contract in packages/render/src/canvas.ts covers everything nebula draws. It draws
 * in the same order and makes the same rng calls in the same order as `render`.
 *
 * SVG elements and filter primitives nebula emits that do NOT map to a Canvas call: none.
 *
 * Mapping, element by element:
 *   <rect fill="bg">                                   fill(rect, solid)
 *   <radialGradient id="nb-sky"> on a full rect          fill(rect, radial units "box" cx cy r 0.8)
 *   <g filter="nb-haze" opacity> of blobs                group({ opacity, blur, region: canvas, colorSpace: "linear" })
 *     <ellipse transform="rotate(a x y)" fill-opacity>    fill(ellipse, solid opacity 0.5, { transform })
 *   <radialGradient id="nb-blob"> (objectBoundingBox)    radial units "box" cx 0.5 cy 0.5 r 0.5, on the ellipse before its transform
 *   <filter id="nb-gas"> on <g> of blobs                 noiseLayers(...) with the blobs as the shape body:
 *     2 x feTurbulence                                   sources[0] fractalNoise, sources[1] turbulence
 *     feColorMatrix per layer                            layers[i].matrix (20 numbers, from tintMatrix)
 *     feComposite arithmetic k1 with SourceGraphic        layers[i].opacity = k1 (the blobs are white, so this is "shape alpha x k1")
 *     feGaussianBlur per layer                           layers[i].blur
 *     feMerge                                            layers merged in order
 *     color-interpolation-filters="sRGB"                 colorSpace "srgb"
 *     filterUnits="userSpaceOnUse" x y width height      region
 *   <circle fill="url(#nb-core)">                       fill(ellipse rx = ry, radial units "box")
 *   <mask id="nb-fade"> (white rect + blurred holes)    group({ mask }) whose mask draws a white rect and a blurred group of
 *     <g filter="nb-soft"> of <rect rx fill-opacity>     group({ blur, region: canvas, colorSpace: "linear" }) of fill(rect rx, solid #000 0.8)
 *   <mask id="nb-zones"> (clearZonesMask)                group({ mask }) whose mask draws a white rect and opaque #000 rects
 *   small stars: <circle fill opacity>                   fill(ellipse rx = ry, solid, { opacity })
 *   bright stars: <circle fill="url(#nb-glow)" opacity> fill(ellipse, radial units "box", { opacity })
 *   sparkles: <path d=... opacity="0.45">               fill(path string, solid, { opacity: 0.45 })
 *   <filter id="nb-grain"> + <pattern id="nb-grain-tile"> grain({ source stitched, matrix, tile 256 x 256, colorSpace "linear" })
 *   text.svg                                              external(text.svg, canvas bounds)
 *
 * Colour spaces: nb-gas sets color-interpolation-filters="sRGB". nb-haze, nb-soft (both from Seedwall's
 * blurFilter) and nb-grain omit it, so they run in SVG's default, linearRGB: here colorSpace "linear".
 *
 * Masks: both SVG masks are luminance masks (mask-type default), and clearZonesMask's opaque black
 * rects hide content only under luminance x alpha. GroupOpts.mask must therefore be luminance x alpha,
 * as Task 5's `mask_luminance_times_alpha` pins.
 */
import type { Canvas, Matrix, Paint, Region, Stop } from "../../packages/render/src/canvas";
import { nebula } from "../../../Seedwall/src/generators/nebula";
import type { Size } from "../../../Seedwall/src/generators/types";
import { liftForBlack } from "../../../Seedwall/src/generators/shared/background";
import { hexToRgb, mix } from "../../../Seedwall/src/generators/shared/color";
import { pick, range } from "../../../Seedwall/src/generators/shared/rng";
import { n, unit } from "../../../Seedwall/src/generators/shared/svg";
import { layoutText, type Box } from "../../../Seedwall/src/generators/shared/text";

type P = Parameters<typeof nebula.render>[0];

/** nebula's tintMatrix as numbers: one flat colour whose alpha follows one noise channel. */
function tintMatrix(hex: string, gain: number, cut: number, channel = 0): number[] {
  const { r, g, b } = hexToRgb(hex);
  const alpha = [0, 1, 2, 3].map((i) => (i === channel ? gain : 0));
  return [0, 0, 0, 0, r / 255, 0, 0, 0, 0, g / 255, 0, 0, 0, 0, b / 255, ...alpha, -cut];
}

/** SVG's rotate(deg cx cy) as a matrix. */
function rotateAbout(deg: number, cx: number, cy: number): Matrix {
  const t = (deg * Math.PI) / 180;
  const cos = Math.cos(t), sin = Math.sin(t);
  return [cos, sin, -sin, cos, cx - cos * cx + sin * cy, cy - sin * cx - cos * cy];
}

const GRAIN_TILE = 256;

const touches = (zones: Box[], x: number, y: number, r: number): boolean =>
  zones.some((z) => x + r > z.x && x - r < z.x + z.w && y + r > z.y && y - r < z.y + z.h);

/** A radialGradient with SVG's defaults (objectBoundingBox, centre 50%, r 50%). */
const boxRadial = (stops: Stop[]): Paint => ({ kind: "radial", cx: 0.5, cy: 0.5, r: 0.5, units: "box", stops });

const circle = (cx: number, cy: number, r: number) => ({ kind: "ellipse", cx, cy, rx: r, ry: r }) as const;

export function draw(p: P, size: Size, rng: () => number, c: Canvas): void {
  const { w, h } = size;
  const u = unit(size);
  const black = p["background.trueBlack"];
  const bg = black ? "#000000" : p.bg;
  const grain = black ? 0 : p.grain;
  const text = layoutText(black ? { ...p, "text.color": liftForBlack(p["text.color"], 4.5) } : p, size);
  const full: Region = { x: 0, y: 0, w, h };
  const fullRect = { kind: "rect", x: 0, y: 0, w, h } as const;

  // Body of the nebula: same path and rng order as render.
  const landscape = w >= h;
  const along = (t: number, ax: number, ay: number, bx: number, by: number): [number, number] => [ax + (bx - ax) * t, ay + (by - ay) * t];
  let a: [number, number], b: [number, number];
  if (p.shape === "band") {
    const tilt = range(rng, -0.25, 0.25);
    a = landscape ? [-0.1 * w, h * (0.5 + tilt)] : [w * (0.5 + tilt), -0.1 * h];
    b = landscape ? [1.1 * w, h * (0.5 - tilt)] : [w * (0.5 - tilt), 1.1 * h];
  } else if (p.shape === "drift") {
    const flip = rng() < 0.5;
    a = [flip ? 1.05 * w : -0.05 * w, range(rng, -0.05, 0.25) * h];
    b = [w * range(rng, 0.4, 0.6), h * range(rng, 0.55, 0.75)];
  } else {
    const cx = w * range(rng, 0.38, 0.62), cy = h * range(rng, 0.38, 0.6);
    const ang = (landscape ? 0 : Math.PI / 2) + range(rng, -0.6, 0.6);
    const len = 0.28 * Math.max(w, h);
    a = [cx - Math.cos(ang) * len, cy - Math.sin(ang) * len];
    b = [cx + Math.cos(ang) * len, cy + Math.sin(ang) * len];
  }
  const length = Math.hypot(b[0] - a[0], b[1] - a[1]);
  const sizeU = 30 * p.scale;
  const count = Math.max(6, Math.ceil(length / (sizeU * u * 0.45)));
  const blobs: { x: number; y: number; rx: number; ry: number; m: Matrix }[] = [];
  const bend = p.shape === "band" ? 0 : range(rng, -0.12, 0.12) * length;
  const nx = -(b[1] - a[1]) / (length || 1), ny = (b[0] - a[0]) / (length || 1);
  let x0b = Infinity, y0b = Infinity, x1b = -Infinity, y1b = -Infinity;
  for (let i = 0; i < count; i++) {
    const t = count === 1 ? 0.5 : i / (count - 1);
    const [x0, y0] = along(t, a[0], a[1], b[0], b[1]);
    const off = Math.sin(t * Math.PI) * bend + range(rng, -0.7, 0.7) * sizeU * u;
    const x = x0 + nx * off, y = y0 + ny * off;
    const fullness = p.shape === "band" ? 1 : 0.55 + 0.45 * Math.sin(t * Math.PI);
    const r = sizeU * u * range(rng, 0.45, 1.2) * fullness;
    const rx = r * range(rng, 1, 1.6);
    x0b = Math.min(x0b, x - rx); y0b = Math.min(y0b, y - rx); x1b = Math.max(x1b, x + rx); y1b = Math.max(y1b, y + rx);
    // render writes the angle rounded by n(), so round it the same way before it becomes a matrix.
    blobs.push({ x, y, rx, ry: r, m: rotateAbout(Number(n(range(rng, 0, 180))), x, y) });
  }
  const blobPaint = boxRadial([
    { offset: 0, color: "#fff" },
    { offset: 0.3, color: "#fff", opacity: 0.75 },
    { offset: 0.65, color: "#fff", opacity: 0.3 },
    { offset: 1, color: "#fff", opacity: 0 },
  ]);
  const drawBlobs = (g: Canvas, paint: Paint): void => {
    for (const bl of blobs) g.fill({ kind: "ellipse", cx: bl.x, cy: bl.y, rx: bl.rx, ry: bl.ry }, paint, { transform: bl.m });
  };
  const pad = 4 * u;
  const fx = Math.max(0, Math.floor(x0b - pad)), fy = Math.max(0, Math.floor(y0b - pad));
  const fw = Math.max(1, Math.min(w, Math.ceil(x1b + pad)) - fx), fh = Math.max(1, Math.min(h, Math.ceil(y1b + pad)) - fy);
  const gasRegion: Region = { x: fx, y: fy, w: fw, h: fh };

  // Everything in render's `gas` string, deferred so stars (which draw rng first) can be computed in order.
  const gasOps: ((g: Canvas) => void)[] = [];

  if (!black) {
    const sky: Paint = {
      kind: "radial",
      cx: (a[0] + b[0]) / 2 / w,
      cy: (a[1] + b[1]) / 2 / h,
      r: 0.8,
      units: "box",
      stops: [
        { offset: 0, color: mix(p.bg, p.c1, 0.12) },
        { offset: 1, color: p.bg, opacity: 0 },
      ],
    };
    gasOps.push((g) => g.fill(fullRect, sky));
  }

  const amount = p.clouds;
  if (amount > 0) {
    const freq = 1 / (sizeU * u * 0.55);
    // nb-haze: Seedwall's blurFilter pinned to the canvas, no color-interpolation-filters, so linear.
    gasOps.push((g) =>
      g.group({ opacity: 0.35 * amount, blur: sizeU * u * 0.6, region: full, colorSpace: "linear" }, (hz) =>
        drawBlobs(hz, { kind: "solid", color: p.c1, opacity: 0.5 }),
      ),
    );
    const seeds = [0, 1, 2, 3].map(() => Math.floor(rng() * 9999));
    if (p.dust) rng();
    const fq = (f: number) => Math.round(f * 1e6) / 1e6;
    const more = 0.25 * amount;
    // [source index (0 soft, 1 fil), channel, colour, alpha gain, alpha cut, blur in u, opacity]
    const layers: [number, number, string, number, number, number, number][] = [
      [0, 0, p.c1, 2.4, 0.95 - more, 0.8, Math.min(1, 0.55 + 0.45 * amount)],
      [0, 1, p.c3, 3, 1.35 - more, 0.8, Math.min(1, 0.55 + 0.45 * amount)],
      [1, 0, p.c2, -3.2, -0.95 - more, 0.25, Math.min(1, 0.4 + 0.45 * amount)],
      [1, 1, mix(p.c2, "#ffffff", 0.45), -4, -0.7 - more, 0.25, Math.min(1, 0.4 + 0.45 * amount)],
    ];
    const dark = black ? "#000000" : mix(p.bg, "#000000", 0.4);
    if (p.dust) layers.push([0, 2, dark, 4, 2.1, 1.2, 0.75]);
    gasOps.push((g) =>
      g.noiseLayers(
        {
          sources: [
            { type: "fractalNoise", baseFrequency: fq(freq * 0.9), octaves: 2, seed: seeds[0]! },
            { type: "turbulence", baseFrequency: fq(freq * 1.1), octaves: 4, seed: seeds[2]! },
          ],
          layers: layers.map(([source, ch, col, gain, cut, blur, op]) => ({
            source,
            matrix: tintMatrix(col, gain, cut, ch),
            opacity: op,
            blur: blur * u,
          })),
          region: gasRegion,
          colorSpace: "srgb",
        },
        (s) => drawBlobs(s, blobPaint),
      ),
    );
  }

  // Stars: same rng order as render.
  const areaU = (w / u) * (h / u);
  const nStars = Math.round(areaU * 0.03 * p.stars);
  const tints = [p.star, p.star, "#ffffff", "#cfe0ff", "#ffe2bf", mix(p.star, p.c3, 0.4)];
  const glow = boxRadial([
    { offset: 0, color: "#fff", opacity: 0.9 },
    { offset: 0.12, color: p.star, opacity: 0.35 },
    { offset: 1, color: p.star, opacity: 0 },
  ]);
  const small: ((g: Canvas) => void)[] = [];
  const bright: ((g: Canvas) => void)[] = [];
  for (let i = 0; i < nStars; i++) {
    const x = rng() * w, y = rng() * h;
    const m = rng() ** 14;
    const r = (0.06 + 0.4 * m) * u;
    const col = pick(rng, tints);
    const op = range(rng, 0.2, 0.7) + 0.3 * m;
    if (m > 0.45 && !touches(text.zones, x, y, r * 10)) {
      bright.push((g) => g.fill(circle(x, y, r * 6), glow, { opacity: 0.25 + 0.5 * m }));
      if (m > 0.8) {
        const s = r * 10, t = r * 0.22;
        const d = `M${n(x - s)} ${n(y)}L${n(x)} ${n(y - t)}L${n(x + s)} ${n(y)}L${n(x)} ${n(y + t)}ZM${n(x)} ${n(y - s)}L${n(x + t)} ${n(y)}L${n(x)} ${n(y + s)}L${n(x - t)} ${n(y)}Z`;
        bright.push((g) => g.fill({ kind: "path", path: d }, { kind: "solid", color: col }, { opacity: 0.45 }));
      }
      bright.push((g) => g.fill(circle(x, y, r), { kind: "solid", color: col }));
    } else small.push((g) => g.fill(circle(x, y, r), { kind: "solid", color: col }, { opacity: op }));
  }
  const nDust = Math.round(areaU * 0.07 * p.stars);
  for (let i = 0; i < nDust; i++) {
    let x = rng() * w, y = rng() * h;
    if (p.shape === "band" && i % 2 === 0) {
      const t = rng();
      const spread = (rng() + rng() + rng() - 1.5) * sizeU * u * 0.9;
      x = a[0] + (b[0] - a[0]) * t + nx * spread;
      y = a[1] + (b[1] - a[1]) * t + ny * spread;
    }
    const r = range(rng, 0.04, 0.1) * u;
    const op = range(rng, 0.15, 0.6);
    small.push((g) => g.fill(circle(x, y, r), { kind: "solid", color: p.star }, { opacity: op }));
  }

  // Bright core.
  if (p.core && amount > 0) {
    const t = p.shape === "drift" ? 0.75 : range(rng, 0.4, 0.6);
    const [x, y] = along(t, a[0], a[1], b[0], b[1]);
    const r = sizeU * u * 0.75;
    const corePaint = boxRadial([
      { offset: 0, color: "#ffffff" },
      { offset: 0.06, color: mix(p.c2, "#ffffff", 0.75), opacity: 0.9 },
      { offset: 0.3, color: p.c2, opacity: 0.35 },
      { offset: 1, color: p.c1, opacity: 0 },
    ]);
    gasOps.push((g) => g.fill(circle(x, y, r), corePaint));
  }

  // Draw, in render's document order.
  c.fill(fullRect, { kind: "solid", color: bg });

  const zones = text.zones;
  const drawGas = (g: Canvas): void => gasOps.forEach((op) => op(g));
  if (zones.length) {
    // nb-fade: gas fades softly behind the text. nb-soft is blurFilter pinned to the canvas, so linear.
    c.group(
      {
        mask: (m) => {
          m.fill(fullRect, { kind: "solid", color: "#fff" });
          m.group({ blur: 4 * u, region: full, colorSpace: "linear" }, (soft) => {
            for (const z of zones) soft.fill({ kind: "rect", x: z.x, y: z.y, w: z.w, h: z.h, rx: 4 * u }, { kind: "solid", color: "#000", opacity: 0.8 });
          });
        },
      },
      drawGas,
    );
  } else drawGas(c);

  const drawStars = (g: Canvas): void => {
    small.forEach((op) => op(g));
    bright.forEach((op) => op(g));
  };
  if (zones.length) {
    // nb-zones: clearZonesMask, a white canvas with opaque black holes.
    c.group(
      {
        mask: (m) => {
          m.fill(fullRect, { kind: "solid", color: "#fff" });
          for (const z of zones) m.fill({ kind: "rect", x: z.x, y: z.y, w: z.w, h: z.h }, { kind: "solid", color: "#000" });
        },
      },
      drawStars,
    );
  } else drawStars(c);

  if (grain > 0) {
    c.grain({
      source: { type: "fractalNoise", baseFrequency: 0.85, octaves: 2, seed: 3, stitch: true },
      matrix: [2.4, 0, 0, 0, -0.7, 2.4, 0, 0, 0, -0.7, 2.4, 0, 0, 0, -0.7, 0, 0, 0, 0, Math.min(1, grain)],
      tile: { w: GRAIN_TILE, h: GRAIN_TILE },
      colorSpace: "linear",
    });
  }

  if (text.svg) c.external(text.svg, full);
}
