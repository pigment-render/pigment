// Round 21's cold-path rewrites against the code they replaced: the colour and path parsers read by
// character code instead of regular expressions, and the solid fill fast path. Each is checked
// against a copy of the old regex version on hand-picked and generated inputs (same results, same
// errors), so the rewrite cannot change which strings are accepted or what they parse to.
import { describe, expect, it } from "vitest";
import { checkColor, parseColor, parseRgb } from "../src/color";
import { parsePath } from "../src/path";
import { PigmentCanvas } from "../src/pigment-canvas";
import { CommandWriter } from "../src/writer";
import type { Paint, Shape } from "../src/canvas";

// ---- the replaced code, verbatim apart from names ----
const HEX = /^#([0-9a-fA-F]{3}|[0-9a-fA-F]{6})$/;
function oldRgb(c: string): [number, number, number] {
  if (typeof c !== "string" || !HEX.test(c)) throw new Error(`colour must be "#rgb" or "#rrggbb", got ${JSON.stringify(c)}`);
  const h = c.length === 4 ? [...c.slice(1)].map((d) => d + d).join("") : c.slice(1);
  return [parseInt(h.slice(0, 2), 16) / 255, parseInt(h.slice(2, 4), 16) / 255, parseInt(h.slice(4, 6), 16) / 255];
}
/** The old Scanner's number and separator rules, as a tokenizer: the numbers it reads from `s` at each step. */
const oldSpace = (ch: string) => /[\s,]/.test(ch);
function oldNum(d: string, i: number): { v: number; i: number } | null {
  while (i < d.length && oldSpace(d[i]!)) i++;
  const m = /^[+-]?(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?/.exec(d.slice(i));
  return m ? { v: Number(m[0]), i: i + m[0].length } : null;
}

/** A small deterministic generator (mulberry32). */
function rng(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
const outcome = <T>(f: () => T): { ok: T } | { err: string } => {
  try {
    return { ok: f() };
  } catch (e) {
    return { err: (e as Error).message };
  }
};

describe("colour parsing without a regex", () => {
  const fixed = [
    "#fff", "#FFF", "#Ff0", "#000000", "#abcdef", "#ABCDEF", "#0a0B0c", "#123", "#fff4e8",
    "", "#", "#ff", "#ffff", "#fffff", "#fffffff", "fff", "#ggg", "#12345g", "# fff", "#fff ", " #fff", "#fff\n",
    "#١٢٣", "#ｆｆｆ", "#-12", "#+12", "#1.2", "＃fff", "#fFfFfF", "#09aF",
  ];
  it("accepts and parses exactly what the regex did (fixed cases)", () => {
    for (const c of fixed) {
      expect(outcome(() => [...parseRgb(c)]), c).toEqual(outcome(() => oldRgb(c)));
      expect(outcome(() => checkColor(c)), c).toEqual(outcome(() => (oldRgb(c), c)));
    }
  });
  it("accepts and parses exactly what the regex did (20,000 generated strings)", () => {
    const r = rng(21);
    const alphabet = "#0123456789abcdefABCDEFgGxX ,.-\n ";
    for (let k = 0; k < 20_000; k++) {
      const len = Math.floor(r() * 9);
      let c = r() < 0.7 ? "#" : "";
      for (let i = 0; i < len; i++) c += alphabet[Math.floor(r() * alphabet.length)];
      expect(outcome(() => [...parseRgb(c)]), JSON.stringify(c)).toEqual(outcome(() => oldRgb(c)));
    }
  });
  it("throws the same error for values that are not strings", () => {
    for (const c of [undefined, null, 0xfff, ["#fff"], { toString: () => "#fff" }] as unknown[]) {
      expect(outcome(() => parseRgb(c as string))).toEqual(outcome(() => oldRgb(c as string)));
      expect(outcome(() => checkColor(c as string))).toEqual(outcome(() => oldRgb(c as string)));
    }
  });
  it("parseColor adds the alpha and returns a fresh array", () => {
    const a = parseColor("#336699", 0.5), b = parseColor("#336699", 0.5);
    expect(a).toEqual([0x33 / 255, 0x66 / 255, 0x99 / 255, 0.5]);
    expect(a).not.toBe(b);
  });
});

describe("path numbers and separators without a regex", () => {
  // Numbers read one after another with the old rules vs parsePath reading them as M/L coordinates.
  const numbers = (d: string): ({ v: number[] } | { err: true }) => {
    const v: number[] = [];
    let i = 0;
    for (;;) {
      let j = i;
      while (j < d.length && oldSpace(d[j]!)) j++;
      if (j >= d.length) return { v };
      const n = oldNum(d, i);
      if (!n) return { err: true };
      v.push(n.v + 0); // parsePath adds the origin (0 for an absolute command): -0 reads as 0, as before
      i = n.i;
    }
  };
  const viaPath = (body: string): ({ v: number[] } | { err: true }) => {
    // "M" followed by an even count of numbers is a move then lines, whose coordinates are the numbers in order.
    try {
      return { v: parsePath(`M${body}`).coords };
    } catch {
      return { err: true };
    }
  };
  const fixed = [
    "1 2", "1,2", "1-2", "1.5.5", ".5.5", "-.5-.5", "+1+2", "1e2 3", "1e 2", "1E+2 3", "1e-2 3", "1.e5 1", "1. 2",
    "0.0.0.0", "1e2e3 4", "1e+ 2", "-0 0", "00012 3", " \t\n\r\f\v1,,2", "1 2", "1 2", "1　2", "1﻿2",
    "1​2", "1\u00852", "١ 2", "1 2,", "- 1", ". 5", "1 .", "e1 2", "1 2 3", "9007199254740993 1", "1e400 1", "1e-400 1",
  ];
  it("reads the same numbers as the regex did, and fails where it failed (fixed cases)", () => {
    for (const s of fixed) {
      const want = numbers(s);
      // An odd count of numbers is malformed as a path either way; compare only the clean even cases' values.
      const got = viaPath(s);
      if ("v" in want && want.v.length % 2 === 0 && want.v.length > 0) expect(got, JSON.stringify(s)).toEqual(want);
      if ("err" in want) expect(got, JSON.stringify(s)).toEqual({ err: true });
    }
  });
  it("reads the same numbers as the regex did (20,000 generated strings)", () => {
    const r = rng(7);
    const alphabet = "0123456789.eE+-, \t\n  ";
    for (let k = 0; k < 20_000; k++) {
      const len = 1 + Math.floor(r() * 14);
      let s = "";
      for (let i = 0; i < len; i++) s += alphabet[Math.floor(r() * alphabet.length)];
      const want = numbers(s), got = viaPath(s);
      if ("v" in want && want.v.length % 2 === 0 && want.v.length > 0) expect(got, JSON.stringify(s)).toEqual(want);
      if ("err" in want) expect(got, JSON.stringify(s)).toEqual({ err: true });
    }
  });
  it("keeps the error messages and positions (taken from the old parser)", () => {
    const old: [string, string][] = [
      ["M1 2L3 x", 'path: expected a number at 7 in "M1 2L3 x"'],
      ["M1 2L3 -", 'path: expected a number at 7 in "M1 2L3 -"'],
      ["M1 2A1 1 0 2 0 3 3", 'path: expected an arc flag at 11 in "M1 2A1 1 0 2 0 3 3"'],
      ["M1 2 X", 'path: unknown command X at 6 in "M1 2 X"'],
      ["1 2", 'path: expected a command at 0 in "1 2"'],
      ["\u00e9", 'path: expected a command at 0 in "\u00e9"'],
      ["M1 2L3 4 5", 'path: expected a number at 10 in "M1 2L3 4 5"'],
      ["M1,2Z 3 4", 'path: expected a command after Z at 6 in "M1,2Z 3 4"'],
      ["M1 2 3", 'path: expected a number at 6 in "M1 2 3"'],
    ];
    for (const [d, message] of old) expect(() => parsePath(d), d).toThrow(new Error(message));
    expect(parsePath("").verbs).toEqual([]);
  });
});

describe("the solid fill fast path", () => {
  // The fast path against the general one: a solid ellipse or rect with a transform goes the general
  // way, so `transform: identity` is the same draw through the other path, minus the matrix bytes.
  const both = (shape: Shape, paint: Paint, opts?: { opacity?: number }): [number[], number[]] => {
    const a = new PigmentCanvas(4, 4), b = new PigmentCanvas(4, 4);
    a.fill(shape, paint, opts);
    b.fill(shape, paint, { ...opts, transform: [1, 0, 0, 1, 0, 0] });
    const fa = [...a.finish().cmds], fb = [...b.finish().cmds];
    // Drop the general path's matrix (flag 1 and six f32) to compare: fast writes flag 0.
    const head = fb.length - 1 - 1 - 24;
    return [fa, [...fb.slice(0, head), 0, 0]];
  };
  const shapes: Shape[] = [
    { kind: "ellipse", cx: 1.005, cy: -2.675, rx: 0.004, ry: 3 },
    { kind: "rect", x: 0, y: 0, w: 4, h: 4 },
    { kind: "rect", x: 1.115, y: 2, w: 3, h: 1e9, rx: 0.335 },
  ];
  const opacities: ({ paint?: number; draw?: number })[] = [{}, { paint: 0.555 }, { draw: 0.445 }, { paint: 0.5, draw: 0.5 }, { paint: 0 }, { draw: 1.5 }, { paint: -1 }];
  it("writes what the general path writes, for every opacity combination", () => {
    for (const s of shapes)
      for (const o of opacities) {
        const paint: Paint = o.paint === undefined ? { kind: "solid", color: "#a1b2c3" } : { kind: "solid", color: "#a1b2c3", opacity: o.paint };
        const [fast, general] = both(s, paint, o.draw === undefined ? undefined : { opacity: o.draw });
        expect(fast, JSON.stringify([s, o])).toEqual(general);
      }
  });
  it("treats null options as none", () => {
    const a = new PigmentCanvas(4, 4), b = new PigmentCanvas(4, 4);
    a.fill({ kind: "ellipse", cx: 1, cy: 1, rx: 1, ry: 1 }, { kind: "solid", color: "#fff" }, null as unknown as undefined);
    b.fill({ kind: "ellipse", cx: 1, cy: 1, rx: 1, ry: 1 }, { kind: "solid", color: "#fff" });
    expect([...a.finish().cmds]).toEqual([...b.finish().cmds]);
  });
  it("throws for a number that is not finite, as before", () => {
    for (const bad of [NaN, Infinity, -Infinity]) {
      expect(() => new PigmentCanvas(4, 4).fill({ kind: "ellipse", cx: bad, cy: 0, rx: 1, ry: 1 }, { kind: "solid", color: "#fff" })).toThrow(/is not a finite number/);
      expect(() => new PigmentCanvas(4, 4).fill({ kind: "rect", x: 0, y: 0, w: 1, h: 1, rx: bad }, { kind: "solid", color: "#fff" })).toThrow(/is not a finite number/);
      expect(() => new PigmentCanvas(4, 4).fill({ kind: "rect", x: 0, y: 0, w: 1, h: 1 }, { kind: "solid", color: "#fff", opacity: bad })).toThrow(/is not a finite number/);
      expect(() => new PigmentCanvas(4, 4).fill({ kind: "ellipse", cx: 0, cy: 0, rx: 1, ry: 1 }, { kind: "solid", color: "#fff" }, { opacity: bad })).toThrow(/is not a finite number/);
    }
  });
  it("checks the colour before the numbers, as before", () => {
    expect(() => new PigmentCanvas(4, 4).fill({ kind: "ellipse", cx: NaN, cy: 0, rx: 1, ry: 1 }, { kind: "solid", color: "red" })).toThrow(/colour must be/);
  });
  it("writes 40 bytes per ellipse and 44 per rect, across buffer growth", () => {
    const c = new PigmentCanvas(8192, 8192);
    for (let i = 0; i < 5000; i++) c.fill(i % 2 ? { kind: "rect", x: i, y: -i, w: 1, h: 1 } : { kind: "ellipse", cx: i, cy: i, rx: 1, ry: 1 }, { kind: "solid", color: "#fff" });
    // Header 20, End 1.
    expect(c.finish().cmds.length).toBe(20 + 2500 * 40 + 2500 * 44 + 1);
  });
});

describe("the writer's buffer, reused across scenes", () => {
  const scene = (c: PigmentCanvas, k: number) => {
    for (let i = 0; i < 300; i++) c.fill({ kind: "ellipse", cx: i + k, cy: i, rx: 1, ry: 1 }, { kind: "solid", color: "#fff" }, { opacity: 0.5 });
  };
  const alone = (k: number) => {
    const c = new PigmentCanvas(64, 64);
    scene(c, k);
    return [...c.finish().cmds];
  };
  it("a scene built after a bigger one gives the same bytes as built alone, and earlier outputs are not touched", () => {
    const big = new PigmentCanvas(64, 64);
    for (let i = 0; i < 5000; i++) big.fill({ kind: "rect", x: i, y: 0, w: 1, h: 1 }, { kind: "solid", color: "#123" });
    const bigOut = big.finish().cmds;
    const bigCopy = [...bigOut];
    const want = alone(1);
    for (let k = 0; k < 3; k++) expect(alone(1)).toEqual(want);
    expect([...bigOut]).toEqual(bigCopy);
  });
  it("writers in progress at the same time do not share a buffer", () => {
    const a = new PigmentCanvas(64, 64), b = new PigmentCanvas(64, 64);
    for (let i = 0; i < 300; i++) {
      a.fill({ kind: "ellipse", cx: i + 1, cy: i, rx: 1, ry: 1 }, { kind: "solid", color: "#fff" }, { opacity: 0.5 });
      b.fill({ kind: "ellipse", cx: i + 2, cy: i, rx: 1, ry: 1 }, { kind: "solid", color: "#fff" }, { opacity: 0.5 });
    }
    const outA = [...a.finish().cmds];
    // b is still writing when a gives its buffer back, and a new canvas takes it.
    const c = new PigmentCanvas(64, 64);
    scene(c, 3);
    expect([...b.finish().cmds]).toEqual(alone(2));
    expect(outA).toEqual(alone(1));
    expect([...c.finish().cmds]).toEqual(alone(3));
  });
  it("a second finish appends another End without touching the first output or the next scene", () => {
    const w = new CommandWriter(4, 4);
    w.fill({ kind: "rect", x: 0, y: 0, w: 4, h: 4, rx: 0 }, { kind: "solid", color: [1, 1, 1, 1] }, 1);
    const first = w.finish();
    const firstCopy = [...first];
    const next = new PigmentCanvas(64, 64); // takes the buffer w gave back
    scene(next, 4);
    const second = w.finish();
    expect([...first]).toEqual(firstCopy);
    expect([...second]).toEqual([...firstCopy, 0]);
    expect([...next.finish().cmds]).toEqual(alone(4));
  });
  it("a scene that throws part way does not leave bytes in the next one", () => {
    const bad = new PigmentCanvas(64, 64);
    scene(bad, 9);
    expect(() => bad.fill({ kind: "ellipse", cx: NaN, cy: 0, rx: 1, ry: 1 }, { kind: "solid", color: "#fff" })).toThrow();
    expect(alone(5)).toEqual(alone(5));
    const c = new PigmentCanvas(1, 1);
    expect([...c.finish().cmds]).toEqual([0x50, 0x47, 0x4d, 0x31, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
  });
});
