// Test helpers: resvg as the reference renderer, a small PNG decoder, and the stage 1 fidelity bar
// (docs/plans/stage-1.md; the Rust twin is crates/pigment-render/tests/common/mod.rs).
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { inflateSync } from "node:zlib";
import { Resvg } from "@resvg/resvg-js";
import type { Region } from "../src/canvas";

/** resvg's premultiplied RGBA8 rendering of a complete SVG document. */
export function resvgRgba(svg: string): { width: number; height: number; rgba: Uint8Array } {
  const img = new Resvg(svg, { font: { loadSystemFonts: false } }).render();
  return { width: img.width, height: img.height, rgba: new Uint8Array(img.pixels) };
}

/** `body` wrapped in an `<svg>` root of `w` x `h` with a matching viewBox. */
export const svgDoc = (w: number, h: number, body: string): string =>
  `<svg xmlns="http://www.w3.org/2000/svg" width="${w}" height="${h}" viewBox="0 0 ${w} ${h}">${body}</svg>`;

/** Decodes an 8 bit, non interlaced RGB or RGBA PNG. RGB pixels get alpha 255. */
export function decodePng(png: Uint8Array): { width: number; height: number; rgba: Uint8Array; colorType: number } {
  const dv = new DataView(png.buffer, png.byteOffset, png.byteLength);
  let at = 8;
  let width = 0, height = 0, colorType = 0;
  const idat: Uint8Array[] = [];
  while (at < png.length) {
    const len = dv.getUint32(at);
    const type = String.fromCharCode(...png.subarray(at + 4, at + 8));
    const data = png.subarray(at + 8, at + 8 + len);
    if (type === "IHDR") {
      width = dv.getUint32(at + 8);
      height = dv.getUint32(at + 12);
      if (data[8] !== 8 || data[12] !== 0) throw new Error("only 8 bit non interlaced PNGs");
      colorType = data[9]!;
    } else if (type === "IDAT") idat.push(data);
    at += 12 + len;
  }
  const raw = inflateSync(Buffer.concat(idat));
  const bpp = colorType === 6 ? 4 : colorType === 2 ? 3 : 0;
  if (!bpp) throw new Error(`colour type ${colorType}`);
  const stride = width * bpp;
  const out = new Uint8Array(width * height * bpp);
  for (let y = 0; y < height; y++) {
    const f = raw[y * (stride + 1)]!;
    const src = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    for (let i = 0; i < stride; i++) {
      const a = i >= bpp ? out[y * stride + i - bpp]! : 0;
      const b = y > 0 ? out[(y - 1) * stride + i]! : 0;
      const c = i >= bpp && y > 0 ? out[(y - 1) * stride + i - bpp]! : 0;
      let p: number;
      switch (f) {
        case 0: p = 0; break;
        case 1: p = a; break;
        case 2: p = b; break;
        case 3: p = (a + b) >> 1; break;
        case 4: {
          const q = a + b - c, pa = Math.abs(q - a), pb = Math.abs(q - b), pc = Math.abs(q - c);
          p = pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
          break;
        }
        default: throw new Error(`filter ${f}`);
      }
      out[y * stride + i] = (src[i]! + p) & 255;
    }
  }
  if (bpp === 4) return { width, height, rgba: out, colorType };
  const rgba = new Uint8Array(width * height * 4);
  for (let i = 0, j = 0; i < out.length; i += 3, j += 4) {
    rgba[j] = out[i]!; rgba[j + 1] = out[i + 1]!; rgba[j + 2] = out[i + 2]!; rgba[j + 3] = 255;
  }
  return { width, height, rgba, colorType };
}

export interface Fidelity { psnr: number; within2: number; within4: number; maxErr: number; pixels: number }

/** Compare `got` with `want` (both `width` pixels wide) over `region`, per channel. */
export function fidelity(got: Uint8Array, want: Uint8Array, width: number, region?: Region): Fidelity {
  if (got.length !== want.length) throw new Error(`sizes differ: ${got.length} vs ${want.length}`);
  const height = got.length / 4 / width;
  const r = region ?? { x: 0, y: 0, w: width, h: height };
  const x0 = Math.min(r.x, width), y0 = Math.min(r.y, height);
  const x1 = Math.min(r.x + r.w, width), y1 = Math.min(r.y + r.h, height);
  let sq = 0, n2 = 0, n4 = 0, maxErr = 0, pixels = 0;
  for (let y = y0; y < y1; y++) {
    for (let x = x0; x < x1; x++) {
      const i = (y * width + x) * 4;
      let worst = 0;
      for (let c = 0; c < 4; c++) {
        const d = Math.abs(got[i + c]! - want[i + c]!);
        sq += d * d;
        worst = Math.max(worst, d);
      }
      if (worst <= 2) n2++;
      if (worst <= 4) n4++;
      maxErr = Math.max(maxErr, worst);
      pixels++;
    }
  }
  if (!pixels) throw new Error("empty region");
  const mse = sq / (pixels * 4);
  return { psnr: mse === 0 ? Infinity : 10 * Math.log10((255 * 255) / mse), within2: n2 / pixels, within4: n4 / pixels, maxErr, pixels };
}

export const meetsBar = (f: Fidelity): boolean => f.psnr >= 45 && f.within2 >= 0.95 && f.within4 >= 0.995 && f.maxErr <= 16;

export const showFidelity = (f: Fidelity): string =>
  `PSNR ${f.psnr.toFixed(2)} dB, ${(f.within2 * 100).toFixed(3)}% within ±2, ${(f.within4 * 100).toFixed(3)}% within ±4, max error ${f.maxErr}, ${f.pixels} px`;

/** Fails with a clear message when the WASM build is missing (no silent skip). */
export function requireWasm(): void {
  const node = fileURLToPath(new URL("../wasm/node/pigment_wasm.js", import.meta.url));
  const web = fileURLToPath(new URL("../wasm/web/pigment_wasm_bg.wasm", import.meta.url));
  if (!existsSync(node) || !existsSync(web)) {
    throw new Error("packages/render/wasm/{node,web} is missing: run scripts/build-wasm.sh from the repo root first");
  }
}

/** A rasterizeExternal for tests: resvg renders `markup` (scene coordinates) into the output pixel box `b`. */
export function resvgExternal(view: { x: number; y: number } = { x: 0, y: 0 }) {
  return async (markup: string, b: Region): Promise<Uint8Array> => {
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${b.w}" height="${b.h}" viewBox="${b.x + view.x} ${b.y + view.y} ${b.w} ${b.h}">${markup}</svg>`;
    return resvgRgba(svg).rgba;
  };
}

/**
 * A strip render's bytes against the whole render's: the same length, no byte off by more than 12,
 * at most 1% of them off at all (a strip draws its own rows, and geometry moved to them rounds
 * differently in f32: docs/svg/README.md, "Strips"; the Rust twin is crates/pigment-render/tests/
 * strips.rs). `null` when near, else what differs.
 */
export function stripDiff(got: Uint8Array, want: Uint8Array): string | null {
  if (got.length !== want.length) return `${got.length} bytes, want ${want.length}`;
  let n = 0;
  let max = 0;
  for (let i = 0; i < got.length; i++) {
    const d = Math.abs(got[i]! - want[i]!);
    if (d) {
      n++;
      if (d > max) max = d;
    }
  }
  return max > 12 || n * 100 > got.length ? `${n} bytes differ, by up to ${max}` : null;
}
