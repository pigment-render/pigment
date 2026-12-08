// The package interface: one draw function, SVG or PNG out.

import type { Canvas, Region } from "./canvas.js";
import { loadPigment, type ExternalImage } from "./load.js";
import { PigmentCanvas } from "./pigment-canvas.js";
import { SvgCanvas } from "./svg-canvas.js";

export interface RenderPngOptions {
  /**
   * "fast" (default) may compute blurred content on a coarser grid, within the fidelity bar; "exact" is the reference.
   * "turbo" (opt in) is "fast" plus noise layers (gas, clouds) on the coarse grid: faster on noise-heavy scenes, but not
   * held to "wherever fast meets the bar, turbo does too". Check it against resvg on your own scenes before shipping it.
   */
  quality?: "fast" | "exact" | "turbo";
  /** "small" (default) compresses harder; "speed" encodes faster. */
  encode?: "small" | "speed";
  /** Keep the alpha channel (default false: an RGB PNG, right for an opaque image). */
  alpha?: boolean;
  /** Crop origin in scene coordinates: output pixel (0, 0) is scene point (x, y). Default 0, 0. */
  view?: { x: number; y: number };
  /**
   * Rasterises one `external` call: premultiplied RGBA8, exactly `bounds.w * bounds.h * 4` bytes.
   * `bounds` are integer output pixels (the external's scene bounds minus `view`, rounded outward and
   * clamped to the image), so the markup's scene point `(bounds.x + view.x, bounds.y + view.y)` is
   * the image's top left. Called once per external, in call order, each awaited before the next;
   * not called for an external whose bounds fall outside the image (it draws nothing).
   */
  rasterizeExternal: (svgMarkup: string, bounds: Region) => Promise<Uint8Array>;
}

/** Draws through SvgCanvas and returns the SVG document. */
export function renderToSvg(draw: (c: Canvas) => void, size: { width: number; height: number }): string {
  const c = new SvgCanvas(size.width, size.height);
  draw(c);
  return c.toSvg();
}

/** Draws through PigmentCanvas and renders with Pigment's WASM build. Rejects on any error, including the rasterizer's. */
export async function renderToPng(draw: (c: Canvas) => void, size: { width: number; height: number }, opts: RenderPngOptions): Promise<Uint8Array> {
  const view = opts.view ?? { x: 0, y: 0 };
  const c = new PigmentCanvas(size.width, size.height, view);
  draw(c);
  const { cmds, externals } = c.finish();
  const api = await loadPigment();
  const images: ExternalImage[] = [];
  for (const { svgMarkup, bounds } of externals) {
    const rgba = bounds.w > 0 && bounds.h > 0 ? await opts.rasterizeExternal(svgMarkup, { ...bounds }) : new Uint8Array(0);
    images.push({ rgba, ...bounds });
  }
  return api.renderPng(cmds, opts.quality ?? "fast", images, opts.encode ?? "small", opts.alpha ?? false);
}
