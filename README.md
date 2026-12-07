<p align="center">
  <img src="brand/mark.svg" alt="Pigment logo: a disc drawn half in coarse squares and half smooth" width="120">
</p>

<h1 align="center">Pigment</h1>

A fast renderer for generated images. You describe a picture through one small drawing interface, `Canvas`: shapes, paths, gradients, groups with blur, colour matrices and masks, layered noise, and film grain. Pigment turns it into SVG or into PNG pixels from a Rust engine compiled to WebAssembly.

It is built for [Seedwall](https://seedwall.suryansh.work)'s wallpaper generators first, and open for anyone to use.

## Status

Stage 1, in progress. Nothing is published yet.

- `packages/render/src/canvas.ts`: the drawing contract every adapter and caller codes against.
- `docs/contract-check/nebula.draw.ts`: Seedwall's nebula wallpaper drawn through that contract only, as proof that it covers everything nebula draws.
- `docs/design.md` and `docs/plans/stage-1.md`: the design and the plan.

## Benchmark

Seedwall's nebula wallpaper, drawn and saved as PNG. Each time is the median of 9 runs on an Apple M4, measured against resvg on the same picture.

| Engine | 1080p | 4K | Looks the same as resvg |
|---|---|---|---|
| resvg, native | 550.5 ms | 2300.6 ms | reference |
| resvg, WebAssembly | 1690.2 ms | 7130.9 ms | reference |
| **Pigment, WebAssembly, Fast** | **87.1 ms** | **371.4 ms** | yes (52.9 dB, worst pixel 5 off) |
| Pigment, WebAssembly, Exact | 694.6 ms | 2837.1 ms | yes (61.7 dB, worst pixel 4 off) |

Fast is about 19x faster than resvg in WebAssembly and about 6x faster than native resvg at 1080p. Exact is the careful reference mode and is slower than native resvg today. Pigment's fastest PNG setting writes larger files (7.6 MB against 2.7 MB at 1080p).

Every Pigment row meets the quality bar on all five scenes at both sizes. The full results, with every scene and both PNG settings, are in [`docs/benchmark.md`](docs/benchmark.md). To run it yourself: `node bench/run.mjs`. Numbers depend on the machine, so rerun before quoting them.

Stage 1 aims for 5 ms on nebula 1080p in WebAssembly. Work on that has not started yet.

## Checking the contract

```sh
cd packages/render
npm install
npm run typecheck
```

The contract check imports Seedwall's generator helpers by relative path, so it expects Seedwall checked out next to this repo (`../Seedwall`).

## License

MIT, copyright 2026 Suryansh Chaudhary. See `LICENSE`.
