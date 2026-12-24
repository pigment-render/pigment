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
- OS: darwin 27.3.0 arm64
- Node: v22.20.0
- Rust: rustc 1.99.1 (58cf8f9c3 2026-10-13)
- Versions: pigment-render 0.1.0, pigment-render crate 0.1.0, @resvg/resvg-js 2.6.2, @resvg/resvg-wasm 2.6.2
- Generated: 2026-12-24T17:50:51.160Z

## Scene sources

- Nebula scenes use Seedwall's real nebula draw() (src/generators/nebula.ts, Seedwall branch pigment-nebula).
- OG card background: bench/scenes/og-card.ts
- Noise texture: bench/scenes/noise.ts
- Plain gradient: bench/scenes/gradient.ts

## Nebula violet

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 494.8 | 42.6 (2.7 MB) | 537.4 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1611.7 | 64.3 (2.7 MB) | 1676.0 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 25.6 | small 11.1 (2.7 MB); speed 1.0 (5.9 MB) | small 36.6; speed 26.5 | 53.73 | 99.674% | 100.000% | 5 | pass |
| Pigment WASM Exact | 502.9 | small 10.9 (2.7 MB); speed 1.0 (5.9 MB) | small 513.8; speed 503.9 | 61.66 | 99.985% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 7.6 | small 11.1 (2.7 MB); speed 0.9 (5.9 MB) | small 18.7; speed 8.6 | 53.55 | 99.666% | 99.997% | 7 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (502.9 vs 494.8 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 2132.2 | 164.8 (9.9 MB) | 2297.0 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 6811.1 | 244.7 (9.9 MB) | 7055.8 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 88.7 | small 46.0 (10.4 MB); speed 4.7 (23.7 MB) | small 134.7; speed 93.5 | 53.96 | 99.761% | 100.000% | 5 | pass |
| Pigment WASM Exact | 2079.7 | small 44.9 (10.5 MB); speed 4.3 (23.7 MB) | small 2124.6; speed 2084.0 | 61.75 | 99.986% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 23.3 | small 45.5 (10.4 MB); speed 4.4 (23.7 MB) | small 68.8; speed 27.7 | 53.85 | 99.797% | 100.000% | 5 | pass (not gated) |


## Nebula Milky Way

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 696.6 | 47.9 (3.1 MB) | 744.5 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 2095.2 | 70.7 (3.1 MB) | 2165.9 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 41.9 | small 11.3 (2.8 MB); speed 1.1 (5.9 MB) | small 53.1; speed 43.0 | 52.12 | 99.575% | 100.000% | 4 | pass |
| Pigment WASM Exact | 696.7 | small 10.6 (2.8 MB); speed 1.0 (5.9 MB) | small 707.3; speed 697.6 | 60.18 | 99.987% | 100.000% | 3 | pass |
| Pigment WASM Turbo | 12.0 | small 11.1 (2.8 MB); speed 1.0 (5.9 MB) | small 23.0; speed 12.9 | 51.99 | 99.490% | 99.992% | 10 | pass (not gated) |

Pigment Exact is slower than resvg-js here on draw (696.7 vs 696.6 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 3342.1 | 184.6 (11.4 MB) | 3526.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 8919.2 | 268.2 (11.4 MB) | 9187.4 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 134.4 | small 46.1 (10.7 MB); speed 4.4 (23.7 MB) | small 180.5; speed 138.8 | 52.38 | 99.704% | 100.000% | 5 | pass |
| Pigment WASM Exact | 2773.1 | small 43.8 (10.8 MB); speed 4.3 (23.7 MB) | small 2816.8; speed 2777.3 | 60.26 | 99.987% | 100.000% | 4 | pass |
| Pigment WASM Turbo | 31.6 | small 45.8 (10.7 MB); speed 4.4 (23.7 MB) | small 77.3; speed 35.9 | 52.33 | 99.716% | 100.000% | 5 | pass (not gated) |


## OG card background

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 79.5 | 26.5 (911 KB) | 106.0 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 303.0 | 39.5 (911 KB) | 342.4 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 79.9 | small 11.4 (554 KB); speed 1.1 (5.9 MB) | small 91.3; speed 81.0 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Exact | 79.9 | small 11.4 (554 KB); speed 1.0 (5.9 MB) | small 91.3; speed 80.9 | 54.73 | 96.747% | 99.985% | 7 | pass |
| Pigment WASM Turbo | 33.9 | small 11.4 (561 KB); speed 1.0 (5.9 MB) | small 45.3; speed 34.9 | 48.47 | 89.711% | 96.179% | 10 | fail (not gated) |

Pigment Fast is slower than resvg-js here on draw (79.9 vs 79.5 ms).
Pigment Exact is slower than resvg-js here on draw (79.9 vs 79.5 ms).

### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 417.7 | 86.6 (2.3 MB) | 504.3 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1345.1 | 135.6 (2.3 MB) | 1480.7 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 329.8 | small 32.1 (1.3 MB); speed 4.3 (23.7 MB) | small 361.9; speed 334.1 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Exact | 328.4 | small 32.0 (1.3 MB); speed 4.2 (23.7 MB) | small 360.4; speed 332.6 | 54.73 | 96.751% | 99.984% | 7 | pass |
| Pigment WASM Turbo | 133.7 | small 32.2 (1.3 MB); speed 4.2 (23.7 MB) | small 166.0; speed 138.0 | 48.94 | 89.682% | 96.123% | 10 | fail (not gated) |


## Noise texture

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 413.8 | 45.9 (2.5 MB) | 459.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 1000.4 | 65.7 (2.5 MB) | 1066.2 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 80.9 | small 13.1 (1.6 MB); speed 1.1 (5.9 MB) | small 94.0; speed 82.1 | 55.94 | 99.946% | 99.999% | 6 | pass |
| Pigment WASM Exact | 148.5 | small 12.7 (1.6 MB); speed 1.0 (5.9 MB) | small 161.2; speed 149.5 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 79.8 | small 13.0 (1.6 MB); speed 1.1 (5.9 MB) | small 92.8; speed 80.9 | 55.72 | 99.927% | 99.997% | 8 | pass (not gated) |


### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 1775.3 | 164.1 (7.9 MB) | 1939.4 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 4132.7 | 237.1 (7.9 MB) | 4369.8 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 323.4 | small 57.6 (5.0 MB); speed 5.3 (23.7 MB) | small 381.0; speed 328.7 | 56.55 | 99.898% | 99.989% | 11 | pass |
| Pigment WASM Exact | 615.1 | small 56.1 (5.1 MB); speed 4.3 (23.7 MB) | small 671.2; speed 619.4 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 312.6 | small 56.9 (5.0 MB); speed 4.1 (23.7 MB) | small 369.5; speed 316.8 | 56.48 | 99.889% | 99.988% | 11 | pass (not gated) |


## Plain gradient

### 1080p (1920x1080)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 7.4 | 17.8 (363 KB) | 25.2 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 20.2 | 27.4 (363 KB) | 47.6 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 6.0 | small 6.6 (268 KB); speed 1.0 (5.9 MB) | small 12.6; speed 7.0 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 6.0 | small 6.6 (268 KB); speed 1.0 (5.9 MB) | small 12.6; speed 7.0 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 6.0 | small 6.6 (268 KB); speed 1.0 (5.9 MB) | small 12.6; speed 7.0 | exact | 100.000% | 100.000% | 0 | pass (not gated) |


### 4K (3840x2160)

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | PSNR dB | Within 2 | Within 4 | Max error | Bar |
|---|---|---|---|---|---|---|---|---|
| resvg-js (native) | 30.4 | 68.3 (830 KB) | 98.7 | exact | 100.000% | 100.000% | 0 | reference |
| resvg-wasm | 80.8 | 102.3 (830 KB) | 183.1 | exact | 100.000% | 100.000% | 0 | context |
| Pigment WASM Fast | 24.6 | small 21.2 (595 KB); speed 4.4 (23.7 MB) | small 45.8; speed 29.0 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Exact | 24.2 | small 21.2 (595 KB); speed 4.3 (23.7 MB) | small 45.5; speed 28.5 | exact | 100.000% | 100.000% | 0 | pass |
| Pigment WASM Turbo | 24.7 | small 21.7 (595 KB); speed 5.5 (23.7 MB) | small 46.4; speed 30.1 | exact | 100.000% | 100.000% | 0 | pass (not gated) |


## Native Rust (a Rust copy of the scene, not comparable to the rows above)

These rows come from one run of `cargo run --release --bin nebula-bench`, which draws its own Rust copy of the nebula violet scene at 1920x1080 (not Seedwall's draw code, not the SvgCanvas SVG) and does its own warm-up and median of 9. Its fidelity is measured against Pigment native Exact on that Rust scene, not against resvg-js, so there is no bar verdict here.

| Engine | Draw ms | Encode ms (PNG size) | Draw + encode ms | Fidelity vs Pigment Exact |
|---|---|---|---|---|
| Pigment native Fast | 18.8 | small 8.2 (2.7 MB); speed 0.8 (5.9 MB) | small 27.0; speed 19.6 | PSNR 53.85 dB, 99.769% within 2, 100.000% within 4, max error 4 |
| Pigment native Exact | 460.6 | small 8.0 (2.7 MB); speed 0.8 (5.9 MB) | small 468.6; speed 461.4 | not measured (it is the reference) |

## Known misses

Pigment WASM rows that miss the bar (Turbo rows are reported, not gated). The native table has no verdicts, so it is not part of this list.

- Pigment WASM Turbo, og-card 1080p: PSNR 48.47 dB, 89.711% within 2, 96.179% within 4, max error 10 (the limit is 16). This row is marked fail in its table.
- Pigment WASM Turbo, og-card 4K: PSNR 48.94 dB, 89.682% within 2, 96.123% within 4, max error 10 (the limit is 16). This row is marked fail in its table.

## Reading the numbers

- Numbers depend on the machine. Rerun on yours before quoting them.
