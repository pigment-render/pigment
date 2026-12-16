// Types for api.mjs.

/** Host pixels for one external slot: premultiplied RGBA8, `w * h * 4` bytes, at integer output pixels. */
export interface ExternalImage { rgba: Uint8Array; x: number; y: number; w: number; h: number }

/**
 * "fast", "exact" or "turbo" (see RenderPngOptions.quality), or a boolean as in earlier versions
 * (true is "exact", false is "fast").
 */
export type QualityArg = "fast" | "exact" | "turbo" | boolean;

export interface PigmentApi {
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
}

/** Renews (in place) an instance the glue marks `broken` (a call that trapped or was stopped mid-way) before the next call. */
export function bindApi(wasm: unknown): PigmentApi;
