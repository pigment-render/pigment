import type { Scene } from "./types";

/** A noise texture: fractal and turbulence noise tinted into two layers over a dark base. */
export const noise: Scene = {
  id: "noise",
  title: "Noise texture",
  source: "bench/scenes/noise.ts",
  draw(c) {
    const { width: w, height: h } = c;
    const full = { x: 0, y: 0, w, h };
    const k = 1920 / w; // keep the same look at every size
    c.fill({ kind: "rect", x: 0, y: 0, w, h }, { kind: "solid", color: "#10131c" });
    c.noiseLayers(
      {
        sources: [
          { type: "fractalNoise", baseFrequency: 0.006 * k, octaves: 4, seed: 11 },
          { type: "turbulence", baseFrequency: [0.012 * k, 0.004 * k], octaves: 3, seed: 29 },
        ],
        layers: [
          { source: 0, matrix: [0, 0, 0, 0, 0.35, 0, 0, 0, 0, 0.45, 0, 0, 0, 0, 0.95, 1.6, 0, 0, 0, -0.55], opacity: 1 },
          { source: 1, matrix: [0, 0, 0, 0, 0.95, 0, 0, 0, 0, 0.4, 0, 0, 0, 0, 0.55, 1.4, 0, 0, 0, -0.45], opacity: 0.8, blur: 2 },
        ],
        region: full,
        colorSpace: "srgb",
      },
      (s) => s.fill({ kind: "rect", x: 0, y: 0, w, h }, { kind: "solid", color: "#ffffff" }),
    );
  },
};
