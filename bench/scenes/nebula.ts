// Seedwall's nebula `draw`, the real drawing code the benchmark claim is about.
// Source order: SEEDWALL_DIR (default: the Seedwall worktree on branch pigment-nebula), whose
// src/generators/nebula.ts exports `nebula.draw`; if that is missing, the contract-check sketch in
// docs/contract-check/nebula.draw.ts (same signature), with Seedwall's params and rng from the Seedwall checkout it imports.
import { existsSync } from "node:fs";
import { pathToFileURL } from "node:url";
import { resolve } from "node:path";
import type { Scene } from "./types";

const here = new URL(".", import.meta.url).pathname;
const WORKTREE = resolve(here, "../../../seedwall-pigment-nebula");
const SKETCH = resolve(here, "../../docs/contract-check/nebula.draw.ts");
const MAIN = resolve(here, "../../../Seedwall");

type Params = Record<string, string | number | boolean>;
type Draw = (p: Params, size: { w: number; h: number }, rng: () => number, c: import("../../packages/render/src/canvas").Canvas) => void;
interface Gen { params: Record<string, { default: string | number | boolean }>; presets: { id: string; params: Params }[]; draw?: Draw }

export interface NebulaSource { label: string; scenes: Scene[] }

export async function loadNebulaScenes(): Promise<NebulaSource | undefined> {
  const dir = resolve(process.env.SEEDWALL_DIR ?? WORKTREE);
  let root = dir;
  let label = "Seedwall's real nebula draw() (src/generators/nebula.ts, Seedwall branch pigment-nebula)";
  let draw: Draw | undefined;
  if (existsSync(`${dir}/src/generators/nebula.ts`)) {
    draw = ((await import(pathToFileURL(`${dir}/src/generators/nebula.ts`).href)) as { nebula: Gen }).nebula.draw;
  }
  if (!draw) {
    root = MAIN;
    if (!existsSync(`${MAIN}/src/generators/nebula.ts`) || !existsSync(SKETCH)) return undefined;
    draw = ((await import(pathToFileURL(SKETCH).href)) as { draw: Draw }).draw;
    label = "the contract-check sketch docs/contract-check/nebula.draw.ts (the Seedwall worktree was not found)";
  }
  const gen = ((await import(pathToFileURL(`${root}/src/generators/nebula.ts`).href)) as { nebula: Gen }).nebula;
  const { createRng } = (await import(pathToFileURL(`${root}/src/generators/shared/rng.ts`).href)) as { createRng(seed: number): () => number };
  const params = (presetId: string): Params => {
    const p: Params = Object.fromEntries(Object.entries(gen.params).map(([k, d]) => [k, d.default]));
    const preset = gen.presets.find((x) => x.id === presetId);
    if (!preset) throw new Error(`nebula preset ${presetId} not found`);
    return { ...p, ...preset.params };
  };
  const make = (id: string, title: string, preset: string): Scene => ({
    id, title, source: label,
    draw(c) {
      const p = params(preset);
      draw!(p, { w: c.width, h: c.height }, createRng(p.seed as number), c);
    },
  });
  return { label, scenes: [make("nebula-violet", "Nebula violet", "violet"), make("milky-way", "Nebula Milky Way", "milky-way")] };
}
