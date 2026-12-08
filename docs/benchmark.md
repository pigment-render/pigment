# Pigment benchmark

Pigment draws generated images (gradients, blurs, noise, grain) and encodes them as PNG. This page compares it with resvg, the renderer Seedwall uses today, on the same scenes, with how close each result is to the reference printed beside every time. A fast result that looks different does not count.

## How to reproduce

```
bash scripts/build-wasm.sh
(cd packages/render && npm install && npm run build)
(cd bench && npm install)
node bench/run.mjs --check   # runs everything, exits non-zero if the fidelity bar is missed
node bench/report.mjs        # rewrites this page from bench/out/results.json
```

Set `SEEDWALL_DIR` to point the nebula scenes at another Seedwall checkout. The native Rust table needs a Rust toolchain; set `NO_NATIVE=1` to skip it.

## Method

- Each scene is drawn once through the Canvas contract. resvg gets the SVG from `SvgCanvas`; Pigment gets the command buffer from `PigmentCanvas`. The same drawing code feeds both.
- Timing is the median of 9 runs after 2 warm-ups, in milliseconds, at 1920x1080 and 3840x2160.
- Draw time includes building the scene (the SVG string, or the command buffer) and rasterising it. Encode time is PNG encoding of the finished pixels. They are reported separately.
- Fidelity: every engine is compared with resvg-js (native) on the same scene's `SvgCanvas` SVG, over every pixel and channel. The bar is PSNR at least 45 dB, at least 95% of pixels within 2 levels, at least 99.5% within 4 levels, and no pixel off by more than 16. Pigment WASM Fast and Exact must meet all four; rows that miss are marked fail and listed under Known misses. resvg-wasm is shown for context. PSNR is computed over all four RGBA channels; these scenes are opaque, so alpha is always 255 (the same as the test helper in packages/render/test/helpers.ts).
- Pigment encodes two ways. "small" compresses harder, "speed" encodes faster and writes a much larger file. Both sizes are shown so the trade is visible. Pigment writes an RGB PNG for these opaque images; resvg writes RGBA.
- Fast mode may compute blurred content on a coarser grid. It is meant to stay inside the fidelity bar; rows that miss it are marked fail and listed below. Exact is the reference path.
- Turbo is opt in: Fast plus noise layers (gas, clouds) on the coarse grid. It is not held to Fast's rule that it never does worse than the full resolution path, so its rows are reported with their fidelity and verdict but not gated by `--check`; a caller turns it on only after its own checks against resvg pass.
- sharp from SVG is not included: it rasterises with librsvg, a different reference, and a planning review judged adding it premature.

## Machine

- CPU: Apple M4 (10 cores)
- OS: darwin 27.2.0 arm64
- Node: v22.20.0
- Rust: unknown
- Versions: @pigment/render 0.0.0, pigment-render crate 0.1.0, @resvg/resvg-js 2.6.2, @resvg/resvg-wasm 2.6.2
- Generated: 2026-12-08T16:49:40.902Z

## Scene sources

- Nebula scenes use Seedwall's real nebula draw() (src/generators/nebula.ts, Seedwall branch pigment-nebula).
- OG card background: bench/scenes/og-card.ts
- Noise texture: bench/scenes/noise.ts
- Plain gradient: bench/scenes/gradient.ts

## Nebula violet

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 523.5 | 45.0 (2.7 MB) | 568.5 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1673.2 | 65.5 (2.7 MB) | 1738.6 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 38.4 | small 18.2 (3.0 MB); speed 1.5 (5.9 MB) | small 56.6; speed 39.9 | 53.73 | 99.674% | 100.000% | 5 | pass |
| Pigment WASM Exact | 683.7 | small 18.2 (3.0 MB); speed 1.3 (5.9 MB) | small 701.8; speed 685.0 | 61.66 | 99.985% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 22.4 | small 18.2 (3.0 MB); speed 1.3 (5.9 MB) | small 40.6; speed 23.7 | 53.68 | 99.721% | 100.000% | 4 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (683.7 vs 523.5 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 685.0 vs 568.5 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 2183.0 | 167.5 (9.9 MB) | 2350.5 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 6778.8 | 247.7 (9.9 MB) | 7026.5 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 127.8 | small 72.9 (11.9 MB); speed 6.4 (23.7 MB) | small 200.7; speed 134.3 | 53.96 | 99.761% | 100.000% | 5 | pass |
| Pigment WASM Exact | 2761.7 | small 72.9 (11.9 MB); speed 5.4 (23.7 MB) | small 2834.6; speed 2767.1 | 61.75 | 99.986% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 72.5 | small 72.9 (11.9 MB); speed 5.5 (23.7 MB) | small 145.4; speed 78.0 | 53.96 | 99.816% | 100.000% | 4 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (2761.7 vs 2183.0 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 2767.1 vs 2350.5 ms).

## Nebula Milky Way

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 707.4 | 48.6 (3.1 MB) | 756.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 2139.4 | 72.5 (3.1 MB) | 2211.9 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 61.2 | small 18.2 (3.0 MB); speed 1.4 (5.9 MB) | small 79.4; speed 62.6 | 52.12 | 99.575% | 100.000% | 4 | pass |
| Pigment WASM Exact | 910.3 | small 18.0 (3.1 MB); speed 1.3 (5.9 MB) | small 928.3; speed 911.6 | 60.18 | 99.987% | 100.000% | 3 | pass |
| Pigment WASM Turbo | 34.3 | small 18.7 (3.0 MB); speed 1.3 (5.9 MB) | small 53.1; speed 35.6 | 52.12 | 99.593% | 99.994% | 9 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (910.3 vs 707.4 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 911.6 vs 756.1 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 3782.2 | 186.1 (11.4 MB) | 3968.3 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 9117.1 | 271.7 (11.4 MB) | 9388.8 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 195.6 | small 73.2 (12.0 MB); speed 6.3 (23.7 MB) | small 268.8; speed 201.9 | 52.38 | 99.704% | 100.000% | 5 | pass |
| Pigment WASM Exact | 3665.6 | small 72.6 (12.0 MB); speed 5.8 (23.7 MB) | small 3738.1; speed 3671.4 | 60.26 | 99.987% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 292.6 | small 164.8 (12.0 MB); speed 22.5 (23.7 MB) | small 457.4; speed 315.1 | 52.39 | 99.750% | 100.000% | 5 | pass (not gated) |


## OG card background

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 111.6 | 27.2 (911 KB) | 138.8 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 319.1 | 42.3 (911 KB) | 361.4 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 127.1 | small 15.7 (752 KB); speed 1.5 (5.9 MB) | small 142.8; speed 128.6 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Exact | 124.7 | small 15.6 (752 KB); speed 1.3 (5.9 MB) | small 140.4; speed 126.1 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Turbo | 125.0 | small 15.6 (752 KB); speed 1.3 (5.9 MB) | small 140.6; speed 126.3 | 54.73 | 96.747% | 99.985% | 7 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (127.1 vs 111.6 ms).
Pigment Exact is slower than resvg-js here on draw (124.7 vs 111.6 ms).
Pigment Turbo is slower than resvg-js here on draw (125.0 vs 111.6 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 432.8 | 88.3 (2.3 MB) | 521.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1358.7 | 133.8 (2.3 MB) | 1492.5 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 507.4 | small 48.6 (1.7 MB); speed 5.5 (23.7 MB) | small 556.0; speed 512.9 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Exact | 507.0 | small 48.6 (1.7 MB); speed 5.5 (23.7 MB) | small 555.6; speed 512.4 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Turbo | 506.8 | small 48.4 (1.7 MB); speed 5.5 (23.7 MB) | small 555.2; speed 512.3 | 54.73 | 96.751% | 99.984% | 7 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (507.4 vs 432.8 ms).
Pigment Exact is slower than resvg-js here on draw (507.0 vs 432.8 ms).
Pigment Turbo is slower than resvg-js here on draw (506.8 vs 432.8 ms).

## Noise texture

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 420.4 | 46.6 (2.5 MB) | 467.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1036.2 | 66.9 (2.5 MB) | 1103.1 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 184.6 | small 21.4 (1.8 MB); speed 1.4 (5.9 MB) | small 206.0; speed 186.0 | 55.94 | 99.946% | 99.999% | 6 | pass |
| Pigment WASM Exact | 373.1 | small 21.2 (1.8 MB); speed 1.3 (5.9 MB) | small 394.3; speed 374.5 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 184.7 | small 21.3 (1.8 MB); speed 1.3 (5.9 MB) | small 206.0; speed 186.0 | 55.94 | 99.946% | 99.999% | 6 | pass (not gated) |


### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 1799.2 | 169.1 (7.9 MB) | 1968.3 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 4308.4 | 237.7 (7.9 MB) | 4546.1 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 759.2 | small 84.7 (5.8 MB); speed 6.2 (23.7 MB) | small 843.9; speed 765.5 | 56.55 | 99.898% | 99.989% | 11 | pass |
| Pigment WASM Exact | 1534.4 | small 87.1 (6.0 MB); speed 5.8 (23.7 MB) | small 1621.5; speed 1540.3 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 739.8 | small 82.9 (5.8 MB); speed 5.6 (23.7 MB) | small 822.7; speed 745.4 | 56.55 | 99.898% | 99.989% | 11 | pass (not gated) |


## Plain gradient

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 7.4 | 18.1 (363 KB) | 25.5 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 20.6 | 27.8 (363 KB) | 48.4 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 10.8 | small 10.1 (471 KB); speed 1.3 (5.9 MB) | small 20.9; speed 12.1 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 10.6 | small 10.2 (471 KB); speed 1.3 (5.9 MB) | small 20.8; speed 11.9 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 10.6 | small 10.0 (471 KB); speed 1.3 (5.9 MB) | small 20.6; speed 11.9 | exact | 100.000% | 100.000% | 0 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (10.8 vs 7.4 ms).
Pigment Exact is slower than resvg-js here on draw (10.6 vs 7.4 ms).
Pigment Turbo is slower than resvg-js here on draw (10.6 vs 7.4 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 48.4 | 105.3 (830 KB) | 153.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 118.5 | 134.1 (830 KB) | 252.6 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 57.6 | small 48.0 (1.0 MB); speed 7.6 (23.7 MB) | small 105.6; speed 65.2 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 60.8 | small 46.0 (1.0 MB); speed 6.7 (23.7 MB) | small 106.8; speed 67.5 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 53.6 | small 42.2 (1.0 MB); speed 6.3 (23.7 MB) | small 95.8; speed 59.9 | exact | 100.000% | 100.000% | 0 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (57.6 vs 48.4 ms).
Pigment Exact is slower than resvg-js here on draw (60.8 vs 48.4 ms).
Pigment Turbo is slower than resvg-js here on draw (53.6 vs 48.4 ms).

## Native Rust (a Rust copy of the scene, not comparable to the rows above)

These rows come from one run of `cargo run --release --bin nebula-bench`, which draws its own Rust copy of the nebula violet scene at 1920x1080 (not Seedwall's draw code, not the SvgCanvas SVG) and does its own warm-up and median of 9. Its fidelity is measured against Pigment native Exact on that Rust scene, not against resvg-js, so there is no bar verdict here.

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | Fidelity vs Pigment Exact |
|---|---|---|---|---|
| Pigment native Fast | 40.7 | small 10.8 (3.0 MB); speed 1.2 (5.9 MB) | small 51.5; speed 41.9 | PSNR 53.85 dB, 99.769% within 2, 100.000% within 4, max error 4 |
| Pigment native Exact | 596.0 | small 11.3 (3.0 MB); speed 1.1 (5.9 MB) | small 607.3; speed 597.1 | not measured (it is the reference) |

## Known misses

Every Pigment WASM row meets the bar, Turbo included.

## Reading the numbers

- Numbers depend on the machine. Rerun on yours before quoting them.
