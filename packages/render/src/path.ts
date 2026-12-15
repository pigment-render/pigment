// Paths: SVG `d` strings to absolute segments (M L H V C S Q T A Z, absolute and relative; arcs
// become cubics exactly as usvg makes them), a PathBuilder that records segments, the `d` string
// SvgCanvas writes for a builder callback, and tight bounds for box-unit gradients.

import type { PathBuilder } from "./canvas.js";
import { n } from "./num.js";
import type { PathData } from "./writer.js";

const COORDS = [2, 2, 4, 6, 0];

/** Records PathBuilder calls as absolute segments. */
export class PathRecorder implements PathBuilder {
  private verbs: number[] = [];
  private coords: number[] = [];
  constructor(private readonly round: (v: number) => number = (v) => v) {}
  moveTo(x: number, y: number): this { return this.add(0, x, y); }
  lineTo(x: number, y: number): this { return this.add(1, x, y); }
  quadTo(x1: number, y1: number, x: number, y: number): this { return this.add(2, x1, y1, x, y); }
  cubicTo(x1: number, y1: number, x2: number, y2: number, x: number, y: number): this { return this.add(3, x1, y1, x2, y2, x, y); }
  close(): this { return this.add(4); }
  data(): PathData { return { verbs: this.verbs, coords: this.coords }; }
  private add(verb: number, ...c: number[]): this {
    // tiny-skia would start a path that does not begin with a move at 0,0 while resvg draws nothing.
    if (this.verbs.length === 0 && verb !== 0) throw new Error("path: a path starts with moveTo");
    this.verbs.push(verb);
    for (const v of c) this.coords.push(this.round(v));
    return this;
  }
}

/** The `d` string for recorded segments, numbers through Seedwall's n(). */
export function toD(p: PathData): string {
  const L = "MLQC";
  let d = "";
  let k = 0;
  for (const v of p.verbs) {
    if (v === 4) { d += "Z"; continue; }
    const c = COORDS[v]!;
    d += L[v]! + p.coords.slice(k, k + c).map(n).join(" ");
    k += c;
  }
  return d;
}

/**
 * Tight bounds of the path (curve extrema, not control points), as usvg's object bounding box
 * (tiny-skia `compute_tight_bounds`): a move counts only once a segment follows it, and a close
 * returns to the subpath start. Null when empty.
 */
export function pathBounds(p: PathData): { x0: number; y0: number; x1: number; y1: number } | null {
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  const add = (x: number, y: number) => { x0 = Math.min(x0, x); y0 = Math.min(y0, y); x1 = Math.max(x1, x); y1 = Math.max(y1, y); };
  const c = p.coords;
  let k = 0, cx = 0, cy = 0, sx = 0, sy = 0;
  let pending = false; // a move not yet followed by a segment
  const start = () => { if (pending) { add(cx, cy); pending = false; } };
  for (const v of p.verbs) {
    switch (v) {
      case 0: cx = sx = c[k]!; cy = sy = c[k + 1]!; pending = true; k += 2; break;
      case 1: start(); cx = c[k]!; cy = c[k + 1]!; add(cx, cy); k += 2; break;
      case 4: pending = false; cx = sx; cy = sy; break;
      case 2: {
        start();
        const [ax, ay, bx, by] = [c[k]!, c[k + 1]!, c[k + 2]!, c[k + 3]!];
        for (const t of [quadExtremum(cx, ax, bx), quadExtremum(cy, ay, by)]) {
          if (t > 0 && t < 1) { const u = 1 - t; add(u * u * cx + 2 * u * t * ax + t * t * bx, u * u * cy + 2 * u * t * ay + t * t * by); }
        }
        add(bx, by); cx = bx; cy = by; k += 4; break;
      }
      case 3: {
        start();
        const [ax, ay, bx, by, ex, ey] = [c[k]!, c[k + 1]!, c[k + 2]!, c[k + 3]!, c[k + 4]!, c[k + 5]!];
        for (const t of [...cubicExtrema(cx, ax, bx, ex), ...cubicExtrema(cy, ay, by, ey)]) {
          const u = 1 - t;
          add(u * u * u * cx + 3 * u * u * t * ax + 3 * u * t * t * bx + t * t * t * ex, u * u * u * cy + 3 * u * u * t * ay + 3 * u * t * t * by + t * t * t * ey);
        }
        add(ex, ey); cx = ex; cy = ey; k += 6; break;
      }
    }
  }
  return x0 <= x1 ? { x0, y0, x1, y1 } : null;
}

const quadExtremum = (a: number, b: number, c: number): number => {
  const den = a - 2 * b + c;
  return den === 0 ? -1 : (a - b) / den;
};

function cubicExtrema(p0: number, p1: number, p2: number, p3: number): number[] {
  // Derivative / 3: a t^2 + b t + c.
  const a = -p0 + 3 * p1 - 3 * p2 + p3, b = 2 * (p0 - 2 * p1 + p2), c = p1 - p0;
  const out: number[] = [];
  if (Math.abs(a) < 1e-12) {
    if (b !== 0) out.push(-c / b);
  } else {
    const disc = b * b - 4 * a * c;
    if (disc >= 0) {
      const s = Math.sqrt(disc);
      out.push((-b + s) / (2 * a), (-b - s) / (2 * a));
    }
  }
  return out.filter((t) => t > 0 && t < 1);
}

/** Parses an SVG path `d` string into absolute segments. Throws on malformed data. */
export function parsePath(d: string): PathData {
  const rec = new PathRecorder();
  const s = new Scanner(d);
  let cx = 0, cy = 0, sx = 0, sy = 0;
  // Last control point, for S and T reflection, and the command it came from.
  let lcx = 0, lcy = 0, last = "";
  let cmd = "";
  let started = false;
  for (;;) {
    s.skipSpace();
    if (s.done()) break;
    const ch = s.peek();
    if (isLetter(ch.charCodeAt(0))) { cmd = ch; s.next(); }
    else if (!cmd) s.fail("expected a command");
    else if (cmd === "Z" || cmd === "z") s.fail("expected a command after Z");
    else if (cmd === "M") cmd = "L"; // pairs after a moveto are linetos
    else if (cmd === "m") cmd = "l";
    const rel = cmd === cmd.toLowerCase();
    const up = cmd.toUpperCase();
    if (!started && up !== "M") s.fail("a path starts with M");
    const ox = rel ? cx : 0, oy = rel ? cy : 0;
    switch (up) {
      case "M": {
        const x = s.num() + ox, y = s.num() + oy;
        rec.moveTo(x, y); cx = sx = x; cy = sy = y; started = true; break;
      }
      case "L": { const x = s.num() + ox, y = s.num() + oy; rec.lineTo(x, y); cx = x; cy = y; break; }
      case "H": { const x = s.num() + ox; rec.lineTo(x, cy); cx = x; break; }
      case "V": { const y = s.num() + oy; rec.lineTo(cx, y); cy = y; break; }
      case "C": {
        const x1 = s.num() + ox, y1 = s.num() + oy, x2 = s.num() + ox, y2 = s.num() + oy, x = s.num() + ox, y = s.num() + oy;
        rec.cubicTo(x1, y1, x2, y2, x, y); lcx = x2; lcy = y2; cx = x; cy = y; break;
      }
      case "S": {
        const [x1, y1] = last === "C" || last === "S" ? [2 * cx - lcx, 2 * cy - lcy] : [cx, cy];
        const x2 = s.num() + ox, y2 = s.num() + oy, x = s.num() + ox, y = s.num() + oy;
        rec.cubicTo(x1, y1, x2, y2, x, y); lcx = x2; lcy = y2; cx = x; cy = y; break;
      }
      case "Q": {
        const x1 = s.num() + ox, y1 = s.num() + oy, x = s.num() + ox, y = s.num() + oy;
        rec.quadTo(x1, y1, x, y); lcx = x1; lcy = y1; cx = x; cy = y; break;
      }
      case "T": {
        const [x1, y1] = last === "Q" || last === "T" ? [2 * cx - lcx, 2 * cy - lcy] : [cx, cy];
        const x = s.num() + ox, y = s.num() + oy;
        rec.quadTo(x1, y1, x, y); lcx = x1; lcy = y1; cx = x; cy = y; break;
      }
      case "A": {
        const rx = s.num(), ry = s.num(), rot = s.num(), large = s.flag(), sweep = s.flag();
        const x = s.num() + ox, y = s.num() + oy;
        const curved = arcToCubics(cx, cy, x, y, rx, ry, (rot * Math.PI) / 180, large, sweep, 0.1, (a, b, c2, d2, e, f) => rec.cubicTo(a, b, c2, d2, e, f));
        if (!curved) rec.lineTo(x, y);
        cx = x; cy = y; break;
      }
      case "Z": rec.close(); cx = sx; cy = sy; break;
      default: s.fail(`unknown command ${cmd}`);
    }
    last = up;
  }
  return rec.data();
}

// Characters by code, without regular expressions: a fresh request runs the parser cold, and a
// regex is compiled on its first use.

/** [A-Za-z]. */
const isLetter = (c: number): boolean => (c >= 65 && c <= 90) || (c >= 97 && c <= 122);
/** \d (ASCII digits only, as in a regex). */
const isDigit = (c: number): boolean => c >= 48 && c <= 57;
/** [\s,]: a comma, or a regex's \s (ASCII whitespace, NBSP, the Unicode spaces, line and paragraph separators, BOM). */
function isSpaceOrComma(c: number): boolean {
  if (c === 32 || c === 44 || (c >= 9 && c <= 13)) return true;
  if (c < 0xa0) return false;
  return c === 0xa0 || c === 0x1680 || (c >= 0x2000 && c <= 0x200a) || c === 0x2028 || c === 0x2029 || c === 0x202f || c === 0x205f || c === 0x3000 || c === 0xfeff;
}

class Scanner {
  private i = 0;
  constructor(private readonly d: string) {}
  done(): boolean { return this.i >= this.d.length; }
  peek(): string { return this.d[this.i]!; }
  next(): void { this.i++; }
  fail(why: string): never { throw new Error(`path: ${why} at ${this.i} in "${this.d.length > 60 ? this.d.slice(0, 60) + "..." : this.d}"`); }
  skipSpace(): void { while (this.i < this.d.length && isSpaceOrComma(this.d.charCodeAt(this.i))) this.i++; }
  /** A number as /^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?/ matches it (the longest such prefix). */
  num(): number {
    this.skipSpace();
    const d = this.d, start = this.i;
    // charCodeAt past the end is NaN, which no test below accepts.
    let i = start;
    let c = d.charCodeAt(i);
    if (c === 43 || c === 45) c = d.charCodeAt(++i);
    if (isDigit(c)) {
      do c = d.charCodeAt(++i); while (isDigit(c));
      if (c === 46) do c = d.charCodeAt(++i); while (isDigit(c));
    } else if (c === 46 && isDigit(d.charCodeAt(i + 1))) {
      i++;
      do c = d.charCodeAt(++i); while (isDigit(c));
    } else this.fail("expected a number");
    // An exponent counts only with at least one digit.
    if (c === 101 || c === 69) {
      let j = i + 1;
      const s = d.charCodeAt(j);
      if (s === 43 || s === 45) j++;
      if (isDigit(d.charCodeAt(j))) {
        do j++; while (isDigit(d.charCodeAt(j)));
        i = j;
      }
    }
    this.i = i;
    return Number(d.slice(start, i));
  }
  flag(): boolean {
    this.skipSpace();
    const c = this.d[this.i];
    if (c !== "0" && c !== "1") this.fail("expected an arc flag");
    this.i++;
    return c === "1";
  }
}

/**
 * The SVG arc from (x0, y0) to (x, y) as cubics, the way usvg makes them: a port of kurbo
 * (`SvgArc` to `Arc::from_svg_arc` to `Arc::append_iter`), the same as
 * crates/pigment-render/src/arc.rs. Returns false (emits nothing) when the arc is a straight line.
 */
export function arcToCubics(
  x0: number, y0: number, x: number, y: number, radX: number, radY: number, xRotation: number,
  largeArc: boolean, sweep: boolean, tolerance: number,
  cubic: (x1: number, y1: number, x2: number, y2: number, x: number, y: number) => void,
): boolean {
  if (Math.abs(radX) <= 1e-5 || Math.abs(radY) <= 1e-5 || (x0 === x && y0 === y)) return false;
  let rx = Math.abs(radX), ry = Math.abs(radY);
  const xr = xRotation % (2 * Math.PI);
  const sinPhi = Math.sin(xr), cosPhi = Math.cos(xr);
  const hdX = (x0 - x) * 0.5, hdY = (y0 - y) * 0.5;
  const hsX = (x0 + x) * 0.5, hsY = (y0 + y) * 0.5;
  const px = cosPhi * hdX + sinPhi * hdY, py = -sinPhi * hdX + cosPhi * hdY;
  const rf = (px * px) / (rx * rx) + (py * py) / (ry * ry);
  if (rf > 1) { const sc = Math.sqrt(rf); rx *= sc; ry *= sc; }
  const rxry = rx * ry, rxpy = rx * py, rypx = ry * px;
  const sumOfSq = rxpy * rxpy + rypx * rypx;
  const signCoe = largeArc === sweep ? -1 : 1;
  const coe = signCoe * Math.sqrt(Math.abs((rxry * rxry - sumOfSq) / sumOfSq));
  const tcx = (coe * rxpy) / ry, tcy = (-coe * rypx) / rx;
  const cx = cosPhi * tcx - sinPhi * tcy + hsX, cy = sinPhi * tcx + cosPhi * tcy + hsY;
  const startAngle = Math.atan2((py - tcy) / ry, (px - tcx) / rx);
  let sweepAngle = (Math.atan2((-py - tcy) / ry, (-px - tcx) / rx) - startAngle) % (2 * Math.PI);
  if (sweep && sweepAngle < 0) sweepAngle += 2 * Math.PI;
  else if (!sweep && sweepAngle > 0) sweepAngle -= 2 * Math.PI;

  const sign = Math.sign(sweepAngle);
  const scaledErr = Math.max(rx, ry) / tolerance;
  const nErr = Math.max(Math.pow(1.1163 * scaledErr, 1 / 6), 3.999_999);
  const steps = Math.ceil(nErr * Math.abs(sweepAngle) * (1 / (2 * Math.PI)));
  const angleStep = sweepAngle / steps;
  const armLen = (4 / 3) * Math.abs(Math.tan(0.25 * angleStep)) * sign;
  const sample = (angle: number): [number, number] => {
    const u = rx * Math.cos(angle), v = ry * Math.sin(angle);
    const s = Math.sin(xRotation), c = Math.cos(xRotation);
    return [u * c - v * s, u * s + v * c];
  };
  let angle0 = startAngle;
  let p0 = sample(angle0);
  for (let i = 0; i < steps; i++) {
    const angle1 = angle0 + angleStep;
    const a = sample(angle0 + Math.PI / 2);
    const p1x = p0[0] + armLen * a[0], p1y = p0[1] + armLen * a[1];
    const p3 = sample(angle1);
    const b = sample(angle1 + Math.PI / 2);
    const p2x = p3[0] - armLen * b[0], p2y = p3[1] - armLen * b[1];
    angle0 = angle1;
    p0 = p3;
    cubic(cx + p1x, cy + p1y, cx + p2x, cy + p2y, cx + p3[0], cy + p3[1]);
  }
  return true;
}
