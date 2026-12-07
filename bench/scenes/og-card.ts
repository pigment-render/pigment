import type { Scene } from "./types";

/** An OG card background: a dark gradient with three large blurred colour blobs and a soft vignette. */
export const ogCard: Scene = {
  id: "og-card",
  title: "OG card background",
  source: "bench/scenes/og-card.ts",
  draw(c) {
    const { width: w, height: h } = c;
    const u = Math.min(w, h) / 100;
    c.fill({ kind: "rect", x: 0, y: 0, w, h }, {
      kind: "linear", x1: 0, y1: 0, x2: 0, y2: 1,
      stops: [{ offset: 0, color: "#0b0f1f" }, { offset: 1, color: "#05060d" }],
    });
    c.group({ blur: 12 * u, region: { x: 0, y: 0, w, h }, colorSpace: "linear" }, (g) => {
      const blob = (cx: number, cy: number, rx: number, ry: number, color: string, opacity: number) =>
        g.fill({ kind: "ellipse", cx: cx * w, cy: cy * h, rx: rx * w, ry: ry * h }, { kind: "solid", color, opacity });
      blob(0.2, 0.3, 0.28, 0.42, "#4f46e5", 0.85);
      blob(0.75, 0.25, 0.24, 0.36, "#ec4899", 0.7);
      blob(0.6, 0.85, 0.32, 0.3, "#06b6d4", 0.6);
    });
    c.fill({ kind: "rect", x: 0, y: 0, w, h }, {
      kind: "radial", cx: 0.5, cy: 0.5, r: 0.75, units: "box",
      stops: [{ offset: 0.55, color: "#000000", opacity: 0 }, { offset: 1, color: "#000000", opacity: 0.55 }],
    });
  },
};
