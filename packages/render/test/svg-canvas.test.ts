// SvgCanvas: every Canvas call renders through resvg to the same pixels as the SVG Seedwall writes
// by hand today, ids are stable, and nebula drawn through the contract matches Seedwall's nebula.
import { describe, expect, it } from "vitest";
import type { Canvas, Paint } from "../src/canvas";
import { SvgCanvas } from "../src/svg-canvas";
import { renderToSvg } from "../src/index";
import { fidelity, resvgRgba, showFidelity, svgDoc } from "./helpers";
import { draw as nebulaDraw } from "../../../docs/contract-check/nebula.draw";
import { nebula } from "../../../../Seedwall/src/generators/nebula";
import { renderWallpaper, resolveParams } from "../../../../Seedwall/src/generators/render";
import { createRng } from "../../../../Seedwall/src/generators/shared/rng";

const svgOf = (w: number, h: number, draw: (c: Canvas) => void): string => {
  const c = new SvgCanvas(w, h);
  draw(c);
  return c.toSvg();
};

/**
 * The SvgCanvas output and the hand-written SVG render to identical pixels (or within `tolerance`
 * per channel), and something was drawn.
 */
function samePixels(w: number, h: number, draw: (c: Canvas) => void, expectedBody: string, tolerance = 0): string {
  const got = svgOf(w, h, draw);
  const a = resvgRgba(got).rgba;
  const b = resvgRgba(svgDoc(w, h, expectedBody)).rgba;
  expect(b.some((v) => v !== 0), "the expected SVG draws something").toBe(true);
  const f = fidelity(a, b, w);
  expect(f.maxErr, `${showFidelity(f)}\n${got}`).toBeLessThanOrEqual(tolerance);
  return got;
}

const BLOB_GRADIENT = `<radialGradient id="blob"><stop offset="0" stop-color="#fff"/><stop offset="0.3" stop-color="#fff" stop-opacity="0.75"/><stop offset="0.65" stop-color="#fff" stop-opacity="0.3"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></radialGradient>`;
const BLOBS: [number, number, number, number, number][] = [
  [60, 50, 40, 22, 20],
  [110, 70, 50, 26, 145],
  [150, 60, 36, 20, 80],
];
const rotateAbout = (deg: number, cx: number, cy: number): [number, number, number, number, number, number] => {
  const t = (deg * Math.PI) / 180, cos = Math.cos(t), sin = Math.sin(t);
  return [cos, sin, -sin, cos, cx - cos * cx + sin * cy, cy - sin * cx - cos * cy];
};
const blobPaint: Paint = {
  kind: "radial", cx: 0.5, cy: 0.5, r: 0.5, units: "box",
  stops: [
    { offset: 0, color: "#fff" },
    { offset: 0.3, color: "#fff", opacity: 0.75 },
    { offset: 0.65, color: "#fff", opacity: 0.3 },
    { offset: 1, color: "#fff", opacity: 0 },
  ],
};
const drawBlobs = (c: Canvas) => {
  for (const [cx, cy, rx, ry, deg] of BLOBS) c.fill({ kind: "ellipse", cx, cy, rx, ry }, blobPaint, { transform: rotateAbout(deg, cx, cy) });
};
const blobsSvg = (fill = `url(#blob)`) =>
  BLOBS.map(([cx, cy, rx, ry, deg]) => `<ellipse cx="${cx}" cy="${cy}" rx="${rx}" ry="${ry}" transform="rotate(${deg} ${cx} ${cy})" fill="${fill}"/>`).join("");

describe("SvgCanvas calls render like Seedwall's hand-written SVG", () => {
  it("fill rect: geometry through n(), DrawOpts.opacity as fill-opacity times the paint opacity (R8)", () => {
    const got = samePixels(
      64, 48,
      (c) => {
        c.fill({ kind: "rect", x: 0, y: 0, w: 64, h: 48 }, { kind: "solid", color: "#102030" });
        c.fill({ kind: "rect", x: 4.004, y: 6, w: 30.123, h: 20, rx: 4 }, { kind: "solid", color: "#f80", opacity: 0.5 }, { opacity: 0.5, transform: [1, 0, 0, 1, 2, 3] });
      },
      `<rect x="0" y="0" width="64" height="48" fill="#102030"/><rect x="4" y="6" width="30.12" height="20" rx="4" fill="#f80" fill-opacity="0.25" transform="translate(2 3)"/>`,
    );
    expect(got).toContain(`<rect x="4" y="6" width="30.12" height="20" rx="4" fill="#f80" fill-opacity="0.25" transform="matrix(1 0 0 1 2 3)"/>`);
    expect(got.startsWith(`<svg xmlns="http://www.w3.org/2000/svg" width="64" height="48" viewBox="0 0 64 48">`)).toBe(true);
  });

  it("fill ellipse and circle with box-unit radial gradients under a rotation (nebula's blobs)", () => {
    samePixels(
      200, 120,
      (c) => {
        drawBlobs(c);
        c.fill({ kind: "ellipse", cx: 30, cy: 90, rx: 20, ry: 20 }, { kind: "radial", cx: 0.5, cy: 0.5, r: 0.5, units: "box", stops: [{ offset: 0, color: "#ffffff" }, { offset: 1, color: "#6a2bd9", opacity: 0 }] }, { opacity: 0.6 });
      },
      `<defs>${BLOB_GRADIENT}<radialGradient id="core"><stop offset="0" stop-color="#ffffff"/><stop offset="1" stop-color="#6a2bd9" stop-opacity="0"/></radialGradient></defs>${blobsSvg()}<circle cx="30" cy="90" r="20" fill="url(#core)" opacity="0.6"/>`,
      // The contract carries rotate(deg cx cy) as a matrix computed in f64; usvg computes rotate()
      // itself, so a few edge pixels differ by 1.
      1,
    );
  });

  it("linear gradient in user units with spread and transform; radial with focus", () => {
    const got = samePixels(
      80, 60,
      (c) => {
        c.fill({ kind: "rect", x: 0, y: 0, w: 80, h: 30 }, { kind: "linear", x1: 0, y1: 0, x2: 20, y2: 0, units: "user", spread: "reflect", transform: [1, 0, 0.5, 1, 0, 0], stops: [{ offset: 0, color: "#000" }, { offset: 1, color: "#0f0", opacity: 0.5 }] });
        c.fill({ kind: "rect", x: 0, y: 30, w: 80, h: 30 }, { kind: "radial", cx: 40, cy: 45, r: 10, fx: 35, fy: 42, units: "user", spread: "repeat", stops: [{ offset: 0.2, color: "#f00" }, { offset: 1, color: "#00f" }] });
      },
      `<defs><linearGradient id="a" x1="0" y1="0" x2="20" y2="0" gradientUnits="userSpaceOnUse" spreadMethod="reflect" gradientTransform="matrix(1 0 0.5 1 0 0)"><stop offset="0" stop-color="#000"/><stop offset="1" stop-color="#0f0" stop-opacity="0.5"/></linearGradient>` +
        `<radialGradient id="b" cx="40" cy="45" r="10" fx="35" fy="42" gradientUnits="userSpaceOnUse" spreadMethod="repeat"><stop offset="0.2" stop-color="#f00"/><stop offset="1" stop-color="#00f"/></radialGradient></defs>` +
        `<rect width="80" height="30" fill="url(#a)"/><rect y="30" width="80" height="30" fill="url(#b)"/>`,
    );
    expect(got).toContain(`id="pg0"`);
    expect(got).toContain(`id="pg1"`);
  });

  it("stroke: width, dash, offset, cap, join, stroke-opacity (R8); path d strings pass through", () => {
    const d = "M10 10L60 10Q70 30 60 50C40 55 20 55 10 40Z";
    samePixels(
      80, 60,
      (c) => c.stroke({ kind: "path", path: d }, { kind: "solid", color: "#fc0", opacity: 0.8 }, { width: 3, dash: [6, 2], dashOffset: 1, cap: "round", join: "bevel" }, { opacity: 0.5 }),
      `<path d="${d}" fill="none" stroke="#fc0" stroke-opacity="0.4" stroke-width="3" stroke-dasharray="6 2" stroke-dashoffset="1" stroke-linecap="round" stroke-linejoin="bevel"/>`,
    );
  });

  it("path from a PathBuilder callback, numbers through n(), evenodd", () => {
    const got = samePixels(
      40, 40,
      (c) => c.fill({ kind: "path", path: (p) => p.moveTo(2, 2).lineTo(38.004, 2).lineTo(38, 38).lineTo(2, 38).close().moveTo(10, 10).lineTo(30, 10).quadTo(35, 20, 30, 30).cubicTo(25, 35, 15, 35, 10, 30).close(), fillRule: "evenodd" }, { kind: "solid", color: "#fff" }),
      `<path d="M2 2L38 2L38 38L2 38ZM10 10L30 10Q35 20 30 30C25 35 15 35 10 30Z" fill-rule="evenodd" fill="#fff"/>`,
    );
    expect(got).toContain(`d="M2 2L38 2L38 38L2 38ZM10 10L30 10Q35 20 30 30C25 35 15 35 10 30Z"`);
  });

  it("group with opacity and region: the region clips like a filter region, in the parent's space", () => {
    samePixels(
      40, 40,
      (c) => c.group({ opacity: 0.5, region: { x: 10, y: 10, w: 20, h: 20 }, transform: [1, 0, 0, 1, 5, 0] }, (g) => g.fill({ kind: "ellipse", cx: 15, cy: 20, rx: 18, ry: 18 }, { kind: "solid", color: "#fff" })),
      `<defs><filter id="c" filterUnits="userSpaceOnUse" x="10" y="10" width="20" height="20" color-interpolation-filters="sRGB"><feOffset/></filter></defs><g filter="url(#c)" opacity="0.5"><circle cx="20" cy="20" r="18" fill="#fff"/></g>`,
    );
  });

  it("group with colour matrix and blur in sRGB over a region, and blur in linear (no attribute)", () => {
    const m = [0, 0, 0, 0, 1, 0, 0, 0, 0, 0.5, 0, 0, 0, 0, 0.25, 0, 0, 0, 1, 0];
    const got = samePixels(
      60, 40,
      (c) => {
        c.group({ region: { x: 0, y: 0, w: 30, h: 40 }, colorMatrix: m, blur: 2, colorSpace: "srgb" }, (g) => g.fill({ kind: "rect", x: 8, y: 8, w: 14, h: 24 }, { kind: "solid", color: "#fff" }));
        c.group({ region: { x: 30, y: 0, w: 30, h: 40 }, blur: 3 }, (g) => g.fill({ kind: "rect", x: 38, y: 8, w: 14, h: 24 }, { kind: "solid", color: "#f0f" }));
      },
      `<defs><filter id="a" filterUnits="userSpaceOnUse" x="0" y="0" width="30" height="40" color-interpolation-filters="sRGB"><feColorMatrix type="matrix" values="${m.join(" ")}"/><feGaussianBlur stdDeviation="2"/></filter>` +
        `<filter id="b" filterUnits="userSpaceOnUse" x="30" y="0" width="30" height="40"><feGaussianBlur stdDeviation="3"/></filter></defs>` +
        `<g filter="url(#a)"><rect x="8" y="8" width="14" height="24" fill="#fff"/></g><g filter="url(#b)"><rect x="38" y="8" width="14" height="24" fill="#f0f"/></g>`,
    );
    expect(got.match(/color-interpolation-filters/g)?.length).toBe(1);
    expect(got).not.toContain("linearRGB");
  });

  it("group mask: luminance mask over the canvas, outside the group transform", () => {
    samePixels(
      48, 48,
      (c) =>
        c.group(
          {
            transform: [1, 0, 0, 1, 8, 0],
            mask: (m) => {
              m.fill({ kind: "rect", x: 0, y: 0, w: 48, h: 48 }, { kind: "solid", color: "#fff" });
              m.fill({ kind: "rect", x: 10, y: 10, w: 20, h: 20 }, { kind: "solid", color: "#000" });
            },
          },
          (g) => g.fill({ kind: "rect", x: 0, y: 4, w: 36, h: 40 }, { kind: "solid", color: "#3af" }),
        ),
      `<defs><mask id="m" maskUnits="userSpaceOnUse" x="0" y="0" width="48" height="48"><rect width="48" height="48" fill="#fff"/><rect x="10" y="10" width="20" height="20" fill="#000"/></mask></defs>` +
        `<g mask="url(#m)"><g transform="translate(8 0)"><rect y="4" width="36" height="40" fill="#3af"/></g></g>`,
    );
  });

  it("rejects an external inside a transformed group, as PigmentCanvas does", () => {
    expect(() => svgOf(8, 8, (c) => c.group({ transform: [2, 0, 0, 2, 0, 0] }, (g) => g.external("<a/>", { x: 0, y: 0, w: 1, h: 1 })))).toThrow(/external/);
  });

  it("rejects a group transform with blur or a colour matrix", () => {
    expect(() => svgOf(8, 8, (c) => c.group({ transform: [1, 0, 0, 1, 1, 0], blur: 1 }, () => {}))).toThrow(/transform/);
    expect(() => svgOf(8, 8, (c) => c.group({ transform: [1, 0, 0, 1, 1, 0], colorMatrix: new Array(20).fill(0) }, () => {}))).toThrow(/transform/);
  });

  it("noiseLayers: nebula's gas filter (feTurbulence, feColorMatrix, feComposite k1, feGaussianBlur, feMerge)", () => {
    const tint = (r: number, g: number, b: number, gain: number, cut: number, ch: number) => [0, 0, 0, 0, r, 0, 0, 0, 0, g, 0, 0, 0, 0, b, ...[0, 1, 2, 3].map((i) => (i === ch ? gain : 0)), -cut];
    const layers = [
      { source: 0, matrix: tint(0.42, 0.17, 0.85, 2.4, 0.78, 0), opacity: 0.87, blur: 1.6 },
      { source: 1, matrix: tint(0.88, 0.27, 0.61, -3.2, -1.13, 0), opacity: 0.72, blur: 0.5 },
    ];
    const got = samePixels(
      200, 120,
      (c) => {
        c.fill({ kind: "rect", x: 0, y: 0, w: 200, h: 120 }, { kind: "solid", color: "#06040f" });
        c.noiseLayers(
          {
            sources: [
              { type: "fractalNoise", baseFrequency: 0.054545, octaves: 2, seed: 1234 },
              { type: "turbulence", baseFrequency: [0.066667, 0.05], octaves: 4, seed: 77 },
            ],
            layers,
            region: { x: 10, y: 8, w: 190, h: 110 },
            colorSpace: "srgb",
          },
          drawBlobs,
        );
      },
      `<defs><filter id="gas" filterUnits="userSpaceOnUse" x="10" y="8" width="190" height="110" color-interpolation-filters="sRGB">` +
        `<feTurbulence type="fractalNoise" baseFrequency="0.054545" numOctaves="2" seed="1234" result="soft"/>` +
        `<feTurbulence type="turbulence" baseFrequency="0.066667 0.05" numOctaves="4" seed="77" result="fil"/>` +
        `<feColorMatrix in="soft" type="matrix" values="0 0 0 0 0.42 0 0 0 0 0.17 0 0 0 0 0.85 2.4 0 0 0 -0.78"/><feComposite in2="SourceGraphic" operator="arithmetic" k1="0.87"/><feGaussianBlur stdDeviation="1.6" result="l0"/>` +
        `<feColorMatrix in="fil" type="matrix" values="0 0 0 0 0.88 0 0 0 0 0.27 0 0 0 0 0.61 -3.2 0 0 0 1.13"/><feComposite in2="SourceGraphic" operator="arithmetic" k1="0.72"/><feGaussianBlur stdDeviation="0.5" result="l1"/>` +
        `<feMerge><feMergeNode in="l0"/><feMergeNode in="l1"/></feMerge></filter>${BLOB_GRADIENT}</defs>` +
        `<rect width="200" height="120" fill="#06040f"/><g filter="url(#gas)">${blobsSvg()}</g>`,
    );
    expect(got).toContain(`baseFrequency="0.054545"`);
  });

  it("noiseLayers multiplies by shape alpha: a coloured shape body is drawn white (R5)", () => {
    const opts = {
      sources: [{ type: "fractalNoise", baseFrequency: 0.05, octaves: 2, seed: 5 }] as const,
      layers: [{ source: 0, matrix: [1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 1] }],
      region: { x: 0, y: 0, w: 60, h: 40 },
      opacity: 0.8,
    };
    const got = samePixels(
      60, 40,
      (c) =>
        c.noiseLayers({ ...opts, sources: [...opts.sources] }, (s) => {
          s.fill({ kind: "rect", x: 5, y: 5, w: 30, h: 30 }, { kind: "solid", color: "#203040", opacity: 0.5 });
          s.fill({ kind: "ellipse", cx: 40, cy: 20, rx: 15, ry: 10 }, { kind: "linear", x1: 0, y1: 0, x2: 1, y2: 0, units: "box", stops: [{ offset: 0, color: "#f00" }, { offset: 1, color: "#00f", opacity: 0 }] });
        }),
      `<defs><filter id="f" filterUnits="userSpaceOnUse" x="0" y="0" width="60" height="40"><feTurbulence type="fractalNoise" baseFrequency="0.05" numOctaves="2" seed="5" result="s0"/>` +
        `<feColorMatrix in="s0" type="matrix" values="${opts.layers[0]!.matrix.join(" ")}"/><feComposite in2="SourceGraphic" operator="arithmetic" k1="1" result="l0"/><feMerge><feMergeNode in="l0"/></feMerge></filter>` +
        `<linearGradient id="g" x1="0" y1="0" x2="1" y2="0"><stop offset="0" stop-color="#fff"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></linearGradient></defs>` +
        `<g filter="url(#f)" opacity="0.8"><rect x="5" y="5" width="30" height="30" fill="#fff" fill-opacity="0.5"/><ellipse cx="40" cy="20" rx="15" ry="10" fill="url(#g)"/></g>`,
    );
    expect(got).not.toContain("#203040");
    expect(got).not.toContain("color-interpolation-filters");
  });

  it("grain: Seedwall's tile pattern (stitched feTurbulence + feColorMatrix) over the canvas", () => {
    const m = [2.4, 0, 0, 0, -0.7, 2.4, 0, 0, 0, -0.7, 2.4, 0, 0, 0, -0.7, 0, 0, 0, 0, 0.04];
    samePixels(
      300, 200,
      (c) => {
        c.fill({ kind: "rect", x: 0, y: 0, w: 300, h: 200 }, { kind: "solid", color: "#06040f" });
        c.grain({ source: { type: "fractalNoise", baseFrequency: 0.85, octaves: 2, seed: 3, stitch: true }, matrix: m, tile: { w: 256, h: 256 }, colorSpace: "linear" });
      },
      `<defs><filter id="nb-grain" filterUnits="userSpaceOnUse" x="0" y="0" width="256" height="256">` +
        `<feTurbulence type="fractalNoise" baseFrequency="0.85" numOctaves="2" seed="3" stitchTiles="stitch"/>` +
        `<feColorMatrix type="matrix" values="2.4 0 0 0 -0.7  2.4 0 0 0 -0.7  2.4 0 0 0 -0.7  0 0 0 0 0.04"/></filter>` +
        `<pattern id="nb-grain-tile" patternUnits="userSpaceOnUse" width="256" height="256"><rect width="256" height="256" fill="#fff" filter="url(#nb-grain)"/></pattern></defs>` +
        `<rect x="0" y="0" width="300" height="200" fill="#06040f"/><rect x="0" y="0" width="300" height="200" fill="url(#nb-grain-tile)"/>`,
    );
  });

  it("external: the markup goes in inline, in draw order", () => {
    const markup = `<circle cx="20" cy="20" r="12" fill="#e33"/>`;
    const got = samePixels(40, 40, (c) => {
      c.fill({ kind: "rect", x: 0, y: 0, w: 40, h: 40 }, { kind: "solid", color: "#000" });
      c.external(markup, { x: 8, y: 8, w: 24, h: 24 });
    }, `<rect width="40" height="40" fill="#000"/>${markup}`);
    expect(got.endsWith(`${markup}</svg>`)).toBe(true);
  });
});

describe("SvgCanvas ids", () => {
  const scene = (c: Canvas) => {
    c.fill({ kind: "rect", x: 0, y: 0, w: 10, h: 10 }, { kind: "linear", x1: 0, y1: 0, x2: 1, y2: 0, units: "box", stops: [] });
    c.group({ region: { x: 0, y: 0, w: 5, h: 5 }, mask: (m) => m.fill({ kind: "rect", x: 0, y: 0, w: 10, h: 10 }, { kind: "radial", cx: 5, cy: 5, r: 5, units: "user", stops: [] }) }, () => {});
    c.grain({ source: { type: "fractalNoise", baseFrequency: 0.85, octaves: 2, seed: 3, stitch: true }, matrix: new Array(20).fill(0), tile: { w: 8, h: 8 } });
  };

  it("are pg0, pg1, ... in creation order, and the same on every run", () => {
    const a = renderToSvg(scene, { width: 10, height: 10 });
    const b = renderToSvg(scene, { width: 10, height: 10 });
    expect(a).toBe(b);
    const ids = [...a.matchAll(/ id="([^"]+)"/g)].map((m) => m[1]);
    expect(ids).toEqual(["pg0", "pg1", "pg2", "pg3", "pg4", "pg5"]);
  });
});

describe("nebula through SvgCanvas matches Seedwall's nebula SVG", () => {
  for (const [preset, w, h] of [["violet", 480, 300], ["milky-way", 300, 480], ["veil", 420, 420], ["oled-quote", 480, 300]] as const) {
    it(`${preset} ${w}x${h}`, () => {
      const p = resolveParams(nebula, preset) as Parameters<typeof nebulaDraw>[0];
      const size = { w, h };
      const want = resvgRgba(renderWallpaper(nebula, p, size)).rgba;
      const svg = renderToSvg((c) => nebulaDraw(p, size, createRng(p.seed), c), { width: w, height: h });
      const got = resvgRgba(svg).rgba;
      const f = fidelity(got, want, w);
      console.log(`svg parity nebula ${preset} ${w}x${h}: ${showFidelity(f)}`);
      expect(f.psnr).toBeGreaterThanOrEqual(50);
    });
  }
});
