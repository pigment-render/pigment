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

## Checking the contract

```sh
cd packages/render
npm install
npm run typecheck
```

The contract check imports Seedwall's generator helpers by relative path, so it expects Seedwall checked out next to this repo (`../Seedwall`).

## License

MIT, copyright 2026 Suryansh Chaudhary. See `LICENSE`.
