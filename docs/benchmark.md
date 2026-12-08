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
- Generated: 2026-12-08T12:24:55.590Z

## Scene sources

- Nebula scenes use Seedwall's real nebula draw() (src/generators/nebula.ts, Seedwall branch pigment-nebula).
- OG card background: bench/scenes/og-card.ts
- Noise texture: bench/scenes/noise.ts
- Plain gradient: bench/scenes/gradient.ts

## Nebula violet

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 516.1 | 44.0 (2.7 MB) | 560.1 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1635.6 | 64.4 (2.7 MB) | 1700.0 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 55.6 | small 18.3 (3.0 MB); speed 1.6 (5.9 MB) | small 73.9; speed 57.2 | 53.73 | 99.674% | 100.000% | 5 | pass |
| Pigment WASM Exact | 685.1 | small 17.8 (3.0 MB); speed 1.3 (5.9 MB) | small 702.9; speed 686.4 | 61.66 | 99.985% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 38.0 | small 17.9 (3.0 MB); speed 1.3 (5.9 MB) | small 55.9; speed 39.3 | 53.68 | 99.721% | 100.000% | 4 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (685.1 vs 516.1 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 686.4 vs 560.1 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 2139.4 | 165.6 (9.9 MB) | 2305.0 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 6661.3 | 244.0 (9.9 MB) | 6905.3 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 178.7 | small 72.1 (11.9 MB); speed 6.7 (23.7 MB) | small 250.8; speed 185.4 | 53.96 | 99.761% | 100.000% | 5 | pass |
| Pigment WASM Exact | 2756.3 | small 71.7 (11.9 MB); speed 5.6 (23.7 MB) | small 2828.0; speed 2761.9 | 61.75 | 99.986% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 117.5 | small 71.6 (11.9 MB); speed 5.6 (23.7 MB) | small 189.1; speed 123.1 | 53.96 | 99.816% | 100.000% | 4 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (2756.3 vs 2139.4 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 2761.9 vs 2305.0 ms).

## Nebula Milky Way

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 700.1 | 47.5 (3.1 MB) | 747.6 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 2081.6 | 70.6 (3.1 MB) | 2152.3 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 83.3 | small 18.0 (3.0 MB); speed 1.3 (5.9 MB) | small 101.3; speed 84.7 | 52.12 | 99.575% | 100.000% | 4 | pass |
| Pigment WASM Exact | 906.1 | small 17.7 (3.1 MB); speed 1.4 (5.9 MB) | small 923.8; speed 907.6 | 60.18 | 99.987% | 100.000% | 3 | pass |
| Pigment WASM Turbo | 53.4 | small 17.8 (3.0 MB); speed 1.4 (5.9 MB) | small 71.3; speed 54.8 | 52.12 | 99.593% | 99.994% | 9 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (906.1 vs 700.1 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 907.6 vs 747.6 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 3386.9 | 182.7 (11.4 MB) | 3569.6 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 8881.3 | 267.1 (11.4 MB) | 9148.4 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 261.9 | small 72.2 (12.0 MB); speed 5.6 (23.7 MB) | small 334.2; speed 267.5 | 52.38 | 99.704% | 100.000% | 5 | pass |
| Pigment WASM Exact | 3661.8 | small 71.4 (12.0 MB); speed 5.3 (23.7 MB) | small 3733.3; speed 3667.2 | 60.26 | 99.987% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 150.2 | small 72.1 (12.0 MB); speed 5.4 (23.7 MB) | small 222.3; speed 155.6 | 52.39 | 99.750% | 100.000% | 5 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (3661.8 vs 3386.9 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 3667.2 vs 3569.6 ms).

## OG card background

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 78.8 | 26.2 (911 KB) | 105.0 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 301.7 | 39.5 (911 KB) | 341.2 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 126.2 | small 15.3 (752 KB); speed 1.3 (5.9 MB) | small 141.5; speed 127.5 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Exact | 125.9 | small 15.2 (752 KB); speed 1.3 (5.9 MB) | small 141.2; speed 127.2 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Turbo | 126.4 | small 15.3 (752 KB); speed 1.3 (5.9 MB) | small 141.7; speed 127.7 | 54.73 | 96.747% | 99.985% | 7 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (126.2 vs 78.8 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 127.5 vs 105.0 ms).
Pigment Exact is slower than resvg-js here on draw (125.9 vs 78.8 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 127.2 vs 105.0 ms).
Pigment Turbo is slower than resvg-js here on draw (126.4 vs 78.8 ms).
Pigment Turbo is slower than resvg-js here on draw plus encode (best 127.7 vs 105.0 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 415.5 | 86.9 (2.3 MB) | 502.4 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1344.1 | 131.6 (2.3 MB) | 1475.7 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 512.5 | small 47.6 (1.7 MB); speed 5.5 (23.7 MB) | small 560.1; speed 518.0 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Exact | 511.7 | small 47.7 (1.7 MB); speed 5.4 (23.7 MB) | small 559.5; speed 517.1 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Turbo | 512.5 | small 47.5 (1.7 MB); speed 5.4 (23.7 MB) | small 560.1; speed 517.9 | 54.73 | 96.751% | 99.984% | 7 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (512.5 vs 415.5 ms).
Pigment Fast is slower than resvg-js here on draw plus encode (best 518.0 vs 502.4 ms).
Pigment Exact is slower than resvg-js here on draw (511.7 vs 415.5 ms).
Pigment Exact is slower than resvg-js here on draw plus encode (best 517.1 vs 502.4 ms).
Pigment Turbo is slower than resvg-js here on draw (512.5 vs 415.5 ms).
Pigment Turbo is slower than resvg-js here on draw plus encode (best 517.9 vs 502.4 ms).

## Noise texture

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 415.0 | 45.9 (2.5 MB) | 460.9 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 994.7 | 66.1 (2.5 MB) | 1060.8 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 187.5 | small 20.9 (1.8 MB); speed 1.3 (5.9 MB) | small 208.4; speed 188.8 | 55.94 | 99.946% | 99.999% | 6 | pass |
| Pigment WASM Exact | 368.4 | small 20.7 (1.8 MB); speed 1.3 (5.9 MB) | small 389.1; speed 369.6 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 187.3 | small 20.9 (1.8 MB); speed 1.3 (5.9 MB) | small 208.1; speed 188.5 | 55.94 | 99.946% | 99.999% | 6 | pass (not gated) |


### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 1765.8 | 162.8 (7.9 MB) | 1928.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 4120.7 | 238.4 (7.9 MB) | 4359.1 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 745.7 | small 81.2 (5.8 MB); speed 5.5 (23.7 MB) | small 826.9; speed 751.1 | 56.55 | 99.898% | 99.989% | 11 | pass |
| Pigment WASM Exact | 1515.3 | small 83.7 (6.0 MB); speed 5.8 (23.7 MB) | small 1599.0; speed 1521.1 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 754.3 | small 81.2 (5.8 MB); speed 5.4 (23.7 MB) | small 835.5; speed 759.7 | 56.55 | 99.898% | 99.989% | 11 | pass (not gated) |


## Plain gradient

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 7.4 | 17.8 (363 KB) | 25.2 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 20.6 | 27.2 (363 KB) | 47.8 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 10.5 | small 10.1 (471 KB); speed 1.3 (5.9 MB) | small 20.5; speed 11.8 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 10.3 | small 10.0 (471 KB); speed 1.3 (5.9 MB) | small 20.3; speed 11.6 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 10.3 | small 10.0 (471 KB); speed 1.3 (5.9 MB) | small 20.3; speed 11.6 | exact | 100.000% | 100.000% | 0 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (10.5 vs 7.4 ms).
Pigment Exact is slower than resvg-js here on draw (10.3 vs 7.4 ms).
Pigment Turbo is slower than resvg-js here on draw (10.3 vs 7.4 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 28.7 | 67.8 (830 KB) | 96.5 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 82.2 | 104.9 (830 KB) | 187.1 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 41.3 | small 34.8 (1.0 MB); speed 5.5 (23.7 MB) | small 76.2; speed 46.8 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 42.7 | small 35.3 (1.0 MB); speed 5.9 (23.7 MB) | small 78.0; speed 48.6 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 41.6 | small 35.4 (1.0 MB); speed 6.0 (23.7 MB) | small 77.0; speed 47.6 | exact | 100.000% | 100.000% | 0 | pass (not gated) |

Pigment Fast is slower than resvg-js here on draw (41.3 vs 28.7 ms).
Pigment Exact is slower than resvg-js here on draw (42.7 vs 28.7 ms).
Pigment Turbo is slower than resvg-js here on draw (41.6 vs 28.7 ms).

## Native Rust (a Rust copy of the scene, not comparable to the rows above)

These rows come from one run of `cargo run --release --bin nebula-bench`, which draws its own Rust copy of the nebula violet scene at 1920x1080 (not Seedwall's draw code, not the SvgCanvas SVG) and does its own warm-up and median of 9. Its fidelity is measured against Pigment native Exact on that Rust scene, not against resvg-js, so there is no bar verdict here.

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | Fidelity vs Pigment Exact |
|---|---|---|---|---|
| Pigment native Fast | 39.3 | small 9.3 (3.0 MB); speed 1.0 (5.9 MB) | small 48.6; speed 40.3 | PSNR 53.85 dB, 99.769% within 2, 100.000% within 4, max error 4 |
| Pigment native Exact | 528.2 | small 9.1 (3.0 MB); speed 1.0 (5.9 MB) | small 537.3; speed 529.2 | not measured (it is the reference) |

## Known misses

Every Pigment WASM row meets the bar, Turbo included.

## Reading the numbers

- Numbers depend on the machine. Rerun on yours before quoting them.
