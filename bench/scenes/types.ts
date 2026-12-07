import type { Canvas } from "../../packages/render/src/canvas";

/** A benchmark scene: one draw through the Canvas contract, sized by the canvas it is given. */
export interface Scene {
  id: string;
  title: string;
  /** Where the scene's drawing code came from, shown in the report. */
  source: string;
  draw(c: Canvas): void;
}
