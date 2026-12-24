// Types for api.mjs.

/** Host pixels for one external slot: premultiplied RGBA8, `w * h * 4` bytes, at integer output pixels. */
export interface ExternalImage { rgba: Uint8Array; x: number; y: number; w: number; h: number }

/**
 * "fast", "exact" or "turbo" (see RenderPngOptions.quality), or a boolean as in earlier versions
 * (true is "exact", false is "fast").
 */
export type QualityArg = "fast" | "exact" | "turbo" | boolean;

export interface PigmentApi {
  /** The instance's generation: it changes when an instance broken by a stopped call is renewed (which reading this does first). */
  readonly generation: number;
  /** Renders a PGM1 command buffer to premultiplied RGBA8 (width x height from the buffer's header). */
  render(cmds: Uint8Array, quality: QualityArg, externals?: ExternalImage[]): Uint8Array;
  /** Renders a command buffer straight to PNG bytes. */
  renderPng(cmds: Uint8Array, quality: QualityArg, externals: ExternalImage[], encode: "small" | "speed", alpha: boolean): Uint8Array;
  /** Encodes premultiplied RGBA8 as PNG. */
  encodePng(rgba: Uint8Array, width: number, height: number, alpha: boolean, encode: "small" | "speed"): Uint8Array;
  /** Rows `y0..y1` of `render`'s pixels, exactly the same bytes (`width * (y1 - y0) * 4`). */
  renderRows(cmds: Uint8Array, quality: QualityArg, externals: ExternalImage[] | undefined, y0: number, y1: number): Uint8Array;
  /** Rows `y0..y1` as a strip of the picture's PNG: `stitchPng` of every strip in row order is the whole PNG. */
  renderPngStrip(cmds: Uint8Array, quality: QualityArg, externals: ExternalImage[], encode: "small" | "speed", alpha: boolean, y0: number, y1: number): Uint8Array;
  /** One PNG from strips (row order, covering every row once), their deflate blocks copied as they are. */
  stitchPng(strips: Uint8Array[]): Uint8Array;
  /**
   * The PNG as parts, without copying the strips' blocks: `head`, then each of `bodies` (views of the strips), then `tail`.
   * Only the strips' 40-byte headers cross into WASM.
   */
  stitchParts(strips: Uint8Array[]): { head: Uint8Array; tail: Uint8Array; bodies: Uint8Array[] };
  /**
   * The PNG's head and tail from the strips' 40-byte headers alone (row order): the PNG is the head, each strip's
   * blocks (the bytes after its header), the tail. For a caller that streams the blocks without holding them.
   */
  stitchHeads(headers: Uint8Array[]): { head: Uint8Array; tail: Uint8Array };
  /**
   * Builds Seedwall's nebula in WASM (track X1; packages/render/src/nebula.ts wraps it). `params`
   * and `preset` are UTF-8 (the params' form: crates/pigment-render/src/nebula/mod.rs); `frame` is
   * [width, height, crop x, crop y, crop width, crop height]; `out` 0 the scene, 1 PNG, 2 RGBA, 3 the
   * PNG strip of `rows` [y0, y1) (as `renderPngStrip` makes it from the scene; round 24).
   * The image (or strip), or with `scene` true the scene (asked for, or because it has text for the host).
   */
  nebula(params: Uint8Array, preset: Uint8Array, frame: readonly number[], out: 0 | 1 | 2 | 3, quality: QualityArg, encode: "small" | "speed", alpha: boolean, rows?: readonly [number, number]): { scene: boolean; bytes: Uint8Array };
  /**
   * Reads SVG text with pigment-svg and renders it (stage 2; the svg build only; packages/render/src/svg.ts wraps it).
   * `out` 0 the command buffer, 1 PNG, 2 RGBA, 3 the PNG strip of `rows` [y0, y1), 4 the cost features
   * (`bytes` is then a Float64Array, in `pigment_render::cost::NAMES` order), 5 the cost features of every
   * strip of `splitRows(height, k, align)` for k from 1 to `most`, `rows` being [most, align] (a Float64Array,
   * one strip's features after another), 6 the command buffer (`bytes`) and those strip costs (`costs`)
   * from one read. Returns the canvas size, every
   * feature pigment-svg skipped or approximated (`warnings`) and the ones that lost content (`unsupported`).
   * `strict` throws when there are unsupported features. Errors start with "svg invalid: ", "svg unsupported: "
   * or "svg internal: ".
   */
  svg(text: string | Uint8Array, out: 0 | 1 | 2 | 3 | 4 | 5 | 6, quality: QualityArg, encode: "small" | "speed", alpha: boolean, rows?: readonly [number, number], strict?: boolean): { width: number; height: number; warnings: string[]; unsupported: string[]; bytes: Uint8Array | Float64Array; costs?: Float64Array };
  /**
   * Adds a font (a `.ttf`: TrueType outlines) that `svg` lays text out with, for the instance's life
   * (the glue adds it again to a renewed instance). Fonts are matched as CSS matches them; a
   * character the matched font lacks comes from the first font added that has it. The svg build
   * only. Throws "svg invalid: font: ..." for bytes that are not a TrueType font.
   */
  fontAdd(bytes: Uint8Array): { family: string; style: "normal" | "italic" | "oblique"; weight: number };
  /** Removes every font added. */
  fontsClear(): void;
}

/** Renews (in place) an instance the glue marks `broken` (a call that trapped or was stopped mid-way) before the next call. */
export function bindApi(wasm: unknown): PigmentApi;
