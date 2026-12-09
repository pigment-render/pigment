// The "speed" PNG writer through the WASM build (its simd128 CRC-32 and Adler-32 run only there):
// Node's zlib inflates every IDAT (checking the Adler-32) to exactly the input pixels, every
// chunk CRC equals zlib.crc32, and the stream is stored blocks of whole rows.
import { crc32, inflateSync } from "node:zlib";
import { beforeAll, describe, expect, it } from "vitest";
import { loadPigment } from "../src/load";
import { requireWasm } from "./helpers";

beforeAll(requireWasm);

/** Premultiplied RGBA: opaque, or with `alpha` every fourth pixel transparent (colour 0). */
function pixels(w: number, h: number, alpha: boolean, seed: number): Uint8Array {
  const px = new Uint8Array(w * h * 4);
  let s = seed >>> 0 || 1;
  for (let i = 0; i < px.length; i++) {
    s ^= s << 13; s >>>= 0; s ^= s >>> 17; s ^= s << 5; s >>>= 0;
    px[i] = s & 255;
  }
  for (let p = 0; p < w * h; p++) {
    if (alpha && p % 4 === 0) px.fill(0, p * 4, p * 4 + 4);
    else px[p * 4 + 3] = 255;
  }
  return px;
}

interface Chunk { type: string; data: Uint8Array }

function chunks(png: Uint8Array): Chunk[] {
  expect([...png.subarray(0, 8)]).toEqual([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  const dv = new DataView(png.buffer, png.byteOffset, png.byteLength);
  const out: Chunk[] = [];
  for (let at = 8; at < png.length;) {
    const len = dv.getUint32(at);
    const type = String.fromCharCode(...png.subarray(at + 4, at + 8));
    expect(dv.getUint32(at + 8 + len), `${type} CRC`).toBe(crc32(png.subarray(at + 4, at + 8 + len)));
    out.push({ type, data: png.subarray(at + 8, at + 8 + len) });
    at += 12 + len;
  }
  return out;
}

/** The stored blocks' lengths (and their BFINAL flags in order). */
function storedBlocks(z: Uint8Array): number[] {
  expect([z[0], z[1]]).toEqual([0x78, 0x01]);
  const lens: number[] = [];
  let at = 2;
  for (;;) {
    const head = z[at]!;
    expect(head & 0b110, "stored block").toBe(0);
    const len = z[at + 1]! | (z[at + 2]! << 8);
    expect(len ^ (z[at + 3]! | (z[at + 4]! << 8))).toBe(0xffff);
    lens.push(len);
    at += 5 + len;
    if (head & 1) break;
  }
  expect(z.length).toBe(at + 4);
  return lens;
}

describe('encodePng "speed" (owned writer)', () => {
  const sizes: [number, number][] = [[1, 1], [1, 9], [3, 1], [7, 3], [333, 5], [1001, 70], [1920, 1080], [3840, 2160]];
  for (const alpha of [false, true]) {
    for (const [w, h] of sizes) {
      it(`${w}x${h} ${alpha ? "RGBA" : "RGB"} inflates to the input pixels, stored blocks of whole rows`, async () => {
        const api = await loadPigment();
        const rgba = pixels(w, h, alpha, w * 7919 + h);
        const png = api.encodePng(rgba, w, h, alpha, "speed");
        const ch = chunks(png);
        expect(ch.map((c) => c.type)).toEqual(["IHDR", "IDAT", "IEND"]);
        const ihdr = new DataView(ch[0]!.data.buffer, ch[0]!.data.byteOffset);
        expect([ihdr.getUint32(0), ihdr.getUint32(4), ch[0]!.data[9]]).toEqual([w, h, alpha ? 6 : 2]);

        const bpp = alpha ? 4 : 3, row = 1 + w * bpp;
        const lens = storedBlocks(ch[1]!.data);
        const per = Math.floor(65535 / row);
        lens.forEach((len, i) => {
          expect(len % row).toBe(0);
          if (i < lens.length - 1) expect(len).toBe(per * row);
        });

        const raw = inflateSync(ch[1]!.data);
        expect(raw.length).toBe(row * h);
        let bad = -1;
        for (let y = 0; y < h && bad < 0; y++) {
          if (raw[y * row] !== 0) bad = y * row;
          for (let x = 0; x < w * bpp; x++) {
            const p = y * w + Math.floor(x / bpp), c = x % bpp;
            if (raw[y * row + 1 + x] !== rgba[p * 4 + c]) { bad = y * row + 1 + x; break; }
          }
        }
        expect(bad, "first differing byte").toBe(-1);
      });
    }
  }

  // A length sweep for the simd128 kernels (pack, Adler-32, folding CRC-32): every chunk CRC must
  // equal zlib.crc32 and every IDAT must inflate (zlib checks the Adler-32) to the pixels.
  const sweep = async (cases: [number, number][]) => {
    const api = await loadPigment();
    for (const alpha of [false, true]) {
      for (const [w, h] of cases) {
        const rgba = pixels(w, h, alpha, w * 131 + h);
        const ch = chunks(api.encodePng(rgba, w, h, alpha, "speed"));
        const raw = inflateSync(ch[1]!.data);
        expect(raw.length, `${w}x${h}`).toBe((1 + w * (alpha ? 4 : 3)) * h);
      }
    }
  };

  it("sweeps widths 1 to 400 by heights 1 to 3, RGB and RGBA", async () => {
    const cases: [number, number][] = [];
    for (let w = 1; w <= 400; w++) for (let h = 1; h <= 3; h++) cases.push([w, h]);
    await sweep(cases);
  });

  it("sweeps IDAT lengths just past the folding CRC's 4,816 byte threshold", async () => {
    // Heights chosen so the image data runs from just over 4,816 bytes to about 3 rows more.
    const cases: [number, number][] = [];
    for (let w = 1; w <= 400; w++) for (const extra of [0, 1, 2]) cases.push([w, Math.ceil(4816 / (1 + 3 * w)) + extra]);
    await sweep(cases);
  });

  it("sweeps Adler-32 lengths around its 32-byte pairs, its 4,096-byte runs and its 5,536-byte blocks", async () => {
    // One row of 1 + 3w (RGB) or 1 + 4w (RGBA) bytes is one stored block's payload: widths that
    // put it just around each boundary, in random bytes and all 255 (the largest sums).
    const api = await loadPigment();
    for (const alpha of [false, true]) {
      const bpp = alpha ? 4 : 3;
      const widths = new Set<number>();
      for (const len of [32, 64, 4096, 4128, 5536, 5568, 8192, 11072, 16384]) {
        for (let d = -40; d <= 40; d++) {
          const w = Math.round((len + d - 1) / bpp);
          if (w >= 1) widths.add(w);
        }
      }
      for (const w of widths) {
        for (const white of [false, true]) {
          const rgba = white ? new Uint8Array(w * 4).fill(255) : pixels(w, 1, alpha, w * 17 + 1);
          const ch = chunks(api.encodePng(rgba, w, 1, alpha, "speed"));
          const raw = inflateSync(ch[1]!.data);
          expect(raw.length, `${w} ${alpha}`).toBe(1 + w * bpp);
        }
      }
    }
  });

  it("the Adler-32 at its largest sums: every byte 255 (white), RGB and RGBA, 1080p and 4K", async () => {
    // Node's zlib checks the Adler-32 when it inflates; each stored block is full of 255s, the
    // most the simd128 sums can hold.
    const api = await loadPigment();
    for (const [w, h] of [[1920, 1080], [3840, 2160], [5461, 7]] as const) {
      for (const alpha of [false, true]) {
        const png = api.encodePng(new Uint8Array(w * h * 4).fill(255), w, h, alpha, "speed");
        const raw = inflateSync(Buffer.concat(chunks(png).filter((c) => c.type === "IDAT").map((c) => c.data)));
        const row = 1 + w * (alpha ? 4 : 3);
        expect(raw.length).toBe(row * h);
        for (let y = 0; y < h; y++) {
          expect(raw[y * row]).toBe(0);
          expect(raw.subarray(y * row + 1, (y + 1) * row).every((v) => v === 255), `${w}x${h} row ${y}`).toBe(true);
        }
      }
    }
  });

  it("1080p RGB is 6,222,438 bytes (99 blocks of 11 rows)", async () => {
    const api = await loadPigment();
    const png = api.encodePng(pixels(1920, 1080, false, 3), 1920, 1080, false, "speed");
    expect(png.length).toBe(6_222_438);
    expect(storedBlocks(chunks(png)[1]!.data).length).toBe(99);
  });
});
