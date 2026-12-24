# @pigment/render

Pigment is a fast renderer for generated images. It is written in Rust and compiled to WebAssembly, and it has no runtime dependencies. You can draw through its small `Canvas` interface, or hand it SVG text, and get a PNG back. It runs in Node 22+, in browsers and in Cloudflare Workers.

It was built to render [Seedwall](https://seedwall.suryansh.work)'s wallpapers, and anyone can use it. Source, design notes and benchmarks are at [github.com/pigment-render/pigment](https://github.com/pigment-render/pigment).

```sh
npm install @pigment/render
```

## SVG to PNG

```ts
import { renderSvg } from "@pigment/render/svg";

const { bytes, width, height, unsupported } = await renderSvg(svgText, { quality: "fast" });
// bytes is a PNG. unsupported lists anything Pigment could not draw.
```

Pass `strict: true` to reject an SVG instead of drawing it without the parts Pigment can't draw. Every failure is a `PigmentSvgError` with a `code`, which is `"invalid"`, `"unsupported"`, `"budget"` or `"internal"`, so a host can fall back.

**Text.** No fonts are built in. Register each `.ttf` you need once per process. Latin text is supported. Devanagari and right-to-left text are not supported yet.

```ts
import { loadSvg, registerFontWith, renderSvgWith } from "@pigment/render/svg";

const api = await loadSvg();
registerFontWith(api, new Uint8Array(await readFile("Inter-Regular.ttf")));
const png = renderSvgWith(api, svgText, { strict: true }).bytes;
```

## Cloudflare Workers: strips within the CPU limit

Workers Free allows 10 ms of CPU per request. `planSvg` reads the SVG once, predicts the cost of each strip, and picks the fewest horizontal strips that each fit. If no split fits, it rejects with `"budget"`.

Each strip renders in its own request with `renderSvgCommandsStrip`, and `stitchStripParts` joins the strips into one PNG without re-encoding it. On Workers, pass the WASM module to `loadSvg({ module })`. You import that module from `@pigment/render/wasm/svg/web/pigment_wasm_bg.wasm`.

## Entry points

| Import | What it is |
|---|---|
| `@pigment/render` | The `Canvas` contract, `renderToPng`, `renderToSvg`, and the strip helpers |
| `@pigment/render/svg` | SVG text to PNG: `renderSvg`, `planSvg`, `registerFont`, and strips |
| `@pigment/render/nebula` | Seedwall's nebula generator built into the renderer |

## Status

This is version 0.x, so the API may change between minor versions. Quality is checked against resvg in CI. The full limits are listed in [docs/svg/README.md](https://github.com/pigment-render/pigment/blob/main/docs/svg/README.md).

## License

MIT. Third-party notices are in `THIRD_PARTY.md`.
