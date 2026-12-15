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
}

/** `renew`, if given, returns a fresh bound instance; it replaces one the glue marks `broken` (a call that trapped or was stopped mid-way) before the next call. */
export function bindApi(wasm: unknown, renew?: () => unknown): PigmentApi;
