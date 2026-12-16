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
  /**
   * Builds Seedwall's nebula in WASM (track X1; packages/render/src/nebula.ts wraps it). `params`
   * and `preset` are UTF-8 (the params' form: crates/pigment-render/src/nebula/mod.rs); `frame` is
   * [width, height, crop x, crop y, crop width, crop height]; `out` 0 the scene, 1 PNG, 2 RGBA.
   * The image, or with `scene` true the scene (asked for, or because it has text for the host).
   */
  nebula(params: Uint8Array, preset: Uint8Array, frame: readonly number[], out: 0 | 1 | 2, quality: QualityArg, encode: "small" | "speed", alpha: boolean): { scene: boolean; bytes: Uint8Array };
}

/** Renews (in place) an instance the glue marks `broken` (a call that trapped or was stopped mid-way) before the next call. */
export function bindApi(wasm: unknown): PigmentApi;
