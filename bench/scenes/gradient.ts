import type { Scene } from "./types";

/** A plain three stop diagonal gradient: the cheapest scene, a floor for every engine. */
export const gradient: Scene = {
  id: "gradient",
  title: "Plain gradient",
  source: "bench/scenes/gradient.ts",
  draw(c) {
    c.fill({ kind: "rect", x: 0, y: 0, w: c.width, h: c.height }, {
      kind: "linear", x1: 0, y1: 0, x2: 1, y2: 1,
      stops: [{ offset: 0, color: "#1b1464" }, { offset: 0.55, color: "#c2306b" }, { offset: 1, color: "#f7b267" }],
    });
  },
};
