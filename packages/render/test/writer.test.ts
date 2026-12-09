// The TypeScript writer against the Rust reference writer: same calls, same bytes.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { CommandWriter, type WPaint } from "../src/writer";
import { PigmentCanvas } from "../src/pigment-canvas";
import { parsePath, pathBounds, PathRecorder } from "../src/path";
import { SvgCanvas } from "../src/svg-canvas";
import { q, solidOpacity } from "../src/num";
import type { Matrix } from "../src/canvas";

const fixture = (name: string) => new Uint8Array(readFileSync(new URL(`../../../fixtures/${name}`, import.meta.url)));

/** `cm` of crates/pigment-render/tests/cmd.rs: k + i * 0.25. */
const cm = (k: number) => Array.from({ length: 20 }, (_, i) => k + i * 0.25);

/** Mirror of `all_ops(ID)` in crates/pigment-render/tests/cmd.rs, call for call. */
function allOps(): Uint8Array {
  const b = new CommandWriter(64, 48, 1.5, -2.0);
  b.fill({ kind: "rect", x: 1, y: 2, w: 30, h: 20, rx: 4 }, { kind: "solid", color: [1, 0.5, 0.25, 0.75] }, 0.9, [1, 0, 0, 1, 5, 6]);
  b.fill(
    { kind: "ellipse", cx: 20, cy: 10, rx: 8, ry: 4 },
    {
      kind: "linear", x1: 0, y1: 1, x2: 2, y2: 3, spread: 1, transform: [2, 0, 0, 2, 1, 1],
      stops: [{ offset: 0, color: [0, 0, 0, 1] }, { offset: 1, color: [1, 1, 1, 0.5] }],
    },
    1,
  );
  const radial: WPaint = {
    kind: "radial", cx: 5, cy: 5, r: 6, fx: 4, fy: 4.5, spread: 2,
    stops: [{ offset: 0.5, color: [0.1, 0.2, 0.3, 0.4] }],
  };
  b.stroke(
    { kind: "path", fillRule: 1, path: { verbs: [0, 1, 2, 3, 4], coords: [1, 1, 10, 1, 12, 4, 10, 8, 8, 9, 4, 9, 2, 8] } },
    radial,
    { width: 2.5, dash: [3, 1], dashOffset: 0.5, cap: 1, join: 2 },
    0.8,
  );
  b.beginGroup({ opacity: 0.7, region: { x: -4, y: -4, w: 72, h: 56 }, transform: [1, 0.5, -0.5, 1, 0, 0], blur: 3, colorMatrix: cm(0.5), colorSpace: 0, hasMask: true });
  b.beginMask();
  b.fill({ kind: "rect", x: 0, y: 0, w: 64, h: 48, rx: 0 }, { kind: "solid", color: [1, 1, 1, 1] }, 1);
  b.endMask();
  b.beginGroup({ opacity: 1, blur: 0, colorSpace: 1, hasMask: false });
  b.fill({ kind: "rect", x: 3, y: 3, w: 3, h: 3, rx: 0 }, { kind: "solid", color: [0, 1, 0, 1] }, 1);
  b.endGroup();
  b.endGroup();
  b.beginNoiseLayers({
    sources: [
      { kind: 1, fx: 0.01, fy: 0.02, octaves: 3, seed: -7, stitch: true },
      { kind: 0, fx: 0.05, fy: 0.05, octaves: 1, seed: 42, stitch: false },
    ],
    layers: [
      { source: 1, matrix: cm(1), opacity: 0.6, blur: 0 },
      { source: 0, matrix: cm(2), opacity: 1, blur: 2 },
    ],
    region: { x: 0, y: 0, w: 64, h: 48 },
    colorSpace: 1,
    opacity: 0.5,
  });
  b.fill({ kind: "ellipse", cx: 32, cy: 24, rx: 20, ry: 10 }, { kind: "solid", color: [1, 1, 1, 1] }, 1);
  b.endShape();
  b.grain({ source: { kind: 1, fx: 0.8, fy: 0.8, octaves: 2, seed: 9, stitch: true }, matrix: cm(3), tileW: 128, tileH: 64, colorSpace: 0, opacity: 0.1 });
  expect(b.external({ x: 2, y: 3, w: 10, h: 5 })).toBe(0);
  expect(b.external({ x: 0, y: 0, w: 64, h: 48 })).toBe(1);
  return b.finish();
}

describe("CommandWriter", () => {
  it("writes the all-ops scene byte for byte as the Rust SceneBuilder (fixtures/scene-all-ops.bin)", () => {
    const want = fixture("scene-all-ops.bin");
    const got = allOps();
    expect(got.length).toBe(want.length);
    expect(Buffer.from(got).equals(Buffer.from(want))).toBe(true);
  });

  it("an empty scene is the header and End", () => {
    const b = new CommandWriter(1, 1).finish();
    expect([...b]).toEqual([0x50, 0x47, 0x4d, 0x31, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
  });

  it("refuses to open a container past depth 256", () => {
    const b = new CommandWriter(4, 4);
    for (let i = 0; i < 256; i++) b.beginGroup({ opacity: 1, blur: 0, colorSpace: 1, hasMask: false });
    expect(() => b.beginGroup({ opacity: 1, blur: 0, colorSpace: 1, hasMask: false })).toThrow(/depth/);
  });

  it("refuses to finish with a container open", () => {
    const b = new CommandWriter(4, 4);
    b.beginGroup({ opacity: 1, blur: 0, colorSpace: 1, hasMask: false });
    expect(() => b.finish()).toThrow(/open/);
  });
});

describe("PigmentCanvas", () => {
  const finish = (c: PigmentCanvas) => c.finish().cmds;

  it("writes the worked example of docs/command-buffer.md (66 bytes)", () => {
    const c = new PigmentCanvas(2, 2);
    c.fill({ kind: "rect", x: 0, y: 0, w: 2, h: 2 }, { kind: "solid", color: "#f00" });
    const hex = Buffer.from(finish(c)).toString("hex");
    expect(hex).toBe(
      "50474d31" + "02000000" + "02000000" + "00000000" + "00000000" +
      "0a" + "01" + "00000000" + "00000000" + "00000040" + "00000040" + "00000000" +
      "01" + "0000803f" + "00000000" + "00000000" + "0000803f" + "0000803f" + "00" + "00",
    );
  });

  it("matches the writer for resolved calls: colours, opacity folding, defaults", () => {
    const c = new PigmentCanvas(8, 8, { x: 1, y: 2 });
    c.fill({ kind: "ellipse", cx: 4, cy: 4, rx: 2, ry: 3 }, { kind: "solid", color: "#336699", opacity: 0.5 }, { opacity: 0.25, transform: [1, 0, 0, 1, 2, 0] });
    c.stroke({ kind: "rect", x: 1, y: 1, w: 4, h: 4, rx: 1 }, { kind: "solid", color: "#ABCDEF" }, { width: 2 });
    const w = new CommandWriter(8, 8, 1, 2);
    // Solid: paint opacity x draw opacity, rounded as SvgCanvas writes fill-opacity (0.125 -> 0.13), draw opacity 1.
    w.fill({ kind: "ellipse", cx: 4, cy: 4, rx: 2, ry: 3 }, { kind: "solid", color: [0x33 / 255, 0x66 / 255, 0x99 / 255, 0.13] }, 1, [1, 0, 0, 1, 2, 0]);
    w.stroke({ kind: "rect", x: 1, y: 1, w: 4, h: 4, rx: 1 }, { kind: "solid", color: [0xab / 255, 0xcd / 255, 0xef / 255, 1] }, { width: 2, dash: [], dashOffset: 0, cap: 0, join: 0 }, 1);
    expect(finish(c)).toEqual(w.finish());
  });

  it("resolves box units into the gradient transform (B x T) and radial fx, fy defaults", () => {
    const c = new PigmentCanvas(64, 64);
    c.fill(
      { kind: "ellipse", cx: 30, cy: 20, rx: 10, ry: 5 },
      { kind: "radial", cx: 0.5, cy: 0.5, r: 0.5, units: "box", transform: [1, 0, 0, 1, 0.25, 0], stops: [{ offset: 0, color: "#fff", opacity: 0.5 }] },
    );
    c.fill({ kind: "rect", x: 0, y: 0, w: 10, h: 10 }, { kind: "linear", x1: 0, y1: 0, x2: 10, y2: 0, units: "user", spread: "reflect", stops: [] });
    const w = new CommandWriter(64, 64);
    // B = [20, 0, 0, 10, 20, 15]; B x T = [20, 0, 0, 10, 20 + 20 * 0.25, 15].
    w.fill({ kind: "ellipse", cx: 30, cy: 20, rx: 10, ry: 5 }, { kind: "radial", cx: 0.5, cy: 0.5, r: 0.5, fx: 0.5, fy: 0.5, spread: 0, transform: [20, 0, 0, 10, 25, 15], stops: [{ offset: 0, color: [1, 1, 1, 0.5] }] }, 1);
    w.fill({ kind: "rect", x: 0, y: 0, w: 10, h: 10, rx: 0 }, { kind: "linear", x1: 0, y1: 0, x2: 10, y2: 0, spread: 1, stops: [] }, 1);
    expect(finish(c)).toEqual(w.finish());
  });

  it("box units on a path use its tight bounds (curve extrema, not control points)", () => {
    const c = new PigmentCanvas(64, 64);
    c.fill({ kind: "path", path: "M0 10 Q10 -10 20 10 Z" }, { kind: "linear", x1: 0, y1: 0, x2: 1, y2: 0, units: "box", stops: [] });
    const w = new CommandWriter(64, 64);
    w.fill({ kind: "path", fillRule: 0, path: { verbs: [0, 2, 4], coords: [0, 10, 10, -10, 20, 10] } }, { kind: "linear", x1: 0, y1: 0, x2: 1, y2: 0, spread: 0, transform: [20, 0, 0, 10, 0, 0], stops: [] }, 1);
    expect(finish(c)).toEqual(w.finish());
  });

  it("writes a masked group as BeginGroup, BeginMask, mask ops, EndMask, body ops, EndGroup", () => {
    const c = new PigmentCanvas(16, 16);
    c.group({ opacity: 0.5, region: { x: 1, y: 1, w: 10, h: 10 }, blur: 2, colorSpace: "srgb", mask: (m) => m.fill({ kind: "rect", x: 0, y: 0, w: 16, h: 16 }, { kind: "solid", color: "#fff" }) }, (g) =>
      g.fill({ kind: "rect", x: 2, y: 2, w: 4, h: 4 }, { kind: "solid", color: "#000" }),
    );
    const w = new CommandWriter(16, 16);
    w.beginGroup({ opacity: 0.5, region: { x: 1, y: 1, w: 10, h: 10 }, blur: 2, colorSpace: 0, hasMask: true });
    w.beginMask();
    w.fill({ kind: "rect", x: 0, y: 0, w: 16, h: 16, rx: 0 }, { kind: "solid", color: [1, 1, 1, 1] }, 1);
    w.endMask();
    w.fill({ kind: "rect", x: 2, y: 2, w: 4, h: 4, rx: 0 }, { kind: "solid", color: [0, 0, 0, 1] }, 1);
    w.endGroup();
    expect(finish(c)).toEqual(w.finish());
  });

  it("writes noise layers and grain with sources resolved (single frequency twice, seed truncated)", () => {
    const m = cm(0);
    const c = new PigmentCanvas(32, 32);
    c.noiseLayers(
      { sources: [{ type: "turbulence", baseFrequency: 0.0123456, octaves: 2, seed: -3.7 }], layers: [{ source: 0, matrix: m }], region: { x: 0, y: 0, w: 32, h: 32 }, colorSpace: "srgb" },
      (s) => s.fill({ kind: "rect", x: 0, y: 0, w: 32, h: 32 }, { kind: "solid", color: "#fff" }),
    );
    c.grain({ source: { type: "fractalNoise", baseFrequency: [0.8, 0.9], octaves: 2, seed: 3, stitch: true }, matrix: m, tile: { w: 16, h: 8 } });
    const w = new CommandWriter(32, 32);
    // baseFrequency rounded to 6 decimals (R4), as SvgCanvas writes it.
    w.beginNoiseLayers({ sources: [{ kind: 0, fx: 0.012346, fy: 0.012346, octaves: 2, seed: -3, stitch: false }], layers: [{ source: 0, matrix: m.map((v) => Math.round(v * 100) / 100), opacity: 1, blur: 0 }], region: { x: 0, y: 0, w: 32, h: 32 }, colorSpace: 0, opacity: 1 });
    w.fill({ kind: "rect", x: 0, y: 0, w: 32, h: 32, rx: 0 }, { kind: "solid", color: [1, 1, 1, 1] }, 1);
    w.endShape();
    w.grain({ source: { kind: 1, fx: 0.8, fy: 0.9, octaves: 2, seed: 3, stitch: true }, matrix: m.map((v) => Math.round(v * 100) / 100), tileW: 16, tileH: 8, colorSpace: 1, opacity: 1 });
    expect(finish(c)).toEqual(w.finish());
  });

  it("numbers externals in call order and rounds their bounds outward to output pixels, clamped (Ruling R1)", () => {
    const c = new PigmentCanvas(20, 10, { x: 0.5, y: -1 });
    c.external("<a/>", { x: 2.2, y: 1.9, w: 3.1, h: 2 }); // device 1.7, 2.9 to 4.8, 4.9 -> 1, 2, 4, 3
    c.group({ opacity: 0.5 }, (g) => g.external("<b/>", { x: -5, y: -5, w: 100, h: 100 })); // clamped to the canvas
    const { cmds, externals } = c.finish();
    expect(externals).toEqual([
      { svgMarkup: "<a/>", bounds: { x: 1, y: 2, w: 4, h: 3 } },
      { svgMarkup: "<b/>", bounds: { x: 0, y: 0, w: 20, h: 10 } },
    ]);
    const w = new CommandWriter(20, 10, 0.5, -1);
    w.external({ x: 1, y: 2, w: 4, h: 3 });
    w.beginGroup({ opacity: 0.5, blur: 0, colorSpace: 1, hasMask: false });
    w.external({ x: 0, y: 0, w: 20, h: 10 });
    w.endGroup();
    expect(cmds).toEqual(w.finish());
  });

  it("rejects a group transform with blur or colorMatrix, and an external under a group transform", () => {
    const c = new PigmentCanvas(8, 8);
    expect(() => c.group({ transform: [1, 0, 0, 1, 1, 1], blur: 1 }, () => {})).toThrow(/transform/);
    expect(() => c.group({ transform: [1, 0, 0, 1, 1, 1], colorMatrix: cm(0) }, () => {})).toThrow(/transform/);
    expect(() => new PigmentCanvas(8, 8).group({ transform: [2, 0, 0, 2, 0, 0] }, (g) => g.external("<a/>", { x: 0, y: 0, w: 1, h: 1 }))).toThrow(/external/);
  });

  it("rejects colours that are not #rgb or #rrggbb and colour matrices that are not 20 numbers", () => {
    expect(() => new PigmentCanvas(8, 8).fill({ kind: "rect", x: 0, y: 0, w: 1, h: 1 }, { kind: "solid", color: "red" })).toThrow(/colour/);
    expect(() => new PigmentCanvas(8, 8).group({ colorMatrix: [1, 2] }, () => {})).toThrow(/20/);
  });

  it("a colour seen before writes the same bytes as a fresh one, and a bad colour still throws after good ones", () => {
    const colors = ["#336699", "#abc", "#ABC", "#aabbcc", "#000", "#ffffff"];
    // Enough distinct colours to fill any cache several times over, each used twice.
    for (let i = 0; i < 1500; i++) colors.push(`#${(i * 2654435761 % 0xffffff).toString(16).padStart(6, "0")}`);
    const c = new PigmentCanvas(8, 8);
    const w = new CommandWriter(8, 8);
    for (const round of [0, 1]) {
      for (const [i, color] of colors.entries()) {
        const opacity = ((i + round) % 4) / 4;
        c.fill({ kind: "rect", x: 0, y: 0, w: 1, h: 1 }, { kind: "solid", color, opacity });
        const h = color.length === 4 ? [...color.slice(1)].map((d) => d + d).join("") : color.slice(1);
        const rgb = [0, 2, 4].map((k) => parseInt(h.slice(k, k + 2), 16) / 255);
        w.fill({ kind: "rect", x: 0, y: 0, w: 1, h: 1, rx: 0 }, { kind: "solid", color: [rgb[0]!, rgb[1]!, rgb[2]!, opacity] }, 1);
      }
    }
    expect(finish(c)).toEqual(w.finish());
    for (const bad of ["#33669", "336699", "#33669g", "#ABCD", "", "#abc ", 0x336699, undefined]) {
      expect(() => new PigmentCanvas(8, 8).fill({ kind: "rect", x: 0, y: 0, w: 1, h: 1 }, { kind: "solid", color: bad as string })).toThrow(/colour/);
    }
  });

  it("solid rect and ellipse fills write what the writer's generic fill writes, bad numbers included", () => {
    // PigmentCanvas writes these without building the shape and paint objects; the reference is
    // CommandWriter.fill with them, resolved as PigmentCanvas documents (q, solidOpacity, rgb / 255).
    let s = 12345;
    const rnd = () => ((s = (s * 1103515245 + 12345) >>> 0) / 2 ** 32);
    const num = (): number => {
      const k = rnd();
      if (k < 0.02) return [NaN, Infinity, -Infinity, 1e39, -1e39][Math.floor(rnd() * 5)]!;
      if (k < 0.1) return Math.round(rnd() * 8) / 4;
      return (rnd() - 0.3) * 3000;
    };
    const opac = (): number | undefined => {
      const k = rnd();
      return k < 0.3 ? undefined : k < 0.35 ? NaN : k < 0.4 ? 1.7 : rnd();
    };
    const colors = ["#fff", "#123", "#336699", "#ABCDEF", "#a0B1c2"];
    const c = new PigmentCanvas(64, 48, { x: 1.25, y: -3 });
    const w = new CommandWriter(64, 48, 1.25, -3);
    let threw = 0;
    const both = (draw: () => void, ref: () => void): void => {
      let e1: unknown, e2: unknown;
      try { draw(); } catch (e) { e1 = e; }
      try { ref(); } catch (e) { e2 = e; }
      expect(String(e1)).toBe(String(e2));
      if (e1 !== undefined) threw++;
    };
    for (let i = 0; i < 3000; i++) {
      const color = colors[i % colors.length]!;
      const h = color.length === 4 ? [...color.slice(1)].map((d) => d + d).join("") : color.slice(1);
      const rgb = [0, 2, 4].map((k) => parseInt(h.slice(k, k + 2), 16) / 255) as [number, number, number];
      const po = opac(), dop = opac();
      const opts = i % 7 === 0 ? undefined : i % 11 === 0 ? { opacity: dop, transform: [1, 0, 0.5, 1, num(), 2] as Matrix } : { opacity: dop };
      const paint = { kind: "solid" as const, color, ...(po === undefined ? {} : { opacity: po }) };
      const alpha = solidOpacity(po, opts?.opacity);
      const tr = opts?.transform ? ([...opts.transform] as Matrix) : undefined;
      if (i % 2) {
        const [x, y, ww, hh] = [num(), num(), num(), num()];
        const rx = i % 3 ? num() : undefined;
        both(
          () => c.fill({ kind: "rect", x, y, w: ww, h: hh, ...(rx === undefined ? {} : { rx }) }, paint, opts),
          () => w.fill({ kind: "rect", x: q(x), y: q(y), w: q(ww), h: q(hh), rx: q(rx ?? 0) }, { kind: "solid", color: [...rgb, alpha] }, 1, tr),
        );
      } else {
        const [cx, cy, rx, ry] = [num(), num(), num(), num()];
        both(
          () => c.fill({ kind: "ellipse", cx, cy, rx, ry }, paint, opts),
          () => w.fill({ kind: "ellipse", cx: q(cx), cy: q(cy), rx: q(rx), ry: q(ry) }, { kind: "solid", color: [...rgb, alpha] }, 1, tr),
        );
      }
      // A bad colour throws before anything is written, in both.
      if (i % 97 === 0) {
        both(
          () => c.fill({ kind: "ellipse", cx: 1, cy: 1, rx: 1, ry: 1 }, { kind: "solid", color: "#12" }),
          () => { throw new Error('colour must be "#rgb" or "#rrggbb", got "#12"'); },
        );
      }
    }
    // Bad numbers throw part way through a fill, leaving its first bytes written: both the same.
    expect(threw).toBeGreaterThan(100);
    expect(Buffer.from(finish(c)).equals(Buffer.from(w.finish()))).toBe(true);
  });

  it("a PathBuilder callback writes the same bytes as the equivalent d string", () => {
    const a = new PigmentCanvas(32, 32);
    a.fill({ kind: "path", path: "M1 2L10 2Q12 4 10 8C8 9 4 9 2 8Z", fillRule: "evenodd" }, { kind: "solid", color: "#123" });
    const b = new PigmentCanvas(32, 32);
    b.fill({ kind: "path", path: (p) => p.moveTo(1, 2).lineTo(10, 2).quadTo(12, 4, 10, 8).cubicTo(8, 9, 4, 9, 2, 8).close(), fillRule: "evenodd" }, { kind: "solid", color: "#123" });
    expect(finish(a)).toEqual(finish(b));
  });
});

describe("path parser", () => {
  const segs = (d: string) => {
    const p = parsePath(d);
    const out: number[][] = [];
    let k = 0;
    for (const v of p.verbs) {
      const n = [2, 2, 4, 6, 0][v]!;
      out.push([v, ...p.coords.slice(k, k + n)]);
      k += n;
    }
    return out;
  };

  it("absolute and relative M L H V Z, implicit lineTo after moveTo, compact numbers", () => {
    expect(segs("M1 2 3 4h5v-1H0V0z m1,1 l.5.5-1e1 0Z")).toEqual([
      [0, 1, 2], [1, 3, 4], [1, 8, 4], [1, 8, 3], [1, 0, 3], [1, 0, 0], [4],
      [0, 2, 3], [1, 2.5, 3.5], [1, -7.5, 3.5], [4],
    ]);
  });

  it("C S Q T with reflected control points, relative too", () => {
    expect(segs("M0 0C1 1 2 1 3 0S5 -1 6 0Q7 1 8 0T10 0t2 0s1 1 2 0")).toEqual([
      [0, 0, 0],
      [3, 1, 1, 2, 1, 3, 0],
      [3, 4, -1, 5, -1, 6, 0],
      [2, 7, 1, 8, 0],
      [2, 9, -1, 10, 0],
      [2, 11, 1, 12, 0],
      // s after t: no previous cubic, so the first control point is the current point.
      [3, 12, 0, 13, 1, 14, 0],
    ]);
  });

  it("arcs become cubics ending at the arc end; compact flags parse", () => {
    const s = segs("M10 50a40 40 0 0110 0A5 5 0 1 0 30 50");
    expect(s[0]).toEqual([0, 10, 50]);
    const cubics = s.slice(1);
    expect(cubics.every((c) => c[0] === 3)).toBe(true);
    expect(cubics.length).toBeGreaterThanOrEqual(2);
    // Not snapped: the end comes out of the arc maths, as in usvg (kurbo) and crates/pigment-render/src/arc.rs.
    expect(s.at(-1)![5]).toBeCloseTo(30, 9);
    expect(s.at(-1)![6]).toBeCloseTo(50, 9);
    // a zero radius arc is a line
    expect(segs("M0 0A0 5 0 0 1 4 4")).toEqual([[0, 0, 0], [1, 4, 4]]);
  });

  it("a semicircle arc lies on the circle (centre 50,50 radius 10)", () => {
    const p = parsePath("M40 50A10 10 0 0 1 60 50");
    let k = 2;
    for (let i = 1; i < p.verbs.length; i++) {
      const x = p.coords[k + 4]!, y = p.coords[k + 5]!;
      expect(Math.hypot(x - 50, y - 50)).toBeCloseTo(10, 9);
      k += 6;
    }
  });

  it("numbers after Z are an error, not an endless loop (I1)", () => {
    expect(() => parsePath("M0 0L1 1Z 2 2")).toThrow(/after Z/);
    expect(() => parsePath("M0 0L1 1z,3")).toThrow(/after Z/);
    expect(segs("M0 0L1 1ZL2 2")).toEqual([[0, 0, 0], [1, 1, 1], [4], [1, 2, 2]]);
  });

  it("tight bounds: a close returns to the subpath start; a move counts only when a segment follows (M3)", () => {
    // After Z the current point is (0, 0), so the quad's lowest point is y -5 (from (10, 10) it would be -3.33).
    expect(pathBounds(parsePath("M0 0L10 0L10 10ZQ5 -10 10 0"))).toEqual({ x0: 0, y0: -5, x1: 10, y1: 10 });
    expect(pathBounds(parsePath("M100 100M0 0L10 10M50 50"))).toEqual({ x0: 0, y0: 0, x1: 10, y1: 10 });
    expect(pathBounds(parsePath("M5 5"))).toBeNull();
  });

  it("rejects garbage", () => {
    expect(() => parsePath("M0 0 X 1 2")).toThrow(/path/);
    expect(() => parsePath("L1 2")).toThrow(/path/); // SVG: a path starts with a moveto
  });

  it("PathRecorder refuses a path that does not start with moveTo (M4)", () => {
    expect(() => new PathRecorder().lineTo(1, 1)).toThrow(/moveTo/);
    expect(() => new PigmentCanvas(8, 8).fill({ kind: "path", path: (p) => p.lineTo(1, 1) }, { kind: "solid", color: "#fff" })).toThrow(/moveTo/);
  });

  it("PathRecorder records builder calls", () => {
    const r = new PathRecorder();
    r.moveTo(1, 2).lineTo(3, 4).close();
    expect(r.data()).toEqual({ verbs: [0, 1, 4], coords: [1, 2, 3, 4] });
  });
});

describe("both adapters see the same numbers", () => {
  it("solid opacity: the bytes carry n(n(paint) x n(draw)), the number SvgCanvas writes (M5)", () => {
    const draw = (c: import("../src/canvas").Canvas) => c.fill({ kind: "rect", x: 0, y: 0, w: 4, h: 4 }, { kind: "solid", color: "#fff", opacity: 0.333 }, { opacity: 0.777 });
    const svg = new SvgCanvas(4, 4);
    draw(svg);
    // n(0.333) x n(0.777) = 0.33 x 0.78 = 0.2574 -> 0.26
    expect(svg.toSvg()).toContain(`fill-opacity="0.26"`);
    const pc = new PigmentCanvas(4, 4);
    draw(pc);
    const w = new CommandWriter(4, 4);
    w.fill({ kind: "rect", x: 0, y: 0, w: 4, h: 4, rx: 0 }, { kind: "solid", color: [1, 1, 1, 0.26] }, 1);
    expect(pc.finish().cmds).toEqual(w.finish());
  });

  it("baseFrequency is rounded to 6 decimals in both (M9)", () => {
    const draw = (c: import("../src/canvas").Canvas) => c.grain({ source: { type: "fractalNoise", baseFrequency: [0.0123456789, 0.5], octaves: 1, seed: 1 }, matrix: new Array(20).fill(0), tile: { w: 8, h: 8 } });
    const svg = new SvgCanvas(8, 8);
    draw(svg);
    expect(svg.toSvg()).toContain(`baseFrequency="0.012346 0.5"`);
    const pc = new PigmentCanvas(8, 8);
    draw(pc);
    const w = new CommandWriter(8, 8);
    w.grain({ source: { kind: 1, fx: 0.012346, fy: 0.5, octaves: 1, seed: 1, stitch: false }, matrix: new Array(20).fill(0), tileW: 8, tileH: 8, colorSpace: 1, opacity: 1 });
    expect(pc.finish().cmds).toEqual(w.finish());
  });
});
