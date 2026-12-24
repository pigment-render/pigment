<p align="center">
  <img src="brand/mark.svg" alt="Pigment logo: a disc drawn half in coarse squares and half smooth" width="120">
</p>

<h1 align="center">Pigment</h1>

A fast renderer for generated images. You describe a picture through one small drawing interface, `Canvas`: shapes, paths, gradients, groups with blur, colour matrices and masks, layered noise, and film grain. Pigment turns it into SVG or into PNG pixels from a Rust engine compiled to WebAssembly.

It is built for [Seedwall](https://seedwall.suryansh.work)'s wallpaper generators first, and open for anyone to use.

## Status

Published on npm as [`pigment-render`](https://www.npmjs.com/package/pigment-render) (0.x: the API may still change). Install with `npm install pigment-render`; usage is in [`packages/render/README.md`](packages/render/README.md).

- `packages/render/src/canvas.ts`: the drawing contract every adapter and caller codes against.
- `docs/contract-check/nebula.draw.ts`: Seedwall's nebula wallpaper drawn through that contract only, as proof that it covers everything nebula draws.
- `docs/design.md` and `docs/plans/stage-1.md`: the design and the plan.
- `docs/plans/stage-2.md`: every Seedwall generator as a PNG on Workers Free, with measured per-generator results. `pigment-render/svg` renders SVG text to PNG with Pigment's own SVG reader.
- No runtime dependencies: the Rust crates use std and alloc only. tiny-skia and resvg are test oracles (dev-dependencies). `scripts/check-deps.sh` checks this.

## Benchmark

Seedwall's nebula wallpaper, drawn and saved as PNG. Each time is the median of 9 runs on an Apple M4, measured against resvg on the same picture.

| Engine | 1080p | 4K | Looks the same as resvg |
|---|---|---|---|
| resvg, native | 537.4 ms | 2297.0 ms | reference |
| resvg, WebAssembly | 1676.0 ms | 7055.8 ms | reference |
| **Pigment, WebAssembly, Fast** | **26.5 ms** | **93.5 ms** | yes (53.7 dB, worst pixel 5 off) |
| Pigment, WebAssembly, Exact | 503.9 ms | 2084.0 ms | yes (61.7 dB, worst pixel 4 off) |
| Pigment, WebAssembly, Turbo (opt in) | 8.6 ms | 27.7 ms | yes (53.5 dB, worst pixel 7 off) |

Times are draw plus PNG encode (Pigment's "speed" setting). Fast is about 63x faster than resvg in WebAssembly and about 20x faster than native resvg at 1080p. Exact is the careful reference mode, and it takes about as long as native resvg. Pigment's fastest PNG setting writes larger files (5.9 MB against 2.7 MB at 1080p). With the "small" setting the files are the same size as resvg's, Fast takes 36.6 ms, and it is about 46x and 15x faster.

An opt-in Turbo mode (`quality: "turbo"`) also puts noise layers (the nebula's gas) on Fast's coarse grid: nebula draws and encodes in 8.6 ms instead of Fast's 26.5 at 1080p, still within the bar. It is not held to Fast's no-regression rule, so check it against resvg on your own scenes before shipping it; its benchmark rows are reported, not gated.

Every Fast and Exact row meets the quality bar on all five scenes at both sizes. Turbo misses it on the OG card scene. The full results, with every scene and both PNG settings, are in [`docs/benchmark.md`](docs/benchmark.md). To run it yourself: `node bench/run.mjs`. Numbers depend on the machine, so rerun before quoting them.

Stage 1 aims for 5 ms on nebula 1080p in WebAssembly. Progress, round by round, is in [`docs/perf-log.md`](docs/perf-log.md).

## Checking the contract

```sh
cd packages/render
npm install
npm run typecheck
```

The contract check imports Seedwall's generator helpers by relative path, so it expects Seedwall checked out next to this repo (`../Seedwall`).

## License

MIT, copyright 2026 Suryansh Chaudhary. See `LICENSE`.
