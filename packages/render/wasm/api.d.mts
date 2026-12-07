// Types for api.mjs.

/** Host pixels for one external slot: premultiplied RGBA8, `w * h * 4` bytes, at integer output pixels. */
export interface ExternalImage { rgba: Uint8Array; x: number; y: number; w: number; h: number }

export interface PigmentApi {
  /** Renders a PGM1 command buffer to premultiplied RGBA8 (width x height from the buffer's header). */
  render(cmds: Uint8Array, exact: boolean, externals?: ExternalImage[]): Uint8Array;
  /** Renders a command buffer straight to PNG bytes. */
  renderPng(cmds: Uint8Array, exact: boolean, externals: ExternalImage[], encode: "small" | "speed", alpha: boolean): Uint8Array;
  /** Encodes premultiplied RGBA8 as PNG. */
  encodePng(rgba: Uint8Array, width: number, height: number, alpha: boolean, encode: "small" | "speed"): Uint8Array;
}

export function bindApi(wasm: unknown): PigmentApi;
